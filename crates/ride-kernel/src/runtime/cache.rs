//! Partitioned peer-side content-addressed `.wasm` and unpacked `assets` caches.
//!
//! Peer caches live strictly under `<home>/client-cache/{blobs,ui}` and never
//! read or share Center's `<home>/blobs/sha256` store, preserving strict role
//! isolation even when both nodes share a `RidePaths` root.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::bundle::{
    PeerBundleModuleEntry, cas::BlobCas, is_valid_sha256_hex, sha256_hex, unpack_assets_tar_gz,
};
use crate::host::RidePaths;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
const ASSETS_READY_MARKER: &str = ".assets-ready";

/// Returns the isolated peer `.wasm` CAS under `<home>/client-cache/blobs/`.
pub(crate) fn peer_blob_cas(paths: &RidePaths) -> BlobCas {
    BlobCas::new(paths.client_blob_cache())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_blob_cas_is_strictly_isolated_from_center_cas() {
        let home = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(home.path());
        let center_cas = BlobCas::new(paths.blob_cache());
        let peer_cas = peer_blob_cas(&paths);

        let payload = b"wasm-module-bytes";
        let digest = sha256_hex(payload);

        center_cas.write_verified(&digest, payload).unwrap();
        assert!(center_cas.read_verified(&digest).unwrap().is_some());
        assert_eq!(
            peer_cas.read_verified(&digest).unwrap(),
            None,
            "peer cache must remain isolated from center CAS"
        );

        peer_cas.write_verified(&digest, payload).unwrap();
        assert_eq!(
            peer_cas.read_verified(&digest).unwrap().as_deref(),
            Some(&payload[..])
        );
        assert!(paths.client_blob_cache().join(&digest).is_file());

        // Corrupt entry in peer cache is evicted without touching center CAS.
        std::fs::write(paths.client_blob_cache().join(&digest), b"corrupted").unwrap();
        assert_eq!(peer_cas.read_verified(&digest).unwrap(), None);
        assert!(!paths.client_blob_cache().join(&digest).exists());
        assert!(center_cas.read_verified(&digest).unwrap().is_some());
    }

    #[test]
    fn write_cached_assets_verifies_sha_unpacks_and_blocks_traversal() {
        let tmp = tempfile::tempdir().unwrap();

        fn assets_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
            let mut gz = Vec::new();
            {
                let encoder =
                    flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
                let mut builder = tar::Builder::new(encoder);
                for (name, bytes) in entries {
                    let mut hdr = tar::Header::new_ustar();
                    hdr.set_size(bytes.len() as u64);
                    hdr.set_mode(0o644);
                    hdr.set_mtime(0);
                    hdr.set_cksum();
                    builder.append_data(&mut hdr, *name, *bytes).unwrap();
                }
                builder.finish().unwrap();
            }
            gz
        }

        let good_tar_gz = assets_tar_gz(&[("entry.js", b"export const ok = true;")]);
        let good_sha = sha256_hex(&good_tar_gz);

        let dir = write_cached_assets(tmp.path(), &good_sha, &good_tar_gz).expect("valid cache");
        assert!(dir.join("entry.js").is_file());
        assert!(has_cached_assets(tmp.path(), &good_sha));
        assert!(write_cached_assets(tmp.path(), &"0".repeat(64), &good_tar_gz).is_err());

        let evil_tar_gz = {
            let mut gz = Vec::new();
            {
                let encoder =
                    flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
                let mut builder = tar::Builder::new(encoder);
                let mut hdr = tar::Header::new_ustar();
                hdr.set_size(3);
                hdr.set_mode(0o644);
                hdr.set_mtime(0);
                let path_bytes = b"../escape.js";
                hdr.as_mut_bytes()[..path_bytes.len()].copy_from_slice(path_bytes);
                hdr.set_cksum();
                builder.append(&hdr, &b"bad"[..]).unwrap();
                builder.finish().unwrap();
            }
            gz
        };
        let evil_sha = sha256_hex(&evil_tar_gz);
        assert!(write_cached_assets(tmp.path(), &evil_sha, &evil_tar_gz).is_err());
    }
}
