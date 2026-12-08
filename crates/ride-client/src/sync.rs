//! Client-side bundle sync loop, manifest reconciliation, and content-addressed `.wasm` / `ui` cache.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::sync::atomic::{AtomicU64, Ordering};

use ride_kernel::KernelError;
use ride_kernel::bundle::{
    ClientBundleModuleEntry, MAX_BUNDLE_ARTIFACT_BYTES, MAX_BUNDLE_ENTRIES, is_valid_sha256_hex,
    safe_relative, sha256_hex,
};
use ride_kernel::host::RidePaths;
use ride_kernel::wasm::{ModuleTarget, ModuleTuiManifest, ModuleUiManifest, wasm_executor};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use zip::ZipArchive;

use super::{AbortGuard, Client, ClientInner, ConnectionState};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
const UI_READY_MARKER: &str = ".ui-ready";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedUiModule {
    pub bundle: String,
    pub version: String,
    pub module: String,
    pub ui: ModuleUiManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedTuiModule {
    pub bundle: String,
    pub version: String,
    pub module: String,
    pub tui: ModuleTuiManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tui_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedClientModule {
    pub bundle: String,
    pub version: String,
    pub module: String,
    pub sha256: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub sandbox_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum BundleSyncState {
    Connecting,
    FetchingManifest,
    Downloading {
        completed: usize,
        total: usize,
        current: String,
        bytes_done: u64,
        bytes_total: u64,
    },
    Mounting {
        completed: usize,
        total: usize,
        current: String,
    },
    Ready {
        module_count: usize,
        client_module_count: usize,
        ui_module_count: usize,
    },
    Error {
        message: String,
    },
}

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
    std::fs::create_dir_all(cache_dir).map_err(|err| format!("{}: {err}", cache_dir.display()))?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = cache_dir.join(format!(".{sha256}.{}.{seq}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|err| format!("{}: {err}", tmp.display()))?;
    if let Err(err) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {err}", target.display()));
    }
    Ok(())
}

/// Verifies `sha256`, unpacks the UI zip safely into a staging directory, and
/// atomically promotes it to `<ui_cache_root>/<sha256>/`.
pub(crate) fn write_cached_ui(
    ui_cache_root: &Path,
    sha256: &str,
    zip_bytes: &[u8],
) -> Result<PathBuf, String> {
    let Some(target) = ui_cache_dir(ui_cache_root, sha256) else {
        return Err("invalid ui sha256 digest".into());
    };
    if sha256_hex(zip_bytes) != sha256 {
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
    if let Err(err) = unpack_ui_zip_to_dir(zip_bytes, &staging) {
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

fn unpack_ui_zip_to_dir(zip_bytes: &[u8], staging: &Path) -> Result<(), String> {
    let mut archive = ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|err| format!("unreadable ui bundle zip: {err}"))?;
    if archive.len() > MAX_BUNDLE_ENTRIES {
        return Err(format!(
            "ui bundle holds {} entries, more than {MAX_BUNDLE_ENTRIES} allowed",
            archive.len()
        ));
    }
    std::fs::create_dir_all(staging).map_err(|err| err.to_string())?;
    let mut total = 0usize;
    let mut seen = HashSet::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| format!("ui entry {index} unreadable: {err}"))?;
        let name = entry
            .name()
            .map_err(|err| format!("ui entry {index} invalid name: {err}"))?
            .into_owned();
        if name.ends_with('/') {
            continue;
        }
        let rel = safe_relative(&name)?;
        if !seen.insert(rel.clone()) {
            return Err(format!("ui bundle repeats `{name}`"));
        }
        total = total
            .checked_add(entry.size() as usize)
            .ok_or_else(|| "ui bundle is too large".to_string())?;
        if total > MAX_BUNDLE_ARTIFACT_BYTES {
            return Err("ui bundle exceeds size cap".into());
        }
        let dst = staging.join(&rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let mut content = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut content)
            .map_err(|err| format!("reading ui `{name}` failed: {err}"))?;
        std::fs::write(&dst, content).map_err(|err| err.to_string())?;
    }
    std::fs::write(staging.join(UI_READY_MARKER), b"1").map_err(|err| err.to_string())?;
    Ok(())
}

pub(crate) fn spawn_sync_loop(weak: Weak<ClientInner>) -> AbortGuard {
    let abort = wasm_executor()
        .spawn(async move {
            let Some(first) = weak.upgrade() else { return };
            let client = Client { inner: first };
            let mut linked = client.bundle_channel().linked_watch();
            let mut link_error = client.bundle_channel().link_error_watch();
            let mut bundles = client.bundle_channel().watch();
            if *linked.borrow() {
                let _ = client.sync_bundles().await;
            } else if let Some(message) = link_error.borrow().clone().or_else(|| {
                client
                    .orchestrator()
                    .connections()
                    .and_then(|hub| hub.last_error())
                    .map(|err| err.to_string())
            }) {
                client.set_error_state(message);
            }
            drop(client);
            loop {
                tokio::select! {
                    changed = linked.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let Some(inner) = weak.upgrade() else { break };
                        let client = Client { inner };
                        if *linked.borrow_and_update() {
                            let _ = client.sync_bundles().await;
                        } else {
                            let err_msg = link_error.borrow().clone();
                            client.set_disconnected_or_error(err_msg);
                        }
                    }
                    changed = link_error.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let Some(inner) = weak.upgrade() else { break };
                        let client = Client { inner };
                        if !*linked.borrow()
                            && let Some(message) = link_error.borrow_and_update().clone()
                        {
                            client.set_error_state(message);
                        }
                    }
                    changed = bundles.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        bundles.borrow_and_update();
                        let Some(inner) = weak.upgrade() else { break };
                        let client = Client { inner };
                        if *linked.borrow() {
                            let _ = client.sync_bundles().await;
                        }
                    }
                }
            }
        })
        .abort_handle();
    AbortGuard(abort)
}

