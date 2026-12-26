//! Peer central connection history, selected target, and stable peer
//! connect ID persisted atomically in `<root>/centrals.json`.

use std::collections::BTreeMap;
use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};

/// Maximum saved central entries kept in history.
const HISTORY: usize = 10;

/// Single consolidated peer central store file beside `state.json`.
const FILE: &str = "centrals.json";

/// One central a peer has saved or signed into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CentralEntry {
    pub url: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub last_used: String,
}

/// Snapshot returned to UI shells representing saved centrals and active target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CentralPrefsSnapshot {
    pub centrals: Vec<CentralEntry>,
    pub current: String,
    pub token: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct CentralsFile {
    #[serde(default)]
    centrals: Vec<CentralEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    current: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    connect_id: Option<String>,
}

/// Lists saved remote centrals, newest first. Returns empty if unreadable or missing.
pub fn list_centrals(root: &Path) -> Vec<CentralEntry> {
    read_file(root)
        .map(|f| normalize_entries(f.centrals))
        .unwrap_or_default()
}

/// Loads saved centrals, resolved active URL, and matching token.
///
/// `current` semantics:
/// - `None` (never chosen): falls back to newest saved central URL, or `""`.
/// - `Some("")`: explicitly targets the local embedded central (`token = ""`).
/// - `Some(url)`: targets `url` and returns its stored token if any.
pub fn load_central_prefs(root: &Path) -> std::io::Result<CentralPrefsSnapshot> {
    let file = read_file(root)?;
    let centrals = normalize_entries(file.centrals);
    let current = match file.current {
        Some(value) => value.trim().to_string(),
        None => centrals
            .first()
            .map(|entry| entry.url.clone())
            .unwrap_or_default(),
    };
    let token = if current.is_empty() {
        String::new()
    } else {
        centrals
            .iter()
            .find(|entry| entry.url == current)
            .map(|entry| entry.token.clone())
            .unwrap_or_default()
    };
    Ok(CentralPrefsSnapshot {
        centrals,
        current,
        token,
    })
}

/// Persists the explicitly selected active central URL (`""` for local embedded central).
pub fn set_current_central(root: &Path, current: &str) -> std::io::Result<()> {
    let mut file = read_file(root)?;
    file.current = Some(current.trim().to_string());
    write_file(root, &file)
}

/// Returns the stable peer `connect_id`, generating and persisting one if absent.
pub fn peer_connect_id(root: &Path) -> String {
    let loaded = read_file(root);
    let mut file = match &loaded {
        Ok(f) => f.clone(),
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "warning: centrals.json unreadable ({err}); using ephemeral connect_id without overwriting"
                );
                return uuid::Uuid::new_v4()
                    .simple()
                    .to_string()
                    .chars()
                    .take(8)
                    .collect();
            }
            CentralsFile::default()
        }
    };
    if let Some(existing) = file.connect_id.as_deref()
        && (4..=32).contains(&existing.len())
        && existing.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return existing.to_string();
    }
    let generated: String = uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect();
    file.connect_id = Some(generated.clone());
    if let Err(err) = write_file(root, &file) {
        eprintln!("warning: failed to persist connect_id to centrals.json: {err}");
    }
    generated
}

/// The token `url` was last issued, when the home keeps one that is not empty.
pub fn stored_token(root: &Path, url: &str) -> Option<String> {
    let clean = url.trim();
    list_centrals(root)
        .into_iter()
        .find(|entry| entry.url == clean)
        .map(|entry| entry.token)
        .filter(|token| !token.is_empty())
}

/// Notes `url` at the front of the history, `token` its sign-in.
pub fn remember_token(root: &Path, url: &str, token: &str) -> std::io::Result<()> {
    remember_central(root, url, Some(token))
}

