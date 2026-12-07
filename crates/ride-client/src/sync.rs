//! Client-side bundle sync loop, manifest reconciliation, and content-addressed `.wasm` / `ui` cache.

use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::sync::atomic::{AtomicU64, Ordering};

use ride_kernel::bundle::{
    ClientBundleModuleEntry, MAX_BUNDLE_ARTIFACT_BYTES, MAX_BUNDLE_ENTRIES, is_valid_sha256_hex,
    safe_relative, sha256_hex,
};
use ride_kernel::wasm::{ModuleTarget, ModuleUiManifest, Placement, wasm_executor};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use zip::ZipArchive;

use super::{AbortGuard, Client, ClientError, ClientInner, WatchSinks, bindings, spawn_watch_loop};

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
        has_engine: bool,
        module_count: usize,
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
                let _ = client
                    .inner
                    .sync_state
                    .send_replace(BundleSyncState::Error { message });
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
                        } else if !client.engine_ready() {
                            let next = link_error
                                .borrow()
                                .clone()
                                .map(|message| BundleSyncState::Error { message })
                                .unwrap_or(BundleSyncState::Connecting);
                            let _ = client.inner.sync_state.send_replace(next);
                        }
                    }
                    changed = link_error.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let Some(inner) = weak.upgrade() else { break };
                        if !*linked.borrow()
                            && let Some(message) = link_error.borrow_and_update().clone()
                        {
                            let _ = inner.sync_state.send_replace(BundleSyncState::Error { message });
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

fn error_message(err: &ClientError) -> String {
    let msg = err.message();
    if msg.trim().is_empty() {
        format!("{err:?}")
    } else {
        msg
    }
}

impl Client {
    pub fn sync_state(&self) -> watch::Receiver<BundleSyncState> {
        self.inner.sync_state.subscribe()
    }

    pub fn ui_modules(&self) -> watch::Receiver<Vec<SyncedUiModule>> {
        self.inner.ui_modules.clone()
    }

    pub fn current_ui_modules(&self) -> Vec<SyncedUiModule> {
        self.inner.ui_modules.borrow().clone()
    }

    pub async fn sync_bundles(&self) -> Result<bool, ClientError> {
        if self.inner.override_mode {
            return Ok(self.engine_ready());
        }
        let _guard = self.inner.sync_lock.lock().await;
        if !*self.bundle_channel().linked_watch().borrow() {
            self.reconnect();
        }
        let _ = self
            .inner
            .sync_state
            .send_replace(BundleSyncState::FetchingManifest);
        let manifest = match self.bundle_channel().client_manifest().await {
            Ok(manifest) => manifest,
            Err(err) => {
                let err = ClientError::from(err);
                let _ = self.inner.sync_state.send_replace(BundleSyncState::Error {
                    message: error_message(&err),
                });
                return Err(err);
            }
        };
        let cache_dir = self.inner.paths.client_blob_cache();
        let ui_cache_dir = self.inner.paths.client_ui_cache();
        if let Err(err) = self
            .download_missing_blobs(&cache_dir, &ui_cache_dir, &manifest.modules)
            .await
        {
            let _ = self.inner.sync_state.send_replace(BundleSyncState::Error {
                message: error_message(&err),
            });
            return Err(err);
        }
        let (any_changed, client_changed) = match self
            .reconcile_client_modules(&cache_dir, &manifest.modules)
            .await
        {
            Ok(flags) => flags,
            Err(err) => {
                let _ = self.inner.sync_state.send_replace(BundleSyncState::Error {
                    message: error_message(&err),
                });
                return Err(err);
            }
        };
        let synced_ui = collect_synced_ui_modules(&ui_cache_dir, &manifest.modules);
        let _ = self.inner.ui_modules_tx.send(synced_ui);
        let has_client_module = manifest
            .modules
            .iter()
            .any(|entry| entry.manifest.name == "ride-std-client");
        if !has_client_module {
            *self
                .inner
                .watch_abort
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            let _ = self.inner.engine_ready.send_replace(false);
            let _ = self.inner.sync_state.send_replace(BundleSyncState::Ready {
                has_engine: false,
                module_count: manifest.modules.len(),
            });
            return Ok(false);
        }
        if any_changed || !self.engine_ready() {
            if let Err(err) = bindings::init(self.bus(), self.inner.url.clone()).await {
                let _ = self.inner.engine_ready.send_replace(false);
                let _ = self.inner.sync_state.send_replace(BundleSyncState::Error {
                    message: error_message(&err),
                });
                return Err(err);
            }
            {
                let mut guard = self
                    .inner
                    .watch_abort
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if client_changed || guard.is_none() {
                    *guard = Some(spawn_watch_loop(
                        self.bus().clone(),
                        WatchSinks {
                            agents_tx: self.inner.agents_tx.clone(),
                            models_tx: self.inner.models_tx.clone(),
                            commands_tx: self.inner.commands_tx.clone(),
                            errors_tx: self.inner.errors_tx.clone(),
                            conversation_tx: self.inner.conversation_tx.clone(),
                            moves_tx: self.inner.moves_tx.clone(),
                        },
                    ));
                }
            }
            self.reconnect();
            let _ = self.inner.engine_ready.send_replace(true);
        }
        let _ = self.inner.sync_state.send_replace(BundleSyncState::Ready {
            has_engine: true,
            module_count: manifest.modules.len(),
        });
        Ok(true)
    }

    async fn download_missing_blobs(
        &self,
        cache_dir: &Path,
        ui_cache_root: &Path,
        modules: &[ClientBundleModuleEntry],
    ) -> Result<(), ClientError> {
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
            .await
            .map_err(ClientError::from)?;
            match kind {
                BlobKind::Wasm => {
                    write_cached_blob(cache_dir, &sha256, &bytes)
                        .map_err(ClientError::Transport)?;
                }
                BlobKind::UiZip => {
                    write_cached_ui(ui_cache_root, &sha256, &bytes)
                        .map_err(ClientError::Transport)?;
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
    ) -> Result<(bool, bool), ClientError> {
        let Some(loader) = self.bus().loader() else {
            return Err(ClientError::Transport(
                "client orchestrator has no module loader".into(),
            ));
        };
        let wasm_entries: Vec<&ClientBundleModuleEntry> = modules
            .iter()
            .filter(|entry| {
                entry.manifest.target == ModuleTarget::Client && !entry.sha256.is_empty()
            })
            .collect();
        let desired_names: HashSet<&str> = wasm_entries
            .iter()
            .map(|entry| entry.manifest.name.as_str())
            .collect();
        let stale: Vec<String> = {
            let mounted = self
                .inner
                .mounted_hashes
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            mounted
                .keys()
                .filter(|name| !desired_names.contains(name.as_str()))
                .cloned()
                .collect()
        };
        let mut any_changed = false;
        let mut client_changed = false;
        for name in stale {
            self.bus()
                .unmount(&name)
                .await
                .map_err(ClientError::Transport)?;
            self.inner
                .mounted_hashes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&name);
            any_changed = true;
            if name == "ride-std-client" {
                client_changed = true;
            }
        }
        let pending: Vec<&ClientBundleModuleEntry> = {
            let mounted = self
                .inner
                .mounted_hashes
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            wasm_entries
                .into_iter()
                .filter(|entry| mounted.get(&entry.manifest.name) != Some(&entry.sha256))
                .collect()
        };
        let total = pending.len();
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
                    .await
                    .map_err(ClientError::from)?;
                    write_cached_blob(cache_dir, &entry.sha256, &fetched)
                        .map_err(ClientError::Transport)?;
                    fetched
                }
            };
            let module = loader
                .prepare_client_module(&entry.bundle, &entry.manifest, &entry.approved, &bytes)
                .map_err(ClientError::Transport)?;
            if self.bus().mounted_order(name).is_some() {
                self.bus()
                    .swap(name, module)
                    .await
                    .map_err(ClientError::Transport)?;
            } else {
                self.bus()
                    .mount(Placement::Fresh, module)
                    .await
                    .map_err(ClientError::Transport)?;
            }
            self.inner
                .mounted_hashes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(name.clone(), entry.sha256.clone());
            any_changed = true;
            if name == "ride-std-client" {
                client_changed = true;
            }
        }
        Ok((any_changed, client_changed))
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

pub(crate) fn ui_modules_from_override_dir(dir: &Path) -> Vec<SyncedUiModule> {
    let Ok(raw) = std::fs::read_to_string(dir.join("bundle.json")) else {
        return Vec::new();
    };
    let Ok(manifest) = ride_kernel::wasm::BundleManifest::parse(&raw) else {
        return Vec::new();
    };
    manifest
        .modules
        .into_iter()
        .filter_map(|module| {
            let ui = module.ui?;
            let assets_dir = dir.join(ui.normalized_assets());
            Some(SyncedUiModule {
                bundle: manifest.name.clone(),
                version: manifest.version.clone(),
                module: module.name,
                ui,
                ui_sha256: None,
                cache_dir: assets_dir.is_dir().then_some(assets_dir),
            })
        })
        .collect()
}
