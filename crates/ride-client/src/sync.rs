//! Client-side bundle sync loop and manifest reconciliation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::sync::atomic::Ordering;

use ride_kernel::KernelError;
use ride_kernel::bundle::{ClientBundleManifest, ClientBundleModuleEntry};
use ride_kernel::wasm::{ModuleTarget, ModuleTuiManifest, ModuleUiManifest, wasm_executor};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;

use super::runtime::entry_capabilities;
pub(crate) use super::sync_cache::{
    collect_synced_tui_modules, collect_synced_ui_modules, has_cached_ui,
    modules_from_override_dir, read_cached_blob, write_cached_blob, write_cached_ui,
};
use super::{AbortGuard, Client, ClientInner, ConnectionState};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncReason {
    InitialConnect,
    Reconnect,
    HotReload,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleModulesUpdated {
    pub generation: u64,
    pub reason: SyncReason,
    pub changed_bundles: Vec<String>,
    pub ui_modules: Vec<SyncedUiModule>,
    pub tui_modules: Vec<SyncedTuiModule>,
    pub client_modules: Vec<SyncedClientModule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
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

pub(crate) fn spawn_sync_loop(weak: Weak<ClientInner>) -> AbortGuard {
    let abort = wasm_executor()
        .spawn(async move {
            let Some(first) = weak.upgrade() else { return };
            let client = Client { inner: first };
            let mut linked = client.bundle_channel().linked_watch();
            let mut link_error = client.bundle_channel().link_error_watch();
            let mut changes = client.bundle_channel().changes();
            if *linked.borrow() {
                let _ = client
                    .sync_bundles_with_reason(SyncReason::InitialConnect, Vec::new(), None)
                    .await;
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
                            let reason = if client.connection_ready() {
                                SyncReason::Reconnect
                            } else {
                                SyncReason::InitialConnect
                            };
                            let _ = client
                                .sync_bundles_with_reason(reason, Vec::new(), None)
                                .await;
                        } else {
                            client.inner.applied_generation.store(0, Ordering::Release);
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
                    notice = changes.recv() => {
                        match notice {
                            Ok(notice) => {
                                let Some(inner) = weak.upgrade() else { break };
                                let client = Client { inner };
                                if *linked.borrow()
                                    && (notice.generation == 0
                                        || notice.generation > client.applied_generation())
                                {
                                    let _ = client
                                        .sync_bundles_with_reason(
                                            SyncReason::HotReload,
                                            notice.changed_bundles,
                                            (notice.generation > 0).then_some(notice.generation),
                                        )
                                        .await;
                                }
                            }
                            Err(RecvError::Lagged(_)) => {
                                let Some(inner) = weak.upgrade() else { break };
                                let client = Client { inner };
                                if *linked.borrow() {
                                    let _ = client
                                        .sync_bundles_with_reason(
                                            SyncReason::HotReload,
                                            Vec::new(),
                                            None,
                                        )
                                        .await;
                                }
                            }
                            Err(RecvError::Closed) => break,
                        }
                    }
                }
            }
        })
        .abort_handle();
    AbortGuard(abort)
}

struct FetchedManifest {
    manifest: ClientBundleManifest,
    pinned_clients: Vec<SyncedClientModule>,
    pinned_uis: Vec<SyncedUiModule>,
    pinned_tuis: Vec<SyncedTuiModule>,
    module_count: usize,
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

    fn emit_hot_sync_warning(&self, message: &str) {
        let _ = self.inner.sync_state.send_replace(BundleSyncState::Error {
            message: message.to_string(),
        });
        let _ = self.inner.modules_updated_tx.send(BundleModulesUpdated {
            generation: self.applied_generation(),
            reason: SyncReason::HotReload,
            changed_bundles: Vec::new(),
            ui_modules: self.current_ui_modules(),
            tui_modules: self.current_tui_modules(),
            client_modules: self.current_client_modules(),
            warning: Some(message.to_string()),
        });
    }

    /// Synchronizes all enabled client WASM modules and UI asset bundles from the
    /// daemon manifest in a completely bundle-agnostic way.
    pub async fn sync_bundles(&self) -> Result<BundleSyncState, KernelError> {
        self.sync_bundles_with_reason(SyncReason::Manual, Vec::new(), None)
            .await
    }

    /// The bundles a `RIDE_BUNDLE_DIR` override pins to the local disk: the
    /// daemon still syncs everything else, but its copies of these bundle
    /// names never overwrite the developer's working tree.
    fn pinned_override_modules(
        &self,
    ) -> (
        Vec<SyncedClientModule>,
        Vec<SyncedUiModule>,
        Vec<SyncedTuiModule>,
    ) {
        match self.inner.override_dir.as_deref() {
            Some(dir) => modules_from_override_dir(dir, &self.inner.paths, &self.inner.bus),
            None => (Vec::new(), Vec::new(), Vec::new()),
        }
    }

    /// Whether the inventories already hold exactly the pinned override
    /// entries the disk currently yields. The same-generation early return
    /// is only sound while this stays true: a developer editing override
    /// files must be picked up by the next manual sync even though the
    /// daemon generation did not move.
    fn pinned_still_current(
        &self,
        pinned_clients: &[SyncedClientModule],
        pinned_uis: &[SyncedUiModule],
        pinned_tuis: &[SyncedTuiModule],
    ) -> bool {
        same_pinned_modules(&self.current_client_modules(), pinned_clients, |m| {
            m.bundle.as_str()
        }) && same_pinned_modules(&self.current_ui_modules(), pinned_uis, |m| {
            m.bundle.as_str()
        }) && same_pinned_modules(&self.current_tui_modules(), pinned_tuis, |m| {
            m.bundle.as_str()
        })
    }

    /// Fetch the daemon manifest with override-pinned bundles filtered out,
    /// plus the pinned local entries and the merged module total.
    async fn fetch_filtered_manifest(
        &self,
        was_ready: bool,
    ) -> Result<FetchedManifest, KernelError> {
        let mut manifest = match self.bundle_channel().client_manifest().await {
            Ok(manifest) => manifest,
            Err(err) => {
                let msg = error_message(&err);
                if was_ready {
                    self.emit_hot_sync_warning(&msg);
                } else {
                    self.set_error_state(msg);
                }
                return Err(err);
            }
        };
        let (pinned_clients, pinned_uis, pinned_tuis) = self.pinned_override_modules();
        if !pinned_clients.is_empty() || !pinned_uis.is_empty() || !pinned_tuis.is_empty() {
            let overridden: HashSet<&str> = pinned_clients
                .iter()
                .map(|m| m.bundle.as_str())
                .chain(pinned_uis.iter().map(|m| m.bundle.as_str()))
                .chain(pinned_tuis.iter().map(|m| m.bundle.as_str()))
                .collect();
            manifest
                .modules
                .retain(|entry| !overridden.contains(entry.bundle.as_str()));
        }
        let module_count = effective_module_count(
            &manifest.modules,
            &pinned_clients,
            &pinned_uis,
            &pinned_tuis,
        );
        Ok(FetchedManifest {
            manifest,
            pinned_clients,
            pinned_uis,
            pinned_tuis,
            module_count,
        })
    }

    pub(crate) async fn sync_bundles_with_reason(
        &self,
        reason: SyncReason,
        changed_bundles: Vec<String>,
        expected_generation: Option<u64>,
    ) -> Result<BundleSyncState, KernelError> {
        let _guard = self.inner.sync_lock.lock().await;
        let was_ready = self.connection_ready();
        if was_ready
            && expected_generation
                .is_some_and(|generation| generation > 0 && generation <= self.applied_generation())
        {
            return Ok(self.inner.sync_state.borrow().clone());
        }
        if !*self.bundle_channel().linked_watch().borrow() {
            self.reconnect();
        }
        let _ = self
            .inner
            .sync_state
            .send_replace(BundleSyncState::FetchingManifest);
        if !was_ready {
            let _ = self
                .inner
                .connection_state
                .send_replace(ConnectionState::Syncing);
        }
        let FetchedManifest {
            manifest,
            pinned_clients,
            pinned_uis,
            pinned_tuis,
            module_count,
        } = self.fetch_filtered_manifest(was_ready).await?;
        let has_pinned =
            !pinned_clients.is_empty() || !pinned_uis.is_empty() || !pinned_tuis.is_empty();
        if was_ready
            && manifest.generation > 0
            && manifest.generation == self.applied_generation()
            && !matches!(reason, SyncReason::Reconnect)
            && (!has_pinned
                || self.pinned_still_current(&pinned_clients, &pinned_uis, &pinned_tuis))
        {
            let ready = BundleSyncState::Ready {
                module_count,
                client_module_count: self.current_client_modules().len(),
                ui_module_count: self.current_ui_modules().len(),
            };
            let _ = self.inner.sync_state.send_replace(ready.clone());
            return Ok(ready);
        }
        let cache_dir = self.inner.paths.client_blob_cache();
        let ui_cache_dir = self.inner.paths.client_ui_cache();
        if let Err(err) = self
            .download_missing_blobs(&cache_dir, &ui_cache_dir, &manifest.modules)
            .await
        {
            let msg = error_message(&err);
            if was_ready {
                self.emit_hot_sync_warning(&msg);
            } else {
                self.set_error_state(msg);
            }
            return Err(err);
        }
        let prev_clients = self.current_client_modules();
        let prev_uis = self.current_ui_modules();
        let prev_tuis = self.current_tui_modules();
        let (mut synced_clients, warnings) = match self
            .reconcile_client_modules(&cache_dir, &manifest.modules)
            .await
        {
            Ok(outcome) => outcome,
            Err(err) => {
                let msg = error_message(&err);
                if was_ready {
                    self.emit_hot_sync_warning(&msg);
                } else {
                    self.set_error_state(msg);
                }
                return Err(err);
            }
        };
        synced_clients.extend(pinned_clients);
        let mut synced_ui = collect_synced_ui_modules(&ui_cache_dir, &manifest.modules);
        synced_ui.extend(pinned_uis);
        let mut synced_tui = collect_synced_tui_modules(&cache_dir, &manifest.modules);
        synced_tui.extend(pinned_tuis);
        invalidate_changed_streams(self, &prev_uis, &synced_ui, &prev_tuis, &synced_tui);
        let effective_changed = if changed_bundles.is_empty() {
            diff_changed_bundles(
                &prev_clients,
                &synced_clients,
                &prev_uis,
                &synced_ui,
                &prev_tuis,
                &synced_tui,
            )
        } else {
            changed_bundles
        };
        let client_module_count = synced_clients.len();
        let ui_module_count = synced_ui.len();
        let _ = self.inner.client_modules_tx.send(synced_clients.clone());
        let _ = self.inner.ui_modules_tx.send(synced_ui.clone());
        let _ = self.inner.tui_modules_tx.send(synced_tui.clone());
        if manifest.generation > 0 {
            self.inner
                .applied_generation
                .store(manifest.generation, Ordering::Release);
        }
        let ready = BundleSyncState::Ready {
            module_count,
            client_module_count,
            ui_module_count,
        };
        let _ = self.inner.sync_state.send_replace(ready.clone());
        let _ = self
            .inner
            .connection_state
            .send_replace(ConnectionState::Connected {
                module_count,
                client_module_count,
                ui_module_count,
            });
        let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
        let _ = self.inner.modules_updated_tx.send(BundleModulesUpdated {
            generation: manifest.generation,
            reason,
            changed_bundles: effective_changed,
            ui_modules: synced_ui,
            tui_modules: synced_tui,
            client_modules: synced_clients,
            warning,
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
            UiArchive,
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
                    BlobKind::UiArchive,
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
                BlobKind::UiArchive => {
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

    fn preserved_client_module(&self, bundle: &str, module: &str) -> Option<SyncedClientModule> {
        self.inner
            .runtime
            .mounted_entry(bundle, module)
            .map(|m| SyncedClientModule {
                bundle: m.bundle,
                version: m.version,
                module: m.module,
                sha256: m.sha256,
                capabilities: m.capabilities,
                sandbox_dir: m.sandbox_dir,
            })
    }

    async fn reconcile_one_client_module(
        &self,
        cache_dir: &Path,
        loader: &ride_kernel::bundle::ModuleLoader,
        entry: &ClientBundleModuleEntry,
    ) -> Result<PathBuf, String> {
        let name = &entry.manifest.name;
        let bytes = match read_cached_blob(cache_dir, &entry.sha256) {
            Some(bytes) => bytes,
            None => {
                let fetched = ride_kernel::http_client::fetch_bundle_blob(
                    &self.inner.url,
                    &self.inner.credential,
                    &entry.sha256,
                )
                .await
                .map_err(|err| error_message(&err))?;
                write_cached_blob(cache_dir, &entry.sha256, &fetched)?;
                fetched
            }
        };
        self.module_dispatch_channel()
            .invalidate_target(&entry.bundle, name);
        self.inner
            .runtime
            .load_or_reload(self.bus(), &self.inner.paths, loader, entry, &bytes)
            .await
            .map_err(|err| error_message(&err))
    }

    async fn reconcile_client_modules(
        &self,
        cache_dir: &Path,
        modules: &[ClientBundleModuleEntry],
    ) -> Result<(Vec<SyncedClientModule>, Vec<String>), KernelError> {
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
        let dispatch = self.module_dispatch_channel();
        for (bundle, module) in stale {
            dispatch.invalidate_target(&bundle, &module);
            self.inner
                .runtime
                .unload(self.bus(), &bundle, &module)
                .await?;
        }
        let pending: Vec<&ClientBundleModuleEntry> = wasm_entries
            .iter()
            .copied()
            .filter(|entry| !self.inner.runtime.matches_entry(entry))
            .collect();
        let total = pending.len();
        let mut sandboxes: HashMap<(String, String), PathBuf> = HashMap::new();
        let mut failed_modules: HashMap<(String, String), Option<SyncedClientModule>> =
            HashMap::new();
        let mut warnings = Vec::new();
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
            match self
                .reconcile_one_client_module(cache_dir, &loader, entry)
                .await
            {
                Ok(sandbox_dir) => {
                    sandboxes.insert((entry.bundle.clone(), name.clone()), sandbox_dir);
                }
                Err(err) => {
                    warnings.push(format!("{}::{name}: {err}", entry.bundle));
                    failed_modules.insert(
                        (entry.bundle.clone(), name.clone()),
                        self.preserved_client_module(&entry.bundle, name),
                    );
                }
            }
        }
        let mut inventory = Vec::with_capacity(wasm_entries.len());
        for entry in wasm_entries {
            let key = (entry.bundle.clone(), entry.manifest.name.clone());
            if let Some(preserved) = failed_modules.remove(&key) {
                if let Some(existing) = preserved {
                    inventory.push(existing);
                }
                continue;
            }
            let sandbox_dir = sandboxes.remove(&key).unwrap_or_else(|| {
                self.inner.runtime.sandbox_for(
                    self.bus(),
                    &self.inner.paths,
                    &entry.bundle,
                    &entry.manifest.name,
                )
            });
            inventory.push(SyncedClientModule {
                bundle: entry.bundle.clone(),
                version: entry.version.clone(),
                module: entry.manifest.name.clone(),
                sha256: entry.sha256.clone(),
                capabilities: entry_capabilities(entry),
                sandbox_dir,
            });
        }
        Ok((inventory, warnings))
    }
}

/// The module total a sync reports: distinct `(bundle, module)` pairs over
/// the daemon entries that survived override filtering plus every pinned
/// local entry, so an override-only client never reports zero while it is
/// serving local modules.
fn effective_module_count(
    manifest_modules: &[ClientBundleModuleEntry],
    pinned_clients: &[SyncedClientModule],
    pinned_uis: &[SyncedUiModule],
    pinned_tuis: &[SyncedTuiModule],
) -> usize {
    let mut keys: HashSet<(&str, &str)> = HashSet::new();
    for entry in manifest_modules {
        keys.insert((entry.bundle.as_str(), entry.manifest.name.as_str()));
    }
    for entry in pinned_clients {
        keys.insert((entry.bundle.as_str(), entry.module.as_str()));
    }
    for entry in pinned_uis {
        keys.insert((entry.bundle.as_str(), entry.module.as_str()));
    }
    for entry in pinned_tuis {
        keys.insert((entry.bundle.as_str(), entry.module.as_str()));
    }
    keys.len()
}

fn same_pinned_modules<T: PartialEq>(
    current: &[T],
    pinned: &[T],
    bundle_of: impl Fn(&T) -> &str,
) -> bool {
    let overridden: HashSet<&str> = pinned.iter().map(&bundle_of).collect();
    current
        .iter()
        .filter(|entry| overridden.contains(bundle_of(entry)))
        .all(|entry| pinned.contains(entry))
        && pinned.iter().all(|entry| current.contains(entry))
}

fn invalidate_changed_streams(
    client: &Client,
    prev_uis: &[SyncedUiModule],
    next_uis: &[SyncedUiModule],
    prev_tuis: &[SyncedTuiModule],
    next_tuis: &[SyncedTuiModule],
) {
    let dispatch = client.module_dispatch_channel();
    for prev in prev_uis {
        let unchanged = next_uis.iter().any(|next| {
            next.bundle == prev.bundle
                && next.module == prev.module
                && next.ui_sha256 == prev.ui_sha256
        });
        if !unchanged {
            dispatch.invalidate_target(&prev.bundle, &prev.module);
        }
    }
    for prev in prev_tuis {
        let unchanged = next_tuis.iter().any(|next| {
            next.bundle == prev.bundle
                && next.module == prev.module
                && next.tui_sha256 == prev.tui_sha256
        });
        if !unchanged {
            dispatch.invalidate_target(&prev.bundle, &prev.module);
        }
    }
}

fn diff_changed_bundles(
    prev_clients: &[SyncedClientModule],
    next_clients: &[SyncedClientModule],
    prev_uis: &[SyncedUiModule],
    next_uis: &[SyncedUiModule],
    prev_tuis: &[SyncedTuiModule],
    next_tuis: &[SyncedTuiModule],
) -> Vec<String> {
    let mut changed = BTreeMap::<String, ()>::new();
    let mut all_bundles = HashSet::new();
    for b in prev_clients
        .iter()
        .map(|m| &m.bundle)
        .chain(next_clients.iter().map(|m| &m.bundle))
        .chain(prev_uis.iter().map(|m| &m.bundle))
        .chain(next_uis.iter().map(|m| &m.bundle))
        .chain(prev_tuis.iter().map(|m| &m.bundle))
        .chain(next_tuis.iter().map(|m| &m.bundle))
    {
        all_bundles.insert(b.clone());
    }
    for bundle in all_bundles {
        let pc: Vec<_> = prev_clients.iter().filter(|m| m.bundle == bundle).collect();
        let nc: Vec<_> = next_clients.iter().filter(|m| m.bundle == bundle).collect();
        let pu: Vec<_> = prev_uis.iter().filter(|m| m.bundle == bundle).collect();
        let nu: Vec<_> = next_uis.iter().filter(|m| m.bundle == bundle).collect();
        let pt: Vec<_> = prev_tuis.iter().filter(|m| m.bundle == bundle).collect();
        let nt: Vec<_> = next_tuis.iter().filter(|m| m.bundle == bundle).collect();
        if pc != nc || pu != nu || pt != nt {
            changed.insert(bundle, ());
        }
    }
    changed.into_keys().collect()
}