/// Adds or promotes `url` in the history. When `token` is `None`, preserves any
/// existing non-empty token already recorded for `url`.
pub fn remember_central(root: &Path, url: &str, token: Option<&str>) -> std::io::Result<()> {
    let clean = url.trim();
    if clean.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a central URL is needed",
        ));
    }
    let mut file = read_file(root)?;
    let held = normalize_entries(file.centrals);
    let resolved_token = match token {
        Some(t) => t.trim().to_string(),
        None => held
            .iter()
            .find(|entry| entry.url == clean)
            .map(|entry| entry.token.clone())
            .unwrap_or_default(),
    };
    let mut next = vec![CentralEntry {
        url: clean.to_string(),
        token: resolved_token,
        last_used: Utc::now().to_rfc3339(),
    }];
    next.extend(held.into_iter().filter(|entry| entry.url != clean));
    next.truncate(HISTORY);
    file.centrals = next;
    write_file(root, &file)
}

/// Removes `url` from the saved central history.
pub fn forget_central(root: &Path, url: &str) -> std::io::Result<()> {
    let clean = url.trim();
    let mut file = read_file(root)?;
    file.centrals.retain(|entry| entry.url.trim() != clean);
    file.centrals = normalize_entries(file.centrals);
    write_file(root, &file)
}

fn normalize_entries(entries: Vec<CentralEntry>) -> Vec<CentralEntry> {
    let mut by_url: BTreeMap<String, CentralEntry> = BTreeMap::new();
    for entry in entries {
        let url = entry.url.trim().to_string();
        if url.is_empty() {
            continue;
        }
        let normalized = CentralEntry {
            url: url.clone(),
            token: entry.token.trim().to_string(),
            last_used: entry.last_used,
        };
        match by_url.get(&url) {
            Some(held) if held.last_used >= normalized.last_used => {}
            _ => {
                by_url.insert(url, normalized);
            }
        }
    }
    let mut list: Vec<CentralEntry> = by_url.into_values().collect();
    list.sort_by(|a, b| b.last_used.cmp(&a.last_used));
    list.truncate(HISTORY);
    list
}

fn read_file(root: &Path) -> std::io::Result<CentralsFile> {
    let path = root.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CentralsFile::default());
        }
        Err(err) => return Err(err),
    };
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if stripped.trim().is_empty() {
        return Ok(CentralsFile::default());
    }
    serde_json::from_str::<CentralsFile>(stripped).map_err(corrupt)
}

fn write_file(root: &Path, file: &CentralsFile) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(file).map_err(corrupt)?;
    bytes.push(b'\n');
    crate::storage::write_bytes_atomic(&root.join(FILE), &bytes)
}

fn corrupt(err: serde_json::Error) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remember_preserve_forget_current_and_connect_id_roundtrip() {
        let root = std::env::temp_dir().join(format!("ride-store-{}", uuid::Uuid::new_v4()));
        remember_token(&root, "https://one", "t1").unwrap();
        remember_token(&root, "https://two", "t2").unwrap();
        remember_central(&root, "https://one", None).unwrap();
        assert_eq!(stored_token(&root, "https://one").as_deref(), Some("t1"));
        assert_eq!(stored_token(&root, "https://two").as_deref(), Some("t2"));
        assert_eq!(stored_token(&root, "https://none"), None);

        // `current = None` falls back to newest central.
        let fallback = load_central_prefs(&root).unwrap();
        assert_eq!(fallback.current, "https://one");
        assert_eq!(fallback.token, "t1");
        assert_eq!(fallback.centrals.len(), 2);

        // Explicit empty string targets local central with empty token.
        set_current_central(&root, "").unwrap();
        let local = load_central_prefs(&root).unwrap();
        assert_eq!(local.current, "");
        assert_eq!(local.token, "");

        // Explicit remote target resolves its stored token.
        set_current_central(&root, "https://two").unwrap();
        let remote = load_central_prefs(&root).unwrap();
        assert_eq!(remote.current, "https://two");
        assert_eq!(remote.token, "t2");

        // Stable peer connect ID persists in the same centrals.json file.
        let cid1 = peer_connect_id(&root);
        let cid2 = peer_connect_id(&root);
        assert_eq!(cid1.len(), 8);
        assert_eq!(cid1, cid2);

        forget_central(&root, "https://one").unwrap();
        let after = list_centrals(&root);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].url, "https://two");

        let _ = std::fs::remove_dir_all(&root);
    }
}
