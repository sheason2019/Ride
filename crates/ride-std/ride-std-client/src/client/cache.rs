//! What this client has read of one daemon, kept as the daemon keeps it.
//!
//! A host's files hang under `/bundle/cache/<host>`, and an owner's — an
//! agent — under its id there: its row (`agent.json`) and its media. Reads are
//! served from here and the pushes fill it, so a client starts on what it
//! already has and a daemon that is away still leaves its listings open. The
//! conversation itself is the persistence module's copy, kept under the same
//! root by that module.

use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MEDIA: &str = "media";

/// Where every client keeps what it has read: its bundle's private sandbox.
const CACHE_ROOT: &str = "/bundle/cache";

/// One daemon's cache, under this client's bundle sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    /// The cache of the daemon at `host` (its URL).
    pub fn of(host: &str) -> Self {
        Self {
            root: Path::new(CACHE_ROOT).join(host_dir(host)),
        }
    }

    /// Where one owner's files hang.
    pub fn owner(&self, owner: &str) -> PathBuf {
        self.root.join(owner)
    }

    /// The row of `owner`: `agent.json` — the daemon's own name.
    pub fn row(&self, owner: &str, file: &str) -> PathBuf {
        self.owner(owner).join(file)
    }

    /// This daemon's cache root, as the persistence module names its copies.
    pub fn root(&self) -> &Path {
        &self.root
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

    pub async fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("tmp-{}", Uuid::new_v4()));
        std::fs::write(&temp, bytes)?;
        std::fs::rename(&temp, path)
    }

    pub async fn remove(&self, owner: &str) {
        let dir = self.owner(owner);
        let _ = std::fs::remove_file(dir.join("agent.json"));
        let _ = std::fs::remove_dir_all(dir.join(MEDIA));
        let _ = std::fs::remove_dir(dir);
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
