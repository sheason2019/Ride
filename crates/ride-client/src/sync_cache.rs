//! Content-addressed `.wasm` / `ui` blob cache and override-mode manifest collection.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ride_kernel::bundle::{
    ClientBundleModuleEntry, cas::write_atomic_file, is_valid_sha256_hex, sha256_hex,
    unpack_ui_tar_gz,
};
use ride_kernel::host::RidePaths;
use ride_kernel::wasm::ModuleTarget;

use super::sync::{SyncedClientModule, SyncedTuiModule, SyncedUiModule};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
const UI_READY_MARKER: &str = ".ui-ready";

pub(crate) fn blob_path(cache_dir: &Path, sha256: &str) -> Option<PathBuf> {
    if !is_valid_sha256_hex(sha256) {
        return None;
    }
    Some(cache_dir.join(format!("{sha256}.wasm")))
}

pub(crate) fn ui_cache_dir(ui_cache_root: &Path, sha256: &str) -> Option<PathBuf> {
    if !is_valid_sha256_hex(sha256) {
        return None;
    }
    Some(ui_cache_root.join(sha256))
}

pub(crate) fn has_cached_ui(ui_cache_root: &Path, sha256: &str) -> bool {
    let Some(dir) = ui_cache_dir(ui_cache_root, sha256) else {
        return false;
    };
    dir.join(UI_READY_MARKER).is_file()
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

/// Verifies `sha256`, unpacks the UI `.tar.gz` archive safely into a staging
/// directory, and atomically promotes it to `<ui_cache_root>/<sha256>/`.
pub(crate) fn write_cached_ui(
    ui_cache_root: &Path,
    sha256: &str,
    blob_bytes: &[u8],
) -> Result<PathBuf, String> {
    let Some(target) = ui_cache_dir(ui_cache_root, sha256) else {
        return Err("invalid ui sha256 digest".into());
    };
    if sha256_hex(blob_bytes) != sha256 {
        return Err(format!(
            "ui bundle blob {sha256} failed sha256 verification"
        ));
    }
    if target.join(UI_READY_MARKER).is_file() {
        return Ok(target);
    }
    std::fs::create_dir_all(ui_cache_root)
        .map_err(|err| format!("{}: {err}", ui_cache_root.display()))?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging = ui_cache_root.join(format!(".{sha256}.{}.{seq}.tmp", std::process::id()));
    if !blob_bytes.starts_with(b"\x1f\x8b") {
        return Err("ui bundle blob is not a tar.gz archive".into());
    }
    let unpack_res = unpack_ui_tar_gz(blob_bytes, &staging, None).and_then(|()| {
        std::fs::write(staging.join(UI_READY_MARKER), b"1").map_err(|err| err.to_string())
    });
    if let Err(err) = unpack_res {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }
    if target.exists() {
        if target.join(UI_READY_MARKER).is_file() {
            let _ = std::fs::remove_dir_all(&staging);
            return Ok(target);
        }
        let _ = std::fs::remove_dir_all(&target);
    }
    if let Err(err) = std::fs::rename(&staging, &target) {
        let _ = std::fs::remove_dir_all(&staging);
        if target.join(UI_READY_MARKER).is_file() {
            return Ok(target);
        }
        return Err(format!("{}: {err}", target.display()));
    }
    Ok(target)
}

pub(crate) fn collect_synced_ui_modules(
    ui_cache_root: &Path,
    modules: &[ClientBundleModuleEntry],
) -> Vec<SyncedUiModule> {
    let mut out = Vec::new();
    for entry in modules {
        let Some(ui) = entry.manifest.ui.as_ref() else {
            continue;
        };
        let cache_dir = entry
            .ui_sha256
            .as_deref()
            .filter(|sha| has_cached_ui(ui_cache_root, sha))
            .and_then(|sha| ui_cache_dir(ui_cache_root, sha));
        out.push(SyncedUiModule {
            bundle: entry.bundle.clone(),
            version: entry.version.clone(),
            module: entry.manifest.name.clone(),
            ui: ui.clone(),
            ui_sha256: entry.ui_sha256.clone(),
            cache_dir,
        });
    }
    out
}

pub(crate) fn collect_synced_tui_modules(
    blob_cache_root: &Path,
    modules: &[ClientBundleModuleEntry],
) -> Vec<SyncedTuiModule> {
    let mut out = Vec::new();
    for entry in modules {
        let Some(tui) = entry.manifest.tui.as_ref() else {
            continue;
        };
        let wasm_path = entry
            .tui_sha256
            .as_deref()
            .and_then(|sha| blob_path(blob_cache_root, sha))
            .filter(|path| path.is_file());
        out.push(SyncedTuiModule {
            bundle: entry.bundle.clone(),
            version: entry.version.clone(),
            module: entry.manifest.name.clone(),
            tui: tui.clone(),
            tui_sha256: entry.tui_sha256.clone(),
            wasm_path,
        });
    }
    out
}

pub(crate) fn modules_from_override_dir(
    dir: &Path,
    paths: &RidePaths,
    bus: &ride_kernel::Bus,
) -> (
    Vec<SyncedClientModule>,
    Vec<SyncedUiModule>,
    Vec<SyncedTuiModule>,
) {
    let Ok(raw) = std::fs::read_to_string(dir.join("bundle.json")) else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let Ok(manifest) = ride_kernel::wasm::BundleManifest::parse(&raw) else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let mut clients = Vec::new();
    let mut uis = Vec::new();
    let mut tuis = Vec::new();
    for module in manifest.modules {
        let mut capabilities = module.capabilities.clone();
        if let Some(ui) = module.ui.as_ref() {
            capabilities.extend(ui.capabilities.iter().cloned());
        }
        if module.target == ModuleTarget::Client {
            let sandbox_dir = bus
                .module_sandbox_for(&manifest.name, &module.name)
                .unwrap_or_else(|| paths.module_sandbox(&manifest.name, &module.name));
            let sha256 = module
                .wasm
                .as_deref()
                .and_then(|rel| std::fs::read(dir.join(rel)).ok())
                .map(|bytes| sha256_hex(&bytes))
                .unwrap_or_default();
            clients.push(SyncedClientModule {
                bundle: manifest.name.clone(),
                version: manifest.version.clone(),
                module: module.name.clone(),
                sha256,
                capabilities,
                sandbox_dir,
            });
        }
        if let Some(ui) = module.ui {
            let assets_dir = dir.join(ui.normalized_assets());
            let ui_sha256 = assets_dir
                .is_dir()
                .then(|| hash_dir_sha256(&assets_dir))
                .flatten();
            uis.push(SyncedUiModule {
                bundle: manifest.name.clone(),
                version: manifest.version.clone(),
                module: module.name.clone(),
                ui,
                ui_sha256,
                cache_dir: assets_dir.is_dir().then_some(assets_dir),
            });
        }
        if let Some(tui) = module.tui {
            let wasm_file = dir.join(tui.normalized_wasm());
            let (tui_sha256, wasm_path) = if wasm_file.is_file() {
                let sha = std::fs::read(&wasm_file).ok().map(|b| sha256_hex(&b));
                (sha, Some(wasm_file))
            } else {
                (None, None)
            };
            tuis.push(SyncedTuiModule {
                bundle: manifest.name.clone(),
                version: manifest.version.clone(),
                module: module.name,
                tui,
                tui_sha256,
                wasm_path,
            });
        }
    }
    (clients, uis, tuis)
}

fn hash_dir_sha256(root: &Path) -> Option<String> {
    let mut files = BTreeMap::<String, Vec<u8>>::new();
    collect_dir_files(root, root, &mut files).ok()?;
    let mut buf = Vec::new();
    for (rel, bytes) in files {
        buf.extend_from_slice(rel.as_bytes());
        buf.push(0);
        buf.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        buf.extend_from_slice(&bytes);
    }
    Some(sha256_hex(&buf))
}

fn collect_dir_files(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_dir_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, std::fs::read(&path)?);
        }
    }
    Ok(())
}
