//! This client's own preferences — the appearance it last chose, and the
//! daemons it has connected to — kept beside the daemon's home. The bridge
//! owns the files; a screen only reads what `load_prefs` answers and writes
//! through `save_pref` / `remember_daemon` / `forget_daemon`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::Failure;

/// The most daemons a client keeps as history.
const HISTORY: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DaemonEntry {
    url: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    last_used: String,
}

/// The preferences a screen opens on, as JSON: the saved appearance, the
/// daemons this client has connected to (newest first), and the one it last
/// used. A daemon URL of empty means this device's embedded daemon.
pub fn load_prefs() -> Result<String, Failure> {
    load_in(&root())
}

/// Writes one appearance preference.
pub fn save_pref(name: String, value: String) -> Result<(), Failure> {
    if !matches!(
        name.as_str(),
        "sidebar" | "sidebar_mode" | "theme" | "locale" | "daemon_current"
    ) {
        return Err(Failure::invalid(format!("unknown preference `{name}`")));
    }
    write(root().as_path(), &name, &value)
}

/// Puts `url` at the front of the daemon history, keeping the token it was
/// last issued when `token` is none; answers the history as JSON.
pub fn remember_daemon(url: String, token: Option<String>) -> Result<String, Failure> {
    remember_in(&root(), &url, token.as_deref())
}

/// The token `url` was last issued, when this client has one.
pub fn token_for(url: &str) -> Result<Option<String>, Failure> {
    Ok(daemons_in(&root())?
        .iter()
        .find(|entry| entry.url == url)
        .map(|entry| entry.token.clone())
        .filter(|token| !token.is_empty()))
}

/// The daemon history this client keeps, newest first.
fn daemons_in(root: &Path) -> Result<Vec<DaemonEntry>, Failure> {
    match read(root, "daemons")? {
        Some(text) => serde_json::from_str::<Vec<DaemonEntry>>(&text)
            .map(normalize)
            .map_err(parse_failure),
        None => Ok(Vec::new()),
    }
}

/// Drops `url` from the daemon history; answers the history as JSON.
pub fn forget_daemon(url: String) -> Result<String, Failure> {
    forget_in(&root(), &url)
}

fn root() -> PathBuf {
    ride_daemon::RidePaths::default().root().to_path_buf()
}

fn pref_path(root: &Path, name: &str) -> PathBuf {
    root.join(format!("gui-{name}"))
}

fn read(root: &Path, name: &str) -> Result<Option<String>, Failure> {
    Ok(read_raw(root, name)?.filter(|text| !text.is_empty()))
}

fn read_raw(root: &Path, name: &str) -> Result<Option<String>, Failure> {
    match std::fs::read_to_string(pref_path(root, name)) {
        Ok(text) => Ok(Some(text.trim().to_string())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_failure(err)),
    }
}

fn write(root: &Path, name: &str, value: &str) -> Result<(), Failure> {
    std::fs::create_dir_all(root).map_err(io_failure)?;
    std::fs::write(pref_path(root, name), value).map_err(io_failure)
}

fn io_failure(err: std::io::Error) -> Failure {
    Failure {
        code: "pref_io".into(),
        message: err.to_string(),
        status: None,
        detail: None,
    }
}

fn parse_failure(err: serde_json::Error) -> Failure {
    Failure {
        code: "config_parse".into(),
        message: err.to_string(),
        status: None,
        detail: None,
    }
}

fn load_in(root: &Path) -> Result<String, Failure> {
    let entries = daemons_in(root)?;
    // An empty current is the local daemon, not a missing choice: only a
    // client that never chose falls back to the newest history entry.
    let current = read_raw(root, "daemon_current")?.unwrap_or_else(|| {
        entries
            .first()
            .map(|entry| entry.url.clone())
            .unwrap_or_default()
    });
    let token = entries
        .iter()
        .find(|entry| entry.url == current)
        .map(|entry| entry.token.clone())
        .unwrap_or_default();
    Ok(json!({
        "sidebar": read(root, "sidebar")?.unwrap_or_default(),
        "sidebar_mode": read(root, "sidebar_mode")?.unwrap_or_default(),
        "theme": read(root, "theme")?.unwrap_or_default(),
        "locale": read(root, "locale")?.unwrap_or_default(),
        "daemons": entries,
        "current": current,
        "token": token,
    })
    .to_string())
}

fn remember_in(root: &Path, url: &str, token: Option<&str>) -> Result<String, Failure> {
    let clean = url.trim();
    if clean.is_empty() {
        return Err(Failure::invalid("a daemon URL is needed"));
    }
    let entries = daemons_in(root)?;
    let next = remember(entries, clean, token, Utc::now().to_rfc3339());
    let text = serde_json::to_string(&next).map_err(parse_failure)?;
    write(root, "daemons", &text)?;
    Ok(text)
}

