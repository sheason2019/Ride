//! Saved daemon connection and token history persisted under `<root>/gui-daemons`.

use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};

/// The most daemons the history keeps, matching `ride-tauri` preferences.
const HISTORY: usize = 10;

/// Where the history lives, beside the daemon's config in its home.
const FILE: &str = "gui-daemons";

/// One daemon a client has saved or signed into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonEntry {
    pub url: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub last_used: String,
}

/// Lists saved remote daemons, newest first. Returns empty if unreadable or missing.
pub fn list_daemons(root: &Path) -> Vec<DaemonEntry> {
    read_history(root).unwrap_or_default()
}

/// The token `url` was last issued, when the home keeps one that is not empty.
pub fn stored_token(root: &Path, url: &str) -> Option<String> {
    read_history(root)
        .ok()?
        .iter()
        .find(|entry| entry.url == url)
        .map(|entry| entry.token.trim().to_string())
        .filter(|token| !token.is_empty())
}

/// Notes `url` at the front of the history, `token` its sign-in.
pub fn remember_token(root: &Path, url: &str, token: &str) -> std::io::Result<()> {
    remember_daemon(root, url, Some(token))
}

/// Adds or promotes `url` in the history. When `token` is `None`, preserves any
/// existing non-empty token already recorded for `url`.
pub fn remember_daemon(root: &Path, url: &str, token: Option<&str>) -> std::io::Result<()> {
    let held = read_history(root)?;
    let resolved_token = match token {
        Some(t) => t.trim().to_string(),
        None => held
            .iter()
            .find(|entry| entry.url == url)
            .map(|entry| entry.token.trim().to_string())
            .unwrap_or_default(),
    };
    let mut next = vec![DaemonEntry {
        url: url.to_string(),
        token: resolved_token,
        last_used: Utc::now().to_rfc3339(),
    }];
    next.extend(held.into_iter().filter(|entry| entry.url != url));
    next.truncate(HISTORY);
    write_history(root, &next)
}

/// Removes `url` from the saved daemon history.
pub fn forget_daemon(root: &Path, url: &str) -> std::io::Result<()> {
    let held = read_history(root)?;
    let next: Vec<DaemonEntry> = held.into_iter().filter(|entry| entry.url != url).collect();
    write_history(root, &next)
}

fn read_history(root: &Path) -> std::io::Result<Vec<DaemonEntry>> {
    let text = match std::fs::read_to_string(root.join(FILE)) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    serde_json::from_str(&text).map_err(corrupt)
}

fn write_history(root: &Path, entries: &[DaemonEntry]) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    std::fs::write(
        root.join(FILE),
        serde_json::to_string(entries).map_err(corrupt)?,
    )
}

fn corrupt(err: serde_json::Error) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remember_preserve_and_forget_daemon_history() {
        let root = std::env::temp_dir().join(format!("ride-store-{}", uuid::Uuid::new_v4()));
        remember_token(&root, "https://one", "t1").unwrap();
        remember_token(&root, "https://two", "t2").unwrap();
        remember_daemon(&root, "https://one", None).unwrap();
        assert_eq!(stored_token(&root, "https://one").as_deref(), Some("t1"));
        assert_eq!(stored_token(&root, "https://two").as_deref(), Some("t2"));
        assert_eq!(stored_token(&root, "https://none"), None);
        let listed = list_daemons(&root);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].url, "https://one");

        remember_token(&root, "https://one", "t3").unwrap();
        assert_eq!(stored_token(&root, "https://one").as_deref(), Some("t3"));

        forget_daemon(&root, "https://one").unwrap();
        let after = list_daemons(&root);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].url, "https://two");

        let _ = std::fs::remove_dir_all(&root);
    }
}
