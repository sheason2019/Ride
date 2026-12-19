//! Client appearance preferences and daemon connection history stored in
//! `~/.ride/gui-*` for seamless compatibility with existing Ride setups.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::error::Failure;

const HISTORY: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonEntry {
    pub url: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub last_used: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefsSnapshot {
    pub theme: String,
    pub locale: String,
    pub daemons: Vec<DaemonEntry>,
    pub current: String,
    pub token: String,
}

pub fn load_prefs() -> Result<PrefsSnapshot, Failure> {
    load_in(&root())
}

pub fn save_pref(name: &str, value: &str) -> Result<(), Failure> {
    save_in(&root(), name, value)
}

pub fn remember_daemon(url: &str, token: Option<&str>) -> Result<Vec<DaemonEntry>, Failure> {
    remember_in(&root(), url, token)
}

pub fn forget_daemon(url: &str) -> Result<Vec<DaemonEntry>, Failure> {
    forget_in(&root(), url)
}

pub fn list_daemons() -> Result<Vec<DaemonEntry>, Failure> {
    daemons_in(&root())
}

pub fn token_for(url: &str) -> Result<Option<String>, Failure> {
    Ok(daemons_in(&root())?
        .into_iter()
        .find(|entry| entry.url == url)
        .map(|entry| entry.token)
        .filter(|token| !token.is_empty()))
}

pub fn gui_connect_id() -> String {
    gui_connect_id_in(&root())
}

fn gui_connect_id_in(root: &Path) -> String {
    if let Ok(Some(existing)) = read(root, "connect_id")
        && (4..=32).contains(&existing.len())
        && existing.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return existing;
    }
    let generated: String = uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect();
    let _ = write(root, "connect_id", &generated);
    generated
}

fn root() -> PathBuf {
    ride_kernel::RidePaths::default().root().to_path_buf()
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

pub fn save_in(root: &Path, name: &str, value: &str) -> Result<(), Failure> {
    if !matches!(name, "theme" | "locale" | "daemon_current") {
        return Err(Failure::invalid(format!("unknown preference `{name}`")));
    }
    write(root, name, value)
}

pub fn daemons_in(root: &Path) -> Result<Vec<DaemonEntry>, Failure> {
    match read(root, "daemons")? {
        Some(text) => serde_json::from_str::<Vec<DaemonEntry>>(&text)
            .map(normalize)
            .map_err(parse_failure),
        None => Ok(Vec::new()),
    }
}

pub fn load_in(root: &Path) -> Result<PrefsSnapshot, Failure> {
    let entries = daemons_in(root)?;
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
    Ok(PrefsSnapshot {
        theme: read(root, "theme")?.unwrap_or_default(),
        locale: read(root, "locale")?.unwrap_or_default(),
        daemons: entries,
        current,
        token,
    })
}

pub fn remember_in(
    root: &Path,
    url: &str,
    token: Option<&str>,
) -> Result<Vec<DaemonEntry>, Failure> {
    let clean = url.trim();
    if clean.is_empty() {
        return Err(Failure::invalid("a daemon URL is needed"));
    }
    let entries = daemons_in(root)?;
    let next = remember(entries, clean, token, Utc::now().to_rfc3339());
    let text = serde_json::to_string(&next).map_err(parse_failure)?;
    write(root, "daemons", &text)?;
    Ok(next)
}

pub fn forget_in(root: &Path, url: &str) -> Result<Vec<DaemonEntry>, Failure> {
    let clean = url.trim();
    let entries = daemons_in(root)?;
    let next: Vec<DaemonEntry> = entries
        .into_iter()
        .filter(|entry| entry.url != clean)
        .collect();
    let text = serde_json::to_string(&next).map_err(parse_failure)?;
    write(root, "daemons", &text)?;
    Ok(next)
}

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

    fn temp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ride-tauri-prefs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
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
        let loaded = load_in(&root).unwrap();
        assert_eq!(loaded.current, "");
        assert_eq!(loaded.token, "");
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
        let loaded = load_in(&root).unwrap();
        assert_eq!(loaded.current, "https://remote");
        assert_eq!(loaded.token, "t");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn save_remember_and_forget_roundtrip_gui_files() {
        let root = temp_root();
        save_in(&root, "theme", "dark").unwrap();
        save_in(&root, "locale", "zh").unwrap();
        assert!(save_in(&root, "unknown_key", "x").is_err());

        let list = remember_in(&root, "https://a.example", Some("tok1")).unwrap();
        assert_eq!(list.len(), 1);
        let list = remember_in(&root, "https://b.example", Some("tok2")).unwrap();
        assert_eq!(list[0].url, "https://b.example");
        let list = remember_in(&root, "https://a.example", None).unwrap();
        assert_eq!(list[0].url, "https://a.example");
        assert_eq!(list[0].token, "tok1");

        let list = forget_in(&root, "https://a.example").unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].url, "https://b.example");

        let loaded = load_in(&root).unwrap();
        assert_eq!(loaded.theme, "dark");
        assert_eq!(loaded.locale, "zh");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn gui_connect_id_persists_stable_id_across_calls() {
        let root = temp_root();
        let first = gui_connect_id_in(&root);
        assert_eq!(first.len(), 8);
        assert!(first.chars().all(|c| c.is_ascii_alphanumeric()));
        let second = gui_connect_id_in(&root);
        assert_eq!(second, first);
        let _ = std::fs::remove_dir_all(&root);
    }
}
