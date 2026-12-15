//! Peer-side bundle sync loop, partitioned cache download, and manifest reconciliation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;

use super::cache::{
    has_cached_assets, peer_blob_cas, resolve_cached_assets_dir, write_cached_assets,
};
use super::{AbortGuard, ConnectionState, KernelRuntime, KernelRuntimeInner};
use crate::bundle::{ModuleLoader, PeerBundleModuleEntry};
use crate::wasm::{KernelError, wasm_executor};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedModule {
    pub bundle: String,
    pub version: String,
    pub module: String,
    pub wasm_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets_dir: Option<PathBuf>,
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
    pub modules: Vec<SyncedModule>,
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
    },
    Error {
        message: String,
    },
}

pub(crate) fn spawn_sync_loop(weak: Weak<KernelRuntimeInner>) -> AbortGuard {
    let abort = wasm_executor()
        .spawn(async move {
            let Some(first) = weak.upgrade() else { return };
            let runtime = KernelRuntime { inner: first };
            let Ok(channel) = runtime.bundle_channel() else {
                return;
            };
            let mut linked = channel.linked_watch();
            let mut link_error = channel.link_error_watch();
            let mut changes = channel.changes();
            if *linked.borrow() {
                let _ = runtime
                    .sync_bundles_with_reason(SyncReason::InitialConnect, Vec::new(), None)
                    .await;
            } else if let Some(message) = link_error.borrow().clone().or_else(|| {
                runtime
                    .orchestrator()
                    .connections()
                    .and_then(|hub| hub.last_error())
                    .map(|err| err.to_string())
            }) {
                runtime.set_error_state(message);
            }
            drop(runtime);
            loop {
                tokio::select! {
                    changed = linked.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let Some(inner) = weak.upgrade() else { break };
                        let runtime = KernelRuntime { inner };
                        if *linked.borrow_and_update() {
                            let reason = if runtime.connection_ready() {
                                SyncReason::Reconnect
                            } else {
                                SyncReason::InitialConnect
                            };
                            let _ = runtime
                                .sync_bundles_with_reason(reason, Vec::new(), None)
                                .await;
                        } else {
                            if let Ok(peer) = runtime.peer_state() {
                                peer.applied_generation.store(0, Ordering::Release);
                            }
                            let err_msg = link_error.borrow().clone();
                            runtime.set_disconnected_or_error(err_msg);
                        }
                    }
                    changed = link_error.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let Some(inner) = weak.upgrade() else { break };
                        let runtime = KernelRuntime { inner };
                        if !*linked.borrow()
                            && let Some(message) = link_error.borrow_and_update().clone()
                        {
                            runtime.set_error_state(message);
                        }
                    }
                    notice = changes.recv() => {
                        match notice {
                            Ok(notice) => {
                                let Some(inner) = weak.upgrade() else { break };
                                let runtime = KernelRuntime { inner };
                                if *linked.borrow()
                                    && (notice.generation == 0
                                        || notice.generation > runtime.applied_generation())
                                {
                                    let _ = runtime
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
                                let runtime = KernelRuntime { inner };
                                if *linked.borrow() {
                                    let _ = runtime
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

fn error_message(err: &KernelError) -> String {
    let msg = err.reason();
    if msg.trim().is_empty() {
        err.to_string()
    } else {
        msg
    }
}

impl KernelRuntime {
    pub(crate) fn set_error_state(&self, message: String) {
        let Ok(peer) = self.peer_state() else {
            return;
        };
        let _ = peer.sync_state.send_replace(BundleSyncState::Error {
            message: message.clone(),
        });
        let _ = peer
            .connection_state
            .send_replace(ConnectionState::Error { message });
    }

    pub(crate) fn set_disconnected_or_error(&self, message: Option<String>) {
        match message {
            Some(msg) => self.set_error_state(msg),
            None => {
                let Ok(peer) = self.peer_state() else {
                    return;
                };
                let _ = peer.sync_state.send_replace(BundleSyncState::Connecting);
                let _ = peer
                    .connection_state
                    .send_replace(ConnectionState::Connecting);
            }
        }
    }

    pub fn sync_state(&self) -> watch::Receiver<BundleSyncState> {
        self.peer_state()
            .expect("sync_state is only available on peer runtime")
            .sync_state
            .subscribe()
    }

    pub fn modules(&self) -> watch::Receiver<Vec<SyncedModule>> {
        self.peer_state()
            .expect("modules is only available on peer runtime")
            .modules
            .clone()
    }

    pub fn current_modules(&self) -> Vec<SyncedModule> {
        self.peer_state()
            .map(|peer| peer.modules.borrow().clone())
            .unwrap_or_default()
    }

    fn emit_hot_sync_warning(&self, message: &str) {
        let Ok(peer) = self.peer_state() else {
            return;
        };
        let _ = peer.sync_state.send_replace(BundleSyncState::Error {
            message: message.to_string(),
        });
        let _ = peer.modules_updated_tx.send(BundleModulesUpdated {
            generation: self.applied_generation(),
            reason: SyncReason::HotReload,
            changed_bundles: Vec::new(),
            modules: self.current_modules(),
            warning: Some(message.to_string()),
        });
    }

    /// Synchronizes all enabled WASM modules and their assets from the daemon
    /// manifest in a completely bundle-agnostic way.
    pub async fn sync_bundles(&self) -> Result<BundleSyncState, KernelError> {
        self.sync_bundles_with_reason(SyncReason::Manual, Vec::new(), None)
            .await
    }

    pub(crate) async fn sync_bundles_with_reason(
        &self,
        reason: SyncReason,
        changed_bundles: Vec<String>,
        expected_generation: Option<u64>,
    ) -> Result<BundleSyncState, KernelError> {
        let peer = self.peer_state()?;
        let _guard = peer.sync_lock.lock().await;
        let was_ready = self.connection_ready();
        if was_ready
            && expected_generation
                .is_some_and(|generation| generation > 0 && generation <= self.applied_generation())
        {
            return Ok(peer.sync_state.borrow().clone());
        }
        let channel = self.bundle_channel()?;
        if !*channel.linked_watch().borrow() {
            self.reconnect();
        }
        let _ = peer
            .sync_state
            .send_replace(BundleSyncState::FetchingManifest);
        if !was_ready {
            let _ = peer.connection_state.send_replace(ConnectionState::Syncing);
        }
        let manifest = match channel.peer_manifest().await {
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
        let module_count = manifest.modules.len();
        if was_ready
            && manifest.generation > 0
            && manifest.generation == self.applied_generation()
            && !matches!(reason, SyncReason::Reconnect)
        {
            let ready = BundleSyncState::Ready { module_count };
            let _ = peer.sync_state.send_replace(ready.clone());
            return Ok(ready);
        }
        let assets_cache_dir = self.inner.paths.client_ui_cache();
        if let Err(err) = self
            .download_missing_blobs(&assets_cache_dir, &manifest.modules)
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
        let prev_modules = self.current_modules();
        let (synced_modules, warnings) = match self
            .reconcile_modules(&assets_cache_dir, &manifest.modules)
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
        invalidate_changed_streams(self, &prev_modules, &synced_modules);
        let effective_changed = if changed_bundles.is_empty() {
            diff_changed_bundles(&prev_modules, &synced_modules)
        } else {
            changed_bundles
        };
        let _ = peer.modules_tx.send(synced_modules.clone());
        if manifest.generation > 0 {
            peer.applied_generation
                .store(manifest.generation, Ordering::Release);
        }
        let ready = BundleSyncState::Ready { module_count };
        let _ = peer.sync_state.send_replace(ready.clone());
        let _ = peer
            .connection_state
            .send_replace(ConnectionState::Connected { module_count });
        let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
        let _ = peer.modules_updated_tx.send(BundleModulesUpdated {
            generation: manifest.generation,
            reason,
            changed_bundles: effective_changed,
            modules: synced_modules,
            warning,
        });
        Ok(ready)
    }

    async fn download_missing_blobs(
        &self,
        assets_cache_root: &Path,
        modules: &[PeerBundleModuleEntry],
    ) -> Result<(), KernelError> {
        #[derive(Clone, Copy)]
        enum BlobKind {
            Wasm,
            AssetsArchive,
        }
        let peer = self.peer_state()?;
        let peer_cas = peer_blob_cas(&self.inner.paths);
        let mut seen = HashSet::new();
        let mut missing = Vec::new();
        for entry in modules {
            if !entry.wasm_sha256.is_empty()
                && seen.insert(entry.wasm_sha256.clone())
                && !peer_cas.has_verified(&entry.wasm_sha256, Some(entry.wasm_size))
            {
                missing.push((
                    BlobKind::Wasm,
                    entry.wasm_sha256.clone(),
                    entry.manifest.name.clone(),
                    entry.wasm_size,
                ));
            }
            if let Some(assets_sha) = entry.assets_sha256.as_deref()
                && seen.insert(assets_sha.to_string())
                && !has_cached_assets(assets_cache_root, assets_sha)
            {
                missing.push((
                    BlobKind::AssetsArchive,
                    assets_sha.to_string(),
                    format!("{} (assets)", entry.manifest.name),
                    entry.assets_size.unwrap_or(0),
                ));
            }
        }
        let total = missing.len();
        if total == 0 {
            return Ok(());
        }
        let credential = self.peer_credential()?;
        let bytes_total: u64 = missing.iter().map(|(_, _, _, size)| *size).sum();
        let mut bytes_done = 0u64;
        for (idx, (kind, sha256, label, size)) in missing.into_iter().enumerate() {
            let _ = peer.sync_state.send_replace(BundleSyncState::Downloading {
                completed: idx,
                total,
                current: label.clone(),
                bytes_done,
                bytes_total,
            });
            let bytes =
                crate::http_client::fetch_bundle_blob(&self.inner.url, &credential, &sha256)
                    .await?;
            match kind {
                BlobKind::Wasm => {
                    peer_cas
                        .write_verified(&sha256, &bytes)
                        .map_err(KernelError::Transport)?;
                }
                BlobKind::AssetsArchive => {
                    write_cached_assets(assets_cache_root, &sha256, &bytes)
                        .map_err(KernelError::Transport)?;
                }
            }
            bytes_done = bytes_done.saturating_add(size.max(bytes.len() as u64));
            let _ = peer.sync_state.send_replace(BundleSyncState::Downloading {
                completed: idx + 1,
                total,
                current: label,
                bytes_done,
                bytes_total,
            });
        }
        Ok(())
    }

    fn preserved_module(&self, bundle: &str, module: &str) -> Option<SyncedModule> {
        self.peer_state()
            .ok()?
            .mounted_entry(bundle, module)
            .map(|m| SyncedModule {
                bundle: m.bundle,
                version: m.version,
                module: m.module,
                wasm_sha256: m.wasm_sha256,
                assets_sha256: m.assets_sha256,
                assets_dir: m.assets_dir,
                capabilities: m.capabilities,
                sandbox_dir: m.sandbox_dir,
            })
    }

    async fn reconcile_one_module(
        &self,
        assets_cache_root: &Path,
        loader: &ModuleLoader,
        entry: &PeerBundleModuleEntry,
    ) -> Result<(PathBuf, Option<PathBuf>), String> {
        let peer = self.peer_state().map_err(|err| error_message(&err))?;
        let peer_cas = peer_blob_cas(&self.inner.paths);
        let name = &entry.manifest.name;
        let bytes = match peer_cas.read_verified(&entry.wasm_sha256)? {
            Some(bytes) => bytes,
            None => {
                let credential = self.peer_credential().map_err(|err| error_message(&err))?;
                let fetched = crate::http_client::fetch_bundle_blob(
                    &self.inner.url,
                    &credential,
                    &entry.wasm_sha256,
                )
                .await
                .map_err(|err| error_message(&err))?;
                peer_cas.write_verified(&entry.wasm_sha256, &fetched)?;
                fetched
            }
        };
        let assets_dir = resolve_cached_assets_dir(assets_cache_root, entry);
        if let Ok(dispatch) = self.module_dispatch_channel() {
            dispatch.invalidate_target(&entry.bundle, name);
        }
        peer.load_or_reload(
            self.bus(),
            &self.inner.paths,
            loader,
            entry,
            assets_dir,
            &bytes,
        )
        .await
        .map_err(|err| error_message(&err))
    }

    async fn reconcile_modules(
        &self,
        assets_cache_root: &Path,
        modules: &[PeerBundleModuleEntry],
    ) -> Result<(Vec<SyncedModule>, Vec<String>), KernelError> {
        let peer = self.peer_state()?;
        let Some(loader) = self.bus().loader() else {
            return Err(KernelError::Transport(
                "peer orchestrator has no module loader".into(),
            ));
        };
        let desired_keys: HashSet<(&str, &str)> = modules
            .iter()
            .map(|entry| (entry.bundle.as_str(), entry.manifest.name.as_str()))
            .collect();
        let stale: Vec<(String, String)> = peer
            .mounted_entries()
            .into_iter()
            .filter(|entry| !desired_keys.contains(&(entry.bundle.as_str(), entry.module.as_str())))
            .map(|entry| (entry.bundle, entry.module))
            .collect();
        let dispatch = self.module_dispatch_channel()?;
        for (bundle, module) in stale {
            dispatch.invalidate_target(&bundle, &module);
            peer.unload(self.bus(), &bundle, &module).await?;
        }
        let pending: Vec<&PeerBundleModuleEntry> = modules
            .iter()
            .filter(|entry| !peer.matches_entry(entry))
            .collect();
        let total = pending.len();
        let mut mounted_paths: HashMap<(String, String), (PathBuf, Option<PathBuf>)> =
            HashMap::new();
        let mut failed_modules: HashMap<(String, String), Option<SyncedModule>> = HashMap::new();
        let mut warnings = Vec::new();
        for (idx, entry) in pending.into_iter().enumerate() {
            let name = &entry.manifest.name;
            let _ = peer.sync_state.send_replace(BundleSyncState::Mounting {
                completed: idx,
                total,
                current: name.clone(),
            });
            match self
                .reconcile_one_module(assets_cache_root, &loader, entry)
                .await
            {
                Ok(paths) => {
                    mounted_paths.insert((entry.bundle.clone(), name.clone()), paths);
                }
                Err(err) => {
                    warnings.push(format!("{}::{name}: {err}", entry.bundle));
                    failed_modules.insert(
                        (entry.bundle.clone(), name.clone()),
                        self.preserved_module(&entry.bundle, name),
                    );
                }
            }
        }
        let mut inventory = Vec::with_capacity(modules.len());
        for entry in modules {
            let key = (entry.bundle.clone(), entry.manifest.name.clone());
            if let Some(preserved) = failed_modules.remove(&key) {
                if let Some(existing) = preserved {
                    inventory.push(existing);
                }
                continue;
            }
            let (sandbox_dir, assets_dir) = mounted_paths.remove(&key).unwrap_or_else(|| {
                let sandbox = self.module_sandbox_for(&entry.bundle, &entry.manifest.name);
                let assets = resolve_cached_assets_dir(assets_cache_root, entry);
                (sandbox, assets)
            });
            inventory.push(SyncedModule {
                bundle: entry.bundle.clone(),
                version: entry.version.clone(),
                module: entry.manifest.name.clone(),
                wasm_sha256: entry.wasm_sha256.clone(),
                assets_sha256: entry.assets_sha256.clone(),
                assets_dir,
                capabilities: entry.manifest.capabilities.clone(),
                sandbox_dir,
            });
        }
        Ok((inventory, warnings))
    }
}

fn invalidate_changed_streams(
    runtime: &KernelRuntime,
    prev: &[SyncedModule],
    next: &[SyncedModule],
) {
    let Ok(dispatch) = runtime.module_dispatch_channel() else {
        return;
    };
    for p in prev {
        let unchanged = next.iter().any(|n| {
            n.bundle == p.bundle
                && n.module == p.module
                && n.wasm_sha256 == p.wasm_sha256
                && n.assets_sha256 == p.assets_sha256
        });
        if !unchanged {
            dispatch.invalidate_target(&p.bundle, &p.module);
        }
    }
}

fn diff_changed_bundles(prev: &[SyncedModule], next: &[SyncedModule]) -> Vec<String> {
    let mut changed = BTreeMap::<String, ()>::new();
    let mut all_bundles = HashSet::new();
    for b in prev.iter().chain(next.iter()).map(|m| &m.bundle) {
        all_bundles.insert(b.clone());
    }
    for bundle in all_bundles {
        let p: Vec<_> = prev.iter().filter(|m| m.bundle == bundle).collect();
        let n: Vec<_> = next.iter().filter(|m| m.bundle == bundle).collect();
        if p != n {
            changed.insert(bundle, ());
        }
    }
    changed.into_keys().collect()
}