fn forget_in(root: &Path, url: &str) -> Result<String, Failure> {
    let clean = url.trim();
    let entries = daemons_in(root)?;
    let next: Vec<DaemonEntry> = entries
        .into_iter()
        .filter(|entry| entry.url != clean)
        .collect();
    let text = serde_json::to_string(&next).map_err(parse_failure)?;
    write(root, "daemons", &text)?;
    Ok(text)
}

/// `url` at the front of `entries`, its token kept when `token` is none.
fn remember(
    entries: Vec<DaemonEntry>,
    url: &str,
    token: Option<&str>,
    now: String,
) -> Vec<DaemonEntry> {
    let previous = entries
        .iter()
        .find(|entry| entry.url == url)
        .map(|entry| entry.token.clone());
    let entry = DaemonEntry {
        url: url.to_string(),
        token: token
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .or(previous)
            .unwrap_or_default(),
        last_used: now,
    };
    let mut next: Vec<DaemonEntry> = entries.into_iter().filter(|held| held.url != url).collect();
    next.insert(0, entry);
    next.truncate(HISTORY);
    next
}

/// Newest first, one entry per URL, malformed entries dropped.
fn normalize(entries: Vec<DaemonEntry>) -> Vec<DaemonEntry> {
    let mut by_url: BTreeMap<String, DaemonEntry> = BTreeMap::new();
    for entry in entries {
        let url = entry.url.trim().to_string();
        if url.is_empty() {
            continue;
        }
        let entry = DaemonEntry {
            url: url.clone(),
            token: entry.token.trim().to_string(),
            last_used: entry.last_used,
        };
        match by_url.get(&url) {
            Some(held) if held.last_used >= entry.last_used => {}
            _ => {
                by_url.insert(url, entry);
            }
        }
    }
    let mut list: Vec<DaemonEntry> = by_url.into_values().collect();
    list.sort_by(|a, b| b.last_used.cmp(&a.last_used));
    list.truncate(HISTORY);
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(url: &str, token: &str, at: &str) -> DaemonEntry {
        DaemonEntry {
            url: url.into(),
            token: token.into(),
            last_used: at.into(),
        }
    }

    #[test]
    fn history_is_newest_first_one_entry_per_url_and_bounded() {
        let entries = normalize(vec![
            entry("a", "", "2026-01-01T00:00:00Z"),
            entry("b", "", "2026-02-01T00:00:00Z"),
            entry("a", "t", "2026-03-01T00:00:00Z"),
            entry("", "x", "2026-04-01T00:00:00Z"),
        ]);
        let urls: Vec<&str> = entries.iter().map(|entry| entry.url.as_str()).collect();
        assert_eq!(urls, ["a", "b"]);
        assert_eq!(entries[0].token, "t");
    }

    fn temp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ride-prefs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_empty_current_means_the_local_daemon() {
        let root = temp_root();
        write(
            &root,
            "daemons",
            &serde_json::to_string(&vec![entry("https://remote", "t", "2026-01-01T00:00:00Z")])
                .unwrap(),
        )
        .unwrap();
        write(&root, "daemon_current", "").unwrap();
        let loaded: serde_json::Value = serde_json::from_str(&load_in(&root).unwrap()).unwrap();
        assert_eq!(loaded["current"], "");
        assert_eq!(loaded["token"], "");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_choice_falls_back_to_the_newest_daemon() {
        let root = temp_root();
        write(
            &root,
            "daemons",
            &serde_json::to_string(&vec![entry("https://remote", "t", "2026-01-01T00:00:00Z")])
                .unwrap(),
        )
        .unwrap();
        let loaded: serde_json::Value = serde_json::from_str(&load_in(&root).unwrap()).unwrap();
        assert_eq!(loaded["current"], "https://remote");
        assert_eq!(loaded["token"], "t");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remembering_keeps_the_old_token_and_moves_the_entry_first() {
        let entries = vec![
            entry("a", "old", "2026-01-01T00:00:00Z"),
            entry("b", "", "2026-02-01T00:00:00Z"),
        ];
        let next = remember(entries, "a", None, "2026-05-01T00:00:00Z".into());
        assert_eq!(next[0].url, "a");
        assert_eq!(next[0].token, "old");
        assert_eq!(next[1].url, "b");
        let next = remember(next, "a", Some("new"), "2026-06-01T00:00:00Z".into());
        assert_eq!(next[0].token, "new");
    }
}
