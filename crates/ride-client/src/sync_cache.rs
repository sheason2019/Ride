//! Content-addressed `.wasm` and `assets` blob cache helpers.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ride_kernel::bundle::{
    PeerBundleModuleEntry, cas::write_atomic_file, is_valid_sha256_hex, sha256_hex,
    unpack_assets_tar_gz,
};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
const ASSETS_READY_MARKER: &str = ".assets-ready";

pub(crate) fn blob_path(cache_dir: &Path, sha256: &str) -> Option<PathBuf> {
    if !is_valid_sha256_hex(sha256) {
        return None;
    }
    Some(cache_dir.join(format!("{sha256}.wasm")))
}

pub(crate) fn assets_cache_dir(assets_cache_root: &Path, sha256: &str) -> Option<PathBuf> {
    if !is_valid_sha256_hex(sha256) {
        return None;
    }
    Some(assets_cache_root.join(sha256))
}

pub(crate) fn has_cached_assets(assets_cache_root: &Path, sha256: &str) -> bool {
    let Some(dir) = assets_cache_dir(assets_cache_root, sha256) else {
        return false;
    };
    dir.join(ASSETS_READY_MARKER).is_file()
}

pub(crate) fn resolve_cached_assets_dir(
    assets_cache_root: &Path,
    entry: &PeerBundleModuleEntry,
) -> Option<PathBuf> {
    entry
        .assets_sha256
        .as_deref()
        .filter(|sha| has_cached_assets(assets_cache_root, sha))
        .and_then(|sha| assets_cache_dir(assets_cache_root, sha))
}

/// Reads a cached `.wasm` blob if present and matching `sha256`. Corrupt files
/// are removed so the next sync downloads a clean copy.
pub(crate) fn read_cached_blob(cache_dir: &Path, sha256: &str) -> Option<Vec<u8>> {
    let path = blob_path(cache_dir, sha256)?;
    let bytes = std::fs::read(&path).ok()?;
    if sha256_hex(&bytes) == sha256 {
        return Some(bytes);
    }
    let _ = std::fs::remove_file(&path);
    None
}

/// Atomically stores a verified `.wasm` blob in the content-addressed cache.
pub(crate) fn write_cached_blob(
    cache_dir: &Path,
    sha256: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let Some(target) = blob_path(cache_dir, sha256) else {
        return Err("invalid sha256 digest".into());
    };
    if sha256_hex(bytes) != sha256 {
        return Err(format!("bundle blob {sha256} failed sha256 verification"));
    }
    write_atomic_file(&target, bytes)
}

/// Verifies `sha256`, unpacks the assets `.tar.gz` archive safely into a staging
/// directory, and atomically promotes it to `<assets_cache_root>/<sha256>/`.
pub(crate) fn write_cached_assets(
    assets_cache_root: &Path,
    sha256: &str,
    blob_bytes: &[u8],
) -> Result<PathBuf, String> {
    let Some(target) = assets_cache_dir(assets_cache_root, sha256) else {
        return Err("invalid assets sha256 digest".into());
    };
    if sha256_hex(blob_bytes) != sha256 {
        return Err(format!(
            "assets bundle blob {sha256} failed sha256 verification"
        ));
    }
    if target.join(ASSETS_READY_MARKER).is_file() {
        return Ok(target);
    }
    std::fs::create_dir_all(assets_cache_root)
        .map_err(|err| format!("{}: {err}", assets_cache_root.display()))?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging = assets_cache_root.join(format!(".{sha256}.{}.{seq}.tmp", std::process::id()));
    if !blob_bytes.starts_with(b"\x1f\x8b") {
        return Err("assets bundle blob is not a tar.gz archive".into());
    }
    let unpack_res = unpack_assets_tar_gz(blob_bytes, &staging).and_then(|()| {
        std::fs::write(staging.join(ASSETS_READY_MARKER), b"1").map_err(|err| err.to_string())
    });
    if let Err(err) = unpack_res {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }
    if target.exists() {
        if target.join(ASSETS_READY_MARKER).is_file() {
            let _ = std::fs::remove_dir_all(&staging);
            return Ok(target);
        }
        let _ = std::fs::remove_dir_all(&target);
    }
    if let Err(err) = std::fs::rename(&staging, &target) {
        let _ = std::fs::remove_dir_all(&staging);
        if target.join(ASSETS_READY_MARKER).is_file() {
            return Ok(target);
        }
        return Err(format!("{}: {err}", target.display()));
    }
    Ok(target)
}
