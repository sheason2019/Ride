//! What this client has read of one daemon, kept as the daemon keeps it.
//!
//! A host's files hang under `<home>/cache/<host>`, and an owner's — an agent
//! or a Story — under its id there: its row (`agent.json` / `story.json`),
//! its conversation, its media, and, for a Story, the saves it holds. Reads
//! are served from here and the pushes fill it, so a client starts on what it
//! already has and a daemon that is away still leaves its conversations open.

use crate::RidePaths;
use crate::http::ApiError;
use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// The conversation, as a client keeps it: the snapshot it started from and
/// the updates applied since.
const SNAPSHOT: &str = "snapshot.loro";
const UPDATES: &str = "updates.log";
const MEDIA: &str = "media";

/// One daemon's cache, under this client's home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    /// The cache of the daemon at `host` (its URL), or none when this client
    /// has no home to keep one in.
    pub fn of(paths: &RidePaths, host: &str) -> Self {
        Self {
            root: paths.cache().join(host_dir(host)),
        }
    }

    /// Where one owner's files hang.
    pub fn owner(&self, owner: &str) -> PathBuf {
        self.root.join(owner)
    }

    /// The row of `owner`: `agent.json` for an agent, `story.json` for a
    /// Story — the daemon's own names.
    pub fn row(&self, owner: &str, file: &str) -> PathBuf {
        self.owner(owner).join(file)
    }

    /// The conversation of `owner`: the snapshot a client opened from and
    /// the updates it applied since.
    pub fn conversation(&self, owner: &str) -> PathBuf {
        self.owner(owner).join("conversation")
    }

    pub fn snapshot(&self, owner: &str) -> PathBuf {
        self.conversation(owner).join(SNAPSHOT)
    }

    pub fn updates(&self, owner: &str) -> PathBuf {
        self.conversation(owner).join(UPDATES)
    }

    /// One file of `owner`'s media, as the conversation names it; none when
    /// the name climbs out of the media directory or is not a path below it.
    pub fn media(&self, owner: &str, relative: &str) -> Option<PathBuf> {
        let mut path = self.owner(owner).join(MEDIA);
        for part in relative.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
                return None;
            }
            path.push(part);
        }
        Some(path)
    }

    /// The file `name`, a relative path under `owner`'s directory, when every
    /// part of it is one a path can hold: what a record names never reaches
    /// out of it.
    pub fn file(&self, owner: &str, name: &str) -> Option<PathBuf> {
        let mut path = self.owner(owner);
        for part in name.split('/') {
            let safe = !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            if !safe {
                return None;
            }
            path.push(part);
        }
        Some(path)
    }

    /// Every owner this cache holds, as the directories it has.
    pub fn owners(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut owners: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        owners.sort();
        owners
    }

    /// Reads what the daemon answers at `path`, keeping it; when the daemon
    /// is away, answers what was kept. A refusal is the daemon's answer and
    /// is passed on as it is.
    pub async fn read_through<T, F>(&self, path: &Path, fetch: F) -> Result<T, ApiError>
    where
        T: serde::Serialize + serde::de::DeserializeOwned,
        F: std::future::Future<Output = Result<T, ApiError>>,
    {
        match fetch.await {
            Ok(value) => {
                if let Ok(json) = serde_json::to_vec(&value) {
                    let _ = self.write(path, &json).await;
                }
                Ok(value)
            }
            Err(err) if err.status().is_none() => match self.read(path).await {
                Some(bytes) => match serde_json::from_slice(&bytes) {
                    Ok(kept) => Ok(kept),
                    Err(_) => Err(err),
                },
                None => Err(err),
            },
            Err(err) => Err(err),
        }
    }

    /// What the cache holds at `path`, when it holds anything.
    pub async fn read(&self, path: &Path) -> Option<Vec<u8>> {
        tokio::fs::read(path).await.ok()
    }

    /// Puts `bytes` at `path`, whole or not at all.
    pub async fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let temp = path.with_extension(format!("tmp-{}", Uuid::new_v4()));
        tokio::fs::write(&temp, bytes).await?;
        tokio::fs::rename(&temp, path).await
    }

    /// Adds `bytes` to the end of `path`: an update applied to a
    /// conversation, kept as one line in base64, so no byte of it can pass
    /// for the end of a line and a write cut short is a line that does not
    /// decode.
    pub async fn append(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        use base64::Engine;
        use tokio::io::AsyncWriteExt;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut line = base64::engine::general_purpose::STANDARD
            .encode(bytes)
            .into_bytes();
        line.push(b'\n');
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .await?;
        file.write_all(&line).await
    }

    /// Adds `lines` — whole lines, in the format [`Cache::append`] writes —
    /// to the end of `path` in one open: a batch of updates shares the one
    /// write a frame each would have taken.
    pub async fn append_lines(&self, path: &Path, lines: &[u8]) -> io::Result<()> {
        use tokio::io::AsyncWriteExt;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .await?;
        file.write_all(lines).await
    }

    /// The conversation's updates since its snapshot, oldest first. A line
    /// that does not decode is a write cut short: it and what follows are
    /// left out.
    pub async fn updates_since(&self, owner: &str) -> Vec<Vec<u8>> {
        let Ok(raw) = tokio::fs::read(self.updates(owner)).await else {
            return Vec::new();
        };
        raw.split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map_while(|line| {
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, line).ok()
            })
            .collect()
    }

    /// Forgets an owner's files: the daemon no longer has it.
    pub async fn remove(&self, owner: &str) {
        let _ = tokio::fs::remove_dir_all(self.owner(owner)).await;
    }
}

/// One URL as a directory name: its host and port, nothing a path cannot
/// hold.
fn host_dir(host: &str) -> String {
    let without_scheme = host.split_once("://").map(|(_, rest)| rest).unwrap_or(host);
    let trimmed = without_scheme.trim_end_matches('/');
    let mut name = String::with_capacity(trimmed.len());
    for c in trimmed.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
            name.push(c);
        } else if c == ':' {
            name.push('_');
        }
    }
    if name.is_empty() {
        "daemon".to_string()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_names_its_directory() {
        assert_eq!(host_dir("https://sheason.site:30005"), "sheason.site_30005");
        assert_eq!(host_dir("http://127.0.0.1:17433/"), "127.0.0.1_17433");
        assert_eq!(host_dir(""), "daemon");
    }

    #[tokio::test]
    async fn an_owner_is_laid_out_as_the_daemon_lays_it_out() {
        let home = std::env::temp_dir().join(format!("ride-cache-{}", Uuid::new_v4()));
        let paths = RidePaths::new(&home);
        let cache = Cache::of(&paths, "https://host:1234");
        let owner = "5a2b";
        assert_eq!(
            cache.row(owner, "agent.json"),
            home.join("cache/host_1234/5a2b/agent.json")
        );
        assert_eq!(
            cache.conversation(owner),
            home.join("cache/host_1234/5a2b/conversation")
        );

        cache
            .write(&cache.row(owner, "agent.json"), b"{}")
            .await
            .unwrap();
        assert_eq!(cache.owners(), vec![owner.to_string()]);
        assert_eq!(
            cache.read(&cache.row(owner, "agent.json")).await,
            Some(b"{}".to_vec())
        );
        cache.remove(owner).await;
        assert!(cache.owners().is_empty());
        let _ = tokio::fs::remove_dir_all(home).await;
    }
}
