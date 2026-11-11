//! The sign-ins this machine's clients keep, in the home a daemon serves:
//! one entry per URL, the token it last issued whoever proved the secret.
//! The GUI's own history is the same file (`gui-daemons`), so a sign-in one
//! client keeps is what every other starts from.
//!
//! A token here is a fact about the daemon, not this client: it asks for the
//! daemon's secret only when none it holds is taken anymore.

use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};

/// The most daemons the history keeps, as the GUI's own history does.
const HISTORY: usize = 10;

/// Where the history lives, beside the daemon's config in its home.
const FILE: &str = "gui-daemons";

/// One daemon a client has signed into. The field names are what the GUI
/// reads: `url`, `token`, `last_used`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DaemonEntry {
    url: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    last_used: String,
}

/// The token `url` was last issued, when the home keeps one that is not
/// empty. A history that is missing or unreadable holds none.
pub fn stored_token(root: &Path, url: &str) -> Option<String> {
    read(root)
        .ok()?
        .iter()
        .find(|entry| entry.url == url)
        .map(|entry| entry.token.trim().to_string())
        .filter(|token| !token.is_empty())
}

/// Notes `url` at the front of the history, `token` its sign-in, the rest
/// kept as they are. A history that cannot be read is left as it lies:
/// writing over it would take the other daemons' sign-ins with it.
pub fn remember_token(root: &Path, url: &str, token: &str) -> std::io::Result<()> {
    let held = read(root)?;
    let mut next = vec![DaemonEntry {
        url: url.to_string(),
        token: token.trim().to_string(),
        last_used: Utc::now().to_rfc3339(),
    }];
    next.extend(held.into_iter().filter(|entry| entry.url != url));
    next.truncate(HISTORY);
    std::fs::create_dir_all(root)?;
    std::fs::write(
        root.join(FILE),
        serde_json::to_string(&next).map_err(corrupt)?,
    )
}

/// The history in `root`, empty when none is written yet.
fn read(root: &Path) -> std::io::Result<Vec<DaemonEntry>> {
    let text = match std::fs::read_to_string(root.join(FILE)) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    serde_json::from_str(&text).map_err(corrupt)
}

/// A history no longer parses: reported as invalid data, so a writer leaves
/// it alone instead of overwriting it.
fn corrupt(err: serde_json::Error) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ride-store-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_remembered_token_is_answered_and_moves_first() {
        let root = temp_root();
        remember_token(&root, "https://one", "t1").unwrap();
        remember_token(&root, "https://two", "t2").unwrap();
        remember_token(&root, "https://one", "t3").unwrap();
        assert_eq!(stored_token(&root, "https://one").as_deref(), Some("t3"));
        assert_eq!(stored_token(&root, "https://two").as_deref(), Some("t2"));
        assert_eq!(stored_token(&root, "https://none"), None);
        let held: Vec<DaemonEntry> =
            serde_json::from_str(&std::fs::read_to_string(root.join(FILE)).unwrap()).unwrap();
        assert_eq!(held[0].url, "https://one");
        assert_eq!(held[1].url, "https://two");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_history_the_gui_wrote_is_read_as_it_lies() {
        let root = temp_root();
        std::fs::write(
            root.join(FILE),
            r#"[{"url":"https://one","token":"t1","last_used":"2026-01-01T00:00:00+00:00"}]"#,
        )
        .unwrap();
        assert_eq!(stored_token(&root, "https://one").as_deref(), Some("t1"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unreadable_history_holds_nothing_and_stays_untouched() {
        let root = temp_root();
        std::fs::write(root.join(FILE), "not json").unwrap();
        assert_eq!(stored_token(&root, "https://one"), None);
        assert!(remember_token(&root, "https://one", "t1").is_err());
        assert_eq!(
            std::fs::read_to_string(root.join(FILE)).unwrap(),
            "not json"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
