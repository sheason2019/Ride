//! `bundles/<name>/state.json`: everything the host remembers about a bundle
//! that is not in the published artifact.
//!
//! `bundle.json` is the publisher's file. It has to stay byte-identical to
//! what was signed and hashed, and an upgrade replaces it wholesale, so
//! `enabled` cannot live there (a host edit would change the artifact's hash)
//! and would not survive (the replace would drop it). This file is the host's
//! half, and it sits above `data/` — the guest's only preopen is
//! `bundles/<name>/data`, so a bundle can neither read nor rewrite the record
//! of what it was allowed to do.
//!
//! Writing is `temp` + `rename` within the same directory, so a reader either
//! sees the previous file or the next one.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::wasm::DangerousPermission;

/// The `format` this module reads and writes. A file with another number is
/// from a future daemon: refused rather than guessed at.
pub const STATE_FORMAT: u32 = 1;

/// Where a bundle came from, for the listing and for a later upgrade to know
/// what it is upgrading from. Only `binary` is produced in this phase.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BundleSource {
    /// A zip the caller handed over: no origin to remember.
    #[default]
    Binary,
    /// A local directory that was packed and installed.
    Path { path: String },
    /// An artifact URL, the form a later phase downloads from.
    Url { url: String },
}

/// The host's record of one installed bundle.
///
/// `enabled` is an intention, not a guarantee: whether a bundle actually runs
/// is decided by `pending`, the declared dangerous permissions minus the
/// approved ones. A hand-edit that sets `enabled: true` on a bundle whose
/// permissions were never approved therefore changes nothing — the boot gate
/// reads both fields and mounts only when `pending` is empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleState {
    pub format: u32,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub enabled: bool,
    /// The dangerous permissions a user approved, one at a time. A subset of
    /// what the manifest declares, never a superset: approval is what the
    /// instantiated `BundleContext` is built from, and it cannot be widened
    /// later without another install.
    #[serde(default)]
    pub approved: Vec<DangerousPermission>,
    /// The artifact's digest: `sha256` over the sorted `(path, sha256)` list,
    /// so an upgrade or a boot can tell the disk from the record.
    #[serde(default)]
    pub sha256: String,
    /// The onion position this bundle was mounted at. Kept across
    /// disable/enable so re-enabling puts it back where it was rather than at
    /// the end of the chain.
    #[serde(default)]
    pub order: usize,
    #[serde(default)]
    pub source: BundleSource,
    #[serde(default)]
    pub installed_at: String,
    /// Why this bundle is not running, when it is not: a failed `init`, a
    /// digest that no longer matches the disk. Cleared on a successful mount.
    #[serde(default)]
    pub last_error: Option<String>,
}

impl BundleState {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            format: STATE_FORMAT,
            name: name.into(),
            version: version.into(),
            enabled: false,
            approved: Vec::new(),
            sha256: String::new(),
            order: 0,
            source: BundleSource::default(),
            installed_at: timestamp(),
            last_error: None,
        }
    }

    /// Read one bundle's state. A missing file is `None` — an install stages
    /// it last, so its absence means "not committed" rather than "broken".
    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("{}: {err}", path.display())),
        };
        let state: Self =
            serde_json::from_str(&raw).map_err(|err| format!("{}: {err}", path.display()))?;
        if state.format != STATE_FORMAT {
            return Err(format!(
                "{}: state format {}, expected {STATE_FORMAT}",
                path.display(),
                state.format
            ));
        }
        Ok(Some(state))
    }

    /// Write this state, atomically: a fully written temporary file in the
    /// same directory replaces the old one in a single `rename`.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let raw = serde_json::to_string_pretty(self).map_err(|err| err.to_string())?;
        let parent = path
            .parent()
            .ok_or_else(|| format!("{}: state has no parent directory", path.display()))?;
        std::fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, format!("{raw}\n"))
            .map_err(|err| format!("{}: {err}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|err| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {err}", path.display())
        })
    }

    /// The digest of what is on disk: `sha256` over `(path, sha256)` pairs
    /// sorted by path, one `path\0sha256\n` line each. Sorted so a
    /// re-unpack of the same tree hashes the same, and not the crate's
    /// `DefaultHasher` cache key, which is not stable across processes.
    pub fn digest(files: &[(String, Vec<u8>)]) -> String {
        use sha2::{Digest, Sha256};
        let mut sorted: Vec<_> = files
            .iter()
            .map(|(path, bytes)| (path.clone(), hex_sha256(bytes)))
            .collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        let mut hasher = Sha256::new();
        for (path, digest) in sorted {
            hasher.update(path.as_bytes());
            hasher.update([0u8]);
            hasher.update(digest.as_bytes());
            hasher.update(b"\n");
        }
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

/// One file's `sha256`, lower-case hex.
pub fn hex_sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ride-bundle-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn a_state_round_trips_through_its_file() {
        let dir = scratch("round-trip");
        let path = dir.join("state.json");
        assert!(
            BundleState::load(&path)
                .expect("missing reads as none")
                .is_none()
        );
        let mut state = BundleState::new("hello-bundle", "0.2.0");
        state.enabled = true;
        state.approved = vec![DangerousPermission::HostFs];
        state.order = 7;
        state.sha256 = "abc".into();
        state.save(&path).expect("state saves");
        let read = BundleState::load(&path)
            .expect("state loads")
            .expect("state exists");
        assert_eq!(read, state);
        // The temporary file is gone: a rename, not a copy.
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_state_from_another_format_is_refused() {
        let dir = scratch("format");
        let path = dir.join("state.json");
        std::fs::write(&path, r#"{"format":99,"name":"x","version":"1"}"#).expect("write");
        let err = BundleState::load(&path).expect_err("a future format is refused");
        assert!(err.contains("state format 99"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_digest_ignores_file_order() {
        let a = ("a.wasm".to_string(), b"one".to_vec());
        let b = ("b.wasm".to_string(), b"two".to_vec());
        let forward = BundleState::digest(&[a.clone(), b.clone()]);
        let backward = BundleState::digest(&[b, a]);
        assert_eq!(forward, backward);
        assert_eq!(forward.len(), 64);
        let changed = BundleState::digest(&[
            ("a.wasm".to_string(), b"one".to_vec()),
            ("b.wasm".to_string(), b"three".to_vec()),
        ]);
        assert_ne!(forward, changed);
    }
}
