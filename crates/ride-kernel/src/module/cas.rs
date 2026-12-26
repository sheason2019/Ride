//! Host-level content-addressed blob store (`<home>/blobs/sha256/`).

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_blob: Option<OciBlobRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_layer: Option<OciBlobRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_prefix: Option<String>,
}

impl OciAssetIndex {
    pub fn try_load(code_dir: &Path) -> Result<Option<Self>, String> {
        let path = code_dir.join(OCI_ASSETS_FILE);
        match std::fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map(Some)
                .map_err(|err| format!("{}: {err}", path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("{}: {err}", path.display())),
        }
    }

    pub fn load(code_dir: &Path) -> Option<Self> {
        match Self::try_load(code_dir) {
            Ok(val) => val,
            Err(err) => {
                eprintln!("warning: failed to load OCI asset index: {err}");
                None
            }
        }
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

    /// Returns `true` if `hex` is present on disk and matches `expected_size`
    /// (if given), without re-reading and re-hashing the file contents.
    /// Entries whose size does not match `expected_size` are removed.
    pub fn has_blob(&self, hex: &str, expected_size: Option<u64>) -> bool {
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
        true
    }

    /// Returns `true` if `hex` is present on disk, matches `expected_size` (if
    /// given), and passes SHA-256 verification. Corrupt files are removed.
    pub fn has_verified(&self, hex: &str, expected_size: Option<u64>) -> bool {
        self.has_blob(hex, expected_size) && matches!(self.read_verified(hex), Ok(Some(_)))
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

    /// Places cached blob `hex` at `dst`: a hard link when the filesystem
    /// allows it, otherwise an atomic copy (temp file + rename in `dst`'s
    /// directory). Android's app sandbox denies `link` under SELinux
    /// (`denied { link }`), and a cross-device stage denies it with
    /// `EXDEV`; both degrade to the copy instead of failing the install.
    pub fn link_or_copy_to(&self, hex: &str, dst: &Path) -> Result<(), String> {
        let src = self.path_for(hex)?;
        if !src.is_file() {
            return Err(format!("CAS blob `sha256:{hex}` is missing"));
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        if let Err(err) = std::fs::remove_file(dst)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("{}: {err}", dst.display()));
        }
        place_with_link(&src, dst, try_hard_link)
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

/// The link attempt `place_with_link` falls back from. On Android the app
/// sandbox's SELinux policy denies `link` outright, so the attempt is
/// skipped entirely — asking anyway only earns a `denied { link }` audit
/// line per blob — and the copy path runs directly.
fn try_hard_link(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "android")]
    {
        let _ = (src, dst);
        Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
    }
    #[cfg(not(target_os = "android"))]
    std::fs::hard_link(src, dst)
}

/// Whether a failed link falls back to copying: the link was *denied*
/// (Android SELinux, a read-only or no-hardlink mount: `EACCES`/`EPERM`)
/// or the stage lives on another device (`EXDEV`). Any other failure —
/// a missing source, a vanished parent — is a real error and surfaces.
fn link_denied(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(unix)]
    {
        // EPERM | EACCES | EXDEV: `kind()` reports some of these as
        // `Uncategorized`, so the raw errno is checked too.
        matches!(err.raw_os_error(), Some(1 | 13 | 18))
    }
    #[cfg(windows)]
    {
        // ERROR_ACCESS_DENIED (5) | ERROR_NOT_SAME_DEVICE (17).
        matches!(err.raw_os_error(), Some(5 | 17))
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Links `src` to `dst` with `link`; when the link is denied, copies
/// atomically instead. `link` is a parameter so tests can stage a denial
/// on any host.
fn place_with_link(
    src: &Path,
    dst: &Path,
    link: fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    match link(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if link_denied(&err) => copy_atomic(src, dst),
        Err(err) => Err(format!("{}: {err}", dst.display())),
    }
}

/// Copies `src` onto `dst` atomically: a temp file in `dst`'s directory,
/// then one rename, so a reader never sees a half-staged blob.
fn copy_atomic(src: &Path, dst: &Path) -> Result<(), String> {
    let parent = dst
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", dst.display()))?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = dst.file_name().and_then(|s| s.to_str()).unwrap_or("blob");
    let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    if let Err(err) = std::fs::copy(src, &tmp) {
        return Err(format!("{}: {err}", tmp.display()));
    }
    if let Err(err) = std::fs::rename(&tmp, dst) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {err}", dst.display()));
    }
    Ok(())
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
        assert!(cas.has_blob(&hex, Some(bytes.len() as u64)));
        assert!(cas.has_verified(&hex, Some(bytes.len() as u64)));
        assert_eq!(
            cas.read_verified(&hex).unwrap().as_deref(),
            Some(&bytes[..])
        );

        let dst = tmp.path().join("staged/hello.wasm");
        cas.link_or_copy_to(&hex, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), bytes);

        // Size mismatch causes has_blob to evict the truncated/corrupt entry immediately.
        assert!(!cas.has_blob(&hex, Some(bytes.len() as u64 + 1)));
        assert!(!cas.path_for(&hex).unwrap().exists());

        // Corrupt the CAS file on disk -> read_verified detects and removes it.
        cas.write_verified(&hex, bytes).unwrap();
        std::fs::write(cas.path_for(&hex).unwrap(), b"bad").unwrap();
        assert!(!cas.has_verified(&hex, None));
        assert!(cas.read_verified(&hex).unwrap().is_none());
    }

    fn denied_link(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
    }

    #[cfg(unix)]
    fn exdev_link(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::from_raw_os_error(18))
    }

    fn missing_source_link(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::from(std::io::ErrorKind::NotFound))
    }

    #[test]
    fn a_denied_link_falls_back_to_an_atomic_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("blob");
        std::fs::write(&src, b"staged bytes").unwrap();
        let dst = tmp.path().join("code/staged.wasm");
        std::fs::create_dir_all(dst.parent().unwrap()).unwrap();

        place_with_link(&src, &dst, denied_link).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"staged bytes");
        // The temp file was renamed into place, not left beside it.
        let leftovers: Vec<_> = std::fs::read_dir(dst.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no temp leftovers: {leftovers:?}");

        // A fresh stage replaces the previous file rather than failing.
        std::fs::write(&src, b"newer bytes").unwrap();
        place_with_link(&src, &dst, denied_link).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"newer bytes");
    }

    #[cfg(unix)]
    #[test]
    fn a_cross_device_link_falls_back_to_a_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("blob");
        std::fs::write(&src, b"cross device").unwrap();
        let dst = tmp.path().join("staged.wasm");
        place_with_link(&src, &dst, exdev_link).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"cross device");
    }

    #[test]
    fn a_real_link_error_is_not_masked_by_a_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("blob");
        std::fs::write(&src, b"bytes").unwrap();
        let dst = tmp.path().join("staged.wasm");
        let err = place_with_link(&src, &dst, missing_source_link).unwrap_err();
        assert!(err.contains("staged.wasm"), "{err}");
        assert!(!dst.exists(), "nothing is staged on a real error");
    }

    #[test]
    fn link_denied_classifies_errno() {
        assert!(link_denied(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
        assert!(!link_denied(&std::io::Error::from(
            std::io::ErrorKind::NotFound
        )));
        #[cfg(unix)]
        for errno in [1, 13, 18] {
            assert!(
                link_denied(&std::io::Error::from_raw_os_error(errno)),
                "errno {errno} falls back to a copy"
            );
        }
    }
}