fn error_message(err: &KernelError) -> String {
    let msg = err.reason();
    if msg.trim().is_empty() {
        err.to_string()
    } else {
        msg
    }
}

impl Client {
    pub(crate) fn set_error_state(&self, message: String) {
        let _ = self.inner.sync_state.send_replace(BundleSyncState::Error {
            message: message.clone(),
        });
        let _ = self
            .inner
            .connection_state
            .send_replace(ConnectionState::Error { message });
    }

    pub(crate) fn set_disconnected_or_error(&self, message: Option<String>) {
        match message {
            Some(msg) => self.set_error_state(msg),
            None => {
                let _ = self
                    .inner
                    .sync_state
                    .send_replace(BundleSyncState::Connecting);
                let _ = self
                    .inner
                    .connection_state
                    .send_replace(ConnectionState::Connecting);
            }
        }
    }

    pub fn sync_state(&self) -> watch::Receiver<BundleSyncState> {
        self.inner.sync_state.subscribe()
    }

    pub fn ui_modules(&self) -> watch::Receiver<Vec<SyncedUiModule>> {
        self.inner.ui_modules.clone()
    }

    pub fn current_ui_modules(&self) -> Vec<SyncedUiModule> {
        self.inner.ui_modules.borrow().clone()
    }

    pub fn tui_modules(&self) -> watch::Receiver<Vec<SyncedTuiModule>> {
        self.inner.tui_modules.clone()
    }

    pub fn current_tui_modules(&self) -> Vec<SyncedTuiModule> {
        self.inner.tui_modules.borrow().clone()
    }

    pub fn client_modules(&self) -> watch::Receiver<Vec<SyncedClientModule>> {
        self.inner.client_modules.clone()
    }

    pub fn current_client_modules(&self) -> Vec<SyncedClientModule> {
        self.inner.client_modules.borrow().clone()
    }

