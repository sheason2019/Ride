//! Host-level content-addressed blob store (`<home>/blobs/sha256/`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::{is_valid_sha256_hex, sha256_hex};

pub const OCI_ASSETS_FILE: &str = ".oci-assets.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OciBlobRef {
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OciAssetIndex {
    #[serde(default)]
    pub ui_layers: BTreeMap<String, OciBlobRef>,
    #[serde(default)]
    pub wasm_blobs: BTreeMap<String, OciBlobRef>,
}

impl OciAssetIndex {
    pub fn load(code_dir: &Path) -> Option<Self> {
        let path = code_dir.join(OCI_ASSETS_FILE);
        let raw = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let path = dir.join(OCI_ASSETS_FILE);
        let body = serde_json::to_string_pretty(self).map_err(|err| err.to_string())?;
        std::fs::write(&path, body).map_err(|err| format!("{}: {err}", path.display()))
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct BlobCas {
    root: PathBuf,
}

impl BlobCas {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path_for(&self, hex: &str) -> Result<PathBuf, String> {
        if !is_valid_sha256_hex(hex) {
            return Err(format!("invalid sha256 hex digest `{hex}`"));
        }
        Ok(self.root.join(hex))
    }

    /// Returns `true` if `hex` is present on disk, matches `expected_size` (if
    /// given), and passes SHA-256 verification. Corrupt files are removed.
    pub fn has_verified(&self, hex: &str, expected_size: Option<u64>) -> bool {
        let Ok(path) = self.path_for(hex) else {
            return false;
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            return false;
        };
        if !meta.is_file() {
            return false;
        }
        if let Some(size) = expected_size
            && meta.len() != size
        {
            let _ = std::fs::remove_file(&path);
            return false;
        }
        matches!(self.read_verified(hex), Ok(Some(_)))
    }

    /// Reads and verifies `hex`. Returns `Ok(None)` if absent or corrupt (and
    /// removes corrupt entries so a pull fetches a fresh copy).
    pub fn read_verified(&self, hex: &str) -> Result<Option<Vec<u8>>, String> {
        let path = self.path_for(hex)?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("{}: {err}", path.display())),
        };
        if sha256_hex(&bytes) != hex {
            let _ = std::fs::remove_file(&path);
            return Ok(None);
        }
        Ok(Some(bytes))
    }

    /// Verifies `bytes` against `hex` and stores it atomically in the CAS.
    pub fn write_verified(&self, hex: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        let target = self.path_for(hex)?;
        let actual = sha256_hex(bytes);
        if actual != hex {
            return Err(format!(
                "CAS write sha256 mismatch: expected `{hex}`, got `{actual}`"
            ));
        }
        if target.is_file()
            && std::fs::read(&target)
                .map(|existing| sha256_hex(&existing) == hex)
                .unwrap_or(false)
        {
            return Ok(target);
        }
        write_atomic_file(&target, bytes)?;
        Ok(target)
    }

    /// Hardlinks (or copies across filesystems) cached blob `hex` to `dst`.
    pub fn link_or_copy_to(&self, hex: &str, dst: &Path) -> Result<(), String> {
        let src = self.path_for(hex)?;
        if !src.is_file() {
            return Err(format!("CAS blob `sha256:{hex}` is missing"));
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        if dst.exists() {
            let _ = std::fs::remove_file(dst);
        }
        if std::fs::hard_link(&src, dst).is_ok() {
            return Ok(());
        }
        std::fs::copy(&src, dst).map_err(|err| format!("{}: {err}", dst.display()))?;
        Ok(())
    }

    pub fn list_digests(&self) -> Result<Vec<(String, u64)>, String> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_valid_sha256_hex(&name) {
                continue;
            }
            if let Ok(meta) = entry.metadata()
                && meta.is_file()
            {
                out.push((name, meta.len()));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    pub fn remove(&self, hex: &str) -> Result<bool, String> {
        let path = self.path_for(hex)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(format!("{}: {err}", path.display())),
        }
    }
}

pub fn write_atomic_file(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", target.display()))?;
    std::fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("blob");
    let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|err| format!("{}: {err}", tmp.display()))?;
    if let Err(err) = std::fs::rename(&tmp, target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {err}", target.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_verify_link_and_evict_corrupt() {
        let tmp = tempfile::tempdir().unwrap();
        let cas = BlobCas::new(tmp.path().join("blobs/sha256"));
        let bytes = b"hello oci cas";
        let hex = sha256_hex(bytes);

        let err = cas.write_verified(&hex, b"tampered").unwrap_err();
        assert!(err.contains("mismatch"), "{err}");

        cas.write_verified(&hex, bytes).unwrap();
        assert!(cas.has_verified(&hex, Some(bytes.len() as u64)));
        assert_eq!(
            cas.read_verified(&hex).unwrap().as_deref(),
            Some(&bytes[..])
        );

        let dst = tmp.path().join("staged/hello.wasm");
        cas.link_or_copy_to(&hex, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), bytes);

        // Corrupt the CAS file on disk -> read_verified detects and removes it.
        std::fs::write(cas.path_for(&hex).unwrap(), b"bad").unwrap();
        assert!(!cas.has_verified(&hex, None));
        assert!(cas.read_verified(&hex).unwrap().is_none());
    }
}
