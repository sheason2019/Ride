//! Partitioned peer-side content-addressed `.wasm` cache and central-side
//! unpacked OCI assets cache helpers.
//!
//! Peer `.wasm` caches live strictly under `<home>/peer-cache/blobs/` and
//! never read or share Central's `<home>/blobs/sha256` store, preserving strict
//! role isolation even when both nodes share a `RidePaths` root.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::cas::{BlobCas, OciAssetIndex};
use super::state::{ModuleSource, ModuleState};
use super::{ModuleDirs, is_valid_sha256_hex, sha256_hex, unpack_assets_tar_gz};
use crate::host::RidePaths;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
const ASSETS_READY_MARKER: &str = ".assets-ready";

/// Returns the isolated peer `.wasm` CAS under `<home>/peer-cache/blobs/`.
pub(crate) fn peer_blob_cas(paths: &RidePaths) -> BlobCas {
    BlobCas::new(paths.peer_blob_cache())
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
            "assets module blob {sha256} failed sha256 verification"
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
        return Err("assets module blob is not a tar.gz archive".into());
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

impl super::ModuleLoader {
    pub(crate) fn prune_cwasm_cache(&self) {
        self.prune_cwasm_cache_with_extra(&HashSet::new());
    }

    /// Collects locally installed module WASM digests (fail-closed on any
    /// corrupt metadata or I/O error) plus `extra_keep` (e.g. active peer
    /// manifest digests), then removes unreferenced disk `.cwasm` files.
    pub(crate) fn prune_cwasm_cache_with_extra(&self, extra_keep: &HashSet<String>) {
        let mut keep = HashSet::new();
        let paths = &self.context().paths;
        let modules_root = ModuleDirs::modules_root(paths);
        match std::fs::read_dir(&modules_root) {
            Ok(entries) => {
                let cas = BlobCas::new(paths.blob_cache());
                for entry in entries {
                    let Ok(entry) = entry else {
                        return;
                    };
                    let dir_name = entry.file_name().to_string_lossy().into_owned();
                    if dir_name.starts_with('.') {
                        continue;
                    }
                    let dirs = ModuleDirs::from_dir_name(paths, &dir_name);
                    let state = match ModuleState::load(&dirs.state()) {
                        Ok(Some(state)) => state,
                        Ok(None) => continue,
                        Err(_) => return,
                    };
                    let oci_index = match OciAssetIndex::try_load(&dirs.code()) {
                        Ok(idx) => idx,
                        Err(_) => return,
                    };
                    if let Some(blob) = oci_index.and_then(|idx| idx.wasm_blob) {
                        keep.insert(blob.sha256);
                    } else if dirs.code().join(super::archive::MANIFEST).is_file() {
                        let manifest = match self.installed_manifest(&dirs) {
                            Ok(m) => m,
                            Err(_) => return,
                        };
                        if let Some(wasm) = manifest.wasm.as_deref() {
                            let Ok(rel) = super::archive::safe_relative(wasm) else {
                                return;
                            };
                            match std::fs::read(dirs.code().join(rel)) {
                                Ok(bytes) => {
                                    keep.insert(sha256_hex(&bytes));
                                }
                                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                                Err(_) => return,
                            }
                        }
                    }
                    if let ModuleSource::Oci {
                        digest,
                        last_good_digest,
                        ..
                    } = &state.source
                    {
                        if super::lifecycle::mark_oci_tree(&cas, digest, &mut keep).is_err() {
                            return;
                        }
                        if let Some(prev) = last_good_digest
                            && super::lifecycle::mark_oci_tree(&cas, prev, &mut keep).is_err()
                        {
                            return;
                        }
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return,
        }
        keep.extend(extra_keep.iter().cloned());
        self.context().runtime.prune_cwasm_cache(&keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_blob_cas_is_strictly_isolated_from_central_cas() {
        let home = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(home.path());
        let central_cas = BlobCas::new(paths.blob_cache());
        let peer_cas = peer_blob_cas(&paths);

        let payload = b"wasm-module-bytes";
        let digest = sha256_hex(payload);

        central_cas.write_verified(&digest, payload).unwrap();
        assert!(central_cas.read_verified(&digest).unwrap().is_some());
        assert_eq!(
            peer_cas.read_verified(&digest).unwrap(),
            None,
            "peer cache must remain isolated from central CAS"
        );

        peer_cas.write_verified(&digest, payload).unwrap();
        assert_eq!(
            peer_cas.read_verified(&digest).unwrap().as_deref(),
            Some(&payload[..])
        );
        assert!(paths.peer_blob_cache().join(&digest).is_file());

        // Corrupt entry in peer cache is evicted without touching central CAS.
        std::fs::write(paths.peer_blob_cache().join(&digest), b"corrupted").unwrap();
        assert_eq!(peer_cas.read_verified(&digest).unwrap(), None);
        assert!(!paths.peer_blob_cache().join(&digest).exists());
        assert!(central_cas.read_verified(&digest).unwrap().is_some());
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

    #[test]
    fn prune_cwasm_cache_retains_installed_and_extra_digests_and_fails_closed() {
        let home = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(home.path());
        let runtime = crate::WasmRuntime::with_cache_dir(paths.cwasm_cache()).unwrap();
        let loader = super::super::ModuleLoader::new(super::super::LoaderContext::new(
            runtime,
            paths.clone(),
            crate::NodeRole::Central,
        ));

        let installed_digest = sha256_hex(b"local-installed-wasm");
        let extra_digest = sha256_hex(b"peer-active-wasm");
        let stale_digest = sha256_hex(b"stale-wasm");

        let id = "local/installed";
        let dirs = ModuleDirs::new(&paths, id);
        std::fs::create_dir_all(dirs.code()).unwrap();
        ModuleState::new(id, "0.1.0").save(&dirs.state()).unwrap();
        OciAssetIndex {
            wasm_blob: Some(super::super::cas::OciBlobRef {
                sha256: installed_digest.clone(),
                size: 20,
            }),
            assets_layer: None,
            assets_prefix: None,
        }
        .save(&dirs.code())
        .unwrap();

        std::fs::create_dir_all(paths.cwasm_cache()).unwrap();
        let cwasm_file = |digest: &str| {
            paths.cwasm_cache().join(format!(
                "{}{digest}.cwasm",
                crate::wasm::cwasm_file_prefix()
            ))
        };
        for d in [&installed_digest, &extra_digest, &stale_digest] {
            std::fs::write(cwasm_file(d), b"cwasm").unwrap();
        }

        // Corrupt state.json on a second module must fail closed without removing anything.
        let bad_dirs = ModuleDirs::new(&paths, "local/corrupt");
        std::fs::create_dir_all(&bad_dirs.root).unwrap();
        std::fs::write(bad_dirs.state(), b"{not-json").unwrap();
        loader.prune_cwasm_cache_with_extra(&HashSet::from([extra_digest.clone()]));
        assert!(cwasm_file(&stale_digest).is_file());

        // Once the corrupt entry is gone, stale is pruned while installed + extra survive.
        std::fs::remove_dir_all(&bad_dirs.root).unwrap();
        loader.prune_cwasm_cache_with_extra(&HashSet::from([extra_digest.clone()]));
        assert!(cwasm_file(&installed_digest).is_file());
        assert!(cwasm_file(&extra_digest).is_file());
        assert!(!cwasm_file(&stale_digest).exists());
    }

    #[tokio::test]
    async fn gc_blobs_retains_non_oci_cwasm_and_fails_closed_on_corrupt_state() {
        let home = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(home.path());
        let runtime = crate::WasmRuntime::with_cache_dir(paths.cwasm_cache()).unwrap();
        let loader = super::super::ModuleLoader::new(super::super::LoaderContext::new(
            runtime,
            paths.clone(),
            crate::NodeRole::Central,
        ));

        let wasm_bytes = b"(component)";
        let non_oci_digest = sha256_hex(wasm_bytes);
        let stale_digest = sha256_hex(b"stale-non-oci");
        let id = "local/non-oci";
        let dirs = ModuleDirs::new(&paths, id);
        std::fs::create_dir_all(dirs.code()).unwrap();
        std::fs::write(
            dirs.code().join(super::super::archive::MANIFEST),
            serde_json::json!({
                "id": id,
                "version": "0.1.0",
                "protocol": crate::wasm::PROTOCOL_VERSION,
                "wasm": "mod.wasm"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(dirs.code().join("mod.wasm"), wasm_bytes).unwrap();
        ModuleState::new(id, "0.1.0").save(&dirs.state()).unwrap();

        std::fs::create_dir_all(paths.cwasm_cache()).unwrap();
        let cwasm_file = |digest: &str| {
            paths.cwasm_cache().join(format!(
                "{}{digest}.cwasm",
                crate::wasm::cwasm_file_prefix()
            ))
        };
        std::fs::write(cwasm_file(&non_oci_digest), b"cwasm").unwrap();
        std::fs::write(cwasm_file(&stale_digest), b"stale").unwrap();

        let bad_dirs = ModuleDirs::new(&paths, "local/bad-state");
        std::fs::create_dir_all(&bad_dirs.root).unwrap();
        std::fs::write(bad_dirs.state(), b"{bad").unwrap();
        loader.gc_blobs().await.expect("gc runs");
        assert!(
            cwasm_file(&stale_digest).is_file(),
            "corrupt state.json must fail closed for cwasm pruning during gc_blobs"
        );

        std::fs::remove_dir_all(&bad_dirs.root).unwrap();
        loader.gc_blobs().await.expect("gc runs cleanly");
        assert!(
            cwasm_file(&non_oci_digest).is_file(),
            "non-OCI installed module cwasm must survive gc_blobs"
        );
        assert!(!cwasm_file(&stale_digest).exists());
    }
}