    /// Synchronizes all enabled client WASM modules and UI asset bundles from the
    /// daemon manifest in a completely bundle-agnostic way.
    pub async fn sync_bundles(&self) -> Result<BundleSyncState, KernelError> {
        if self.inner.override_mode {
            return Ok(self.inner.sync_state.borrow().clone());
        }
        let _guard = self.inner.sync_lock.lock().await;
        if !*self.bundle_channel().linked_watch().borrow() {
            self.reconnect();
        }
        let _ = self
            .inner
            .sync_state
            .send_replace(BundleSyncState::FetchingManifest);
        if !self.connection_ready() {
            let _ = self
                .inner
                .connection_state
                .send_replace(ConnectionState::Syncing);
        }
        let manifest = match self.bundle_channel().client_manifest().await {
            Ok(manifest) => manifest,
            Err(err) => {
                self.set_error_state(error_message(&err));
                return Err(err);
            }
        };
        let cache_dir = self.inner.paths.client_blob_cache();
        let ui_cache_dir = self.inner.paths.client_ui_cache();
        if let Err(err) = self
            .download_missing_blobs(&cache_dir, &ui_cache_dir, &manifest.modules)
            .await
        {
            self.set_error_state(error_message(&err));
            return Err(err);
        }
        let (any_changed, synced_clients) = match self
            .reconcile_client_modules(&cache_dir, &manifest.modules)
            .await
        {
            Ok(outcome) => outcome,
            Err(err) => {
                self.set_error_state(error_message(&err));
                return Err(err);
            }
        };
        let synced_ui = collect_synced_ui_modules(&ui_cache_dir, &manifest.modules);
        let synced_tui = collect_synced_tui_modules(&cache_dir, &manifest.modules);
        let client_module_count = synced_clients.len();
        let ui_module_count = synced_ui.len();
        let _ = self.inner.client_modules_tx.send(synced_clients);
        let _ = self.inner.ui_modules_tx.send(synced_ui);
        let _ = self.inner.tui_modules_tx.send(synced_tui);
        if any_changed {
            self.reconnect();
        }
        let ready = BundleSyncState::Ready {
            module_count: manifest.modules.len(),
            client_module_count,
            ui_module_count,
        };
        let _ = self.inner.sync_state.send_replace(ready.clone());
        let _ = self
            .inner
            .connection_state
            .send_replace(ConnectionState::Connected {
                module_count: manifest.modules.len(),
                client_module_count,
                ui_module_count,
            });
        Ok(ready)
    }

    async fn download_missing_blobs(
        &self,
        cache_dir: &Path,
        ui_cache_root: &Path,
        modules: &[ClientBundleModuleEntry],
    ) -> Result<(), KernelError> {
        #[derive(Clone, Copy)]
        enum BlobKind {
            Wasm,
            UiZip,
        }
        let mut seen = HashSet::new();
        let mut missing = Vec::new();
        for entry in modules {
            if entry.manifest.target == ModuleTarget::Client
                && !entry.sha256.is_empty()
                && seen.insert(entry.sha256.clone())
                && read_cached_blob(cache_dir, &entry.sha256).is_none()
            {
                missing.push((
                    BlobKind::Wasm,
                    entry.sha256.clone(),
                    entry.manifest.name.clone(),
                    entry.size,
                ));
            }
            if let Some(ui_sha) = entry.ui_sha256.as_deref()
                && seen.insert(ui_sha.to_string())
                && !has_cached_ui(ui_cache_root, ui_sha)
            {
                missing.push((
                    BlobKind::UiZip,
                    ui_sha.to_string(),
                    format!("{} (ui)", entry.manifest.name),
                    entry.ui_size.unwrap_or(0),
                ));
            }
            if let Some(tui_sha) = entry.tui_sha256.as_deref()
                && seen.insert(tui_sha.to_string())
                && read_cached_blob(cache_dir, tui_sha).is_none()
            {
                missing.push((
                    BlobKind::Wasm,
                    tui_sha.to_string(),
                    format!("{} (tui)", entry.manifest.name),
                    entry.tui_size.unwrap_or(0),
                ));
            }
        }
        let total = missing.len();
        if total == 0 {
            return Ok(());
        }
        let bytes_total: u64 = missing.iter().map(|(_, _, _, size)| *size).sum();
        let mut bytes_done = 0u64;
        for (idx, (kind, sha256, label, size)) in missing.into_iter().enumerate() {
            let _ = self
                .inner
                .sync_state
                .send_replace(BundleSyncState::Downloading {
                    completed: idx,
                    total,
                    current: label.clone(),
                    bytes_done,
                    bytes_total,
                });
            let bytes = ride_kernel::http_client::fetch_bundle_blob(
                &self.inner.url,
                &self.inner.credential,
                &sha256,
            )
            .await?;
            match kind {
                BlobKind::Wasm => {
                    write_cached_blob(cache_dir, &sha256, &bytes)
                        .map_err(KernelError::Transport)?;
                }
                BlobKind::UiZip => {
                    write_cached_ui(ui_cache_root, &sha256, &bytes)
                        .map_err(KernelError::Transport)?;
                }
            }
            bytes_done = bytes_done.saturating_add(size.max(bytes.len() as u64));
            let _ = self
                .inner
                .sync_state
                .send_replace(BundleSyncState::Downloading {
                    completed: idx + 1,
                    total,
                    current: label,
                    bytes_done,
                    bytes_total,
                });
        }
        Ok(())
    }

    async fn reconcile_client_modules(
        &self,
        cache_dir: &Path,
        modules: &[ClientBundleModuleEntry],
    ) -> Result<(bool, Vec<SyncedClientModule>), KernelError> {
        let Some(loader) = self.bus().loader() else {
            return Err(KernelError::Transport(
                "client orchestrator has no module loader".into(),
            ));
        };
        let wasm_entries: Vec<&ClientBundleModuleEntry> = modules
            .iter()
            .filter(|entry| {
                entry.manifest.target == ModuleTarget::Client && !entry.sha256.is_empty()
            })
            .collect();
        let desired_keys: HashSet<(&str, &str)> = wasm_entries
            .iter()
            .map(|entry| (entry.bundle.as_str(), entry.manifest.name.as_str()))
            .collect();
        let stale: Vec<(String, String)> = self
            .inner
            .runtime
            .mounted_entries()
            .into_iter()
            .filter(|entry| !desired_keys.contains(&(entry.bundle.as_str(), entry.module.as_str())))
            .map(|entry| (entry.bundle, entry.module))
            .collect();
        let mut any_changed = false;
        for (bundle, module) in stale {
            self.inner
                .runtime
                .unload(self.bus(), &bundle, &module)
                .await?;
            any_changed = true;
        }
        let pending: Vec<&ClientBundleModuleEntry> = wasm_entries
            .iter()
            .copied()
            .filter(|entry| {
                !self.inner.runtime.is_mounted_with_sha(
                    &entry.bundle,
                    &entry.manifest.name,
                    &entry.sha256,
                )
            })
            .collect();
        let total = pending.len();
        let mut sandboxes: HashMap<(String, String), PathBuf> = HashMap::new();
        for (idx, entry) in pending.into_iter().enumerate() {
            let name = &entry.manifest.name;
            let _ = self
                .inner
                .sync_state
                .send_replace(BundleSyncState::Mounting {
                    completed: idx,
                    total,
                    current: name.clone(),
                });
            let bytes = match read_cached_blob(cache_dir, &entry.sha256) {
                Some(bytes) => bytes,
                None => {
                    let fetched = ride_kernel::http_client::fetch_bundle_blob(
                        &self.inner.url,
                        &self.inner.credential,
                        &entry.sha256,
                    )
                    .await?;
                    write_cached_blob(cache_dir, &entry.sha256, &fetched)
                        .map_err(KernelError::Transport)?;
                    fetched
                }
            };
            let sandbox_dir = self
                .inner
                .runtime
                .load_or_reload(self.bus(), &self.inner.paths, &loader, entry, &bytes)
                .await?;
            sandboxes.insert((entry.bundle.clone(), name.clone()), sandbox_dir);
            any_changed = true;
        }
        let inventory = wasm_entries
            .into_iter()
            .map(|entry| {
                let key = (entry.bundle.clone(), entry.manifest.name.clone());
                let sandbox_dir = sandboxes.remove(&key).unwrap_or_else(|| {
                    self.inner.runtime.sandbox_for(
                        self.bus(),
                        &self.inner.paths,
                        &entry.bundle,
                        &entry.manifest.name,
                    )
                });
                let mut capabilities = entry.manifest.capabilities.clone();
                if let Some(ui) = entry.manifest.ui.as_ref() {
                    capabilities.extend(ui.capabilities.iter().cloned());
                }
                SyncedClientModule {
                    bundle: entry.bundle.clone(),
                    version: entry.version.clone(),
                    module: entry.manifest.name.clone(),
                    sha256: entry.sha256.clone(),
                    capabilities,
                    sandbox_dir,
                }
            })
            .collect();
        Ok((any_changed, inventory))
    }
}

fn collect_synced_ui_modules(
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

fn collect_synced_tui_modules(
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
            uis.push(SyncedUiModule {
                bundle: manifest.name.clone(),
                version: manifest.version.clone(),
                module: module.name.clone(),
                ui,
                ui_sha256: None,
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
