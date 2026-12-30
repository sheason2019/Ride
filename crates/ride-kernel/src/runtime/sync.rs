//! Peer-side module sync loop, partitioned `.wasm` cache download, and manifest reconciliation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Weak;
use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;

use super::{AbortGuard, ConnectionState, KernelRuntime, KernelRuntimeInner};
use crate::module::cache::peer_blob_cas;
use crate::module::{ModuleLoader, ModuleRpcExt, PeerModuleEntry, storage_key};
use crate::wasm::{KernelError, wasm_executor};

pub use crate::foundation::SyncedModule;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncReason {
    InitialConnect,
    Reconnect,
    HotReload,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModulesUpdated {
    pub generation: u64,
    pub reason: SyncReason,
    pub changed_modules: Vec<String>,
    pub modules: Vec<SyncedModule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum ModuleSyncState {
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
            let Ok(channel) = runtime.module_channel() else {
                return;
            };
            let Some(zpeer) = runtime.peer_zpeer() else {
                return;
            };
            let mut linked = zpeer.linked_watch();
            let mut link_error = zpeer.error_watch();
            let mut changes = channel.changes();
            if *linked.borrow() {
                let ch = channel.clone();
                let perm_ch = runtime.permission_channel().ok();
                wasm_executor().spawn(async move {
                    let _ = ch.list().await;
                    if let Some(p) = perm_ch {
                        let _ = p.list_pending().await;
                    }
                });
                let _ = runtime
                    .sync_modules_with_reason(SyncReason::InitialConnect, Vec::new(), None)
                    .await;
            } else if let Some(err) = link_error.borrow().clone() {
                runtime.set_error_state(err.to_string());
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
                            let ch = channel.clone();
                            let perm_ch = runtime.permission_channel().ok();
                            wasm_executor().spawn(async move {
                                let _ = ch.list().await;
                                if let Some(p) = perm_ch {
                                    let _ = p.list_pending().await;
                                }
                            });
                            let reason = if runtime.connection_ready() {
                                SyncReason::Reconnect
                            } else {
                                SyncReason::InitialConnect
                            };
                            let _ = runtime
                                .sync_modules_with_reason(reason, Vec::new(), None)
                                .await;
                        } else {
                            if let Ok(peer) = runtime.peer_state() {
                                peer.applied_generation.store(0, Ordering::Release);
                            }
                            let err_msg = link_error.borrow().as_ref().map(ToString::to_string);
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
                            && let Some(err) = link_error.borrow_and_update().clone()
                        {
                            runtime.set_error_state(err.to_string());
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
                                        .sync_modules_with_reason(
                                            SyncReason::HotReload,
                                            notice.changed_modules,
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
                                        .sync_modules_with_reason(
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
        let _ = peer.connection_state.send_replace(ConnectionState::Error {
            message: message.clone(),
        });
        let _ = peer
            .sync_state
            .send_replace(ModuleSyncState::Error { message });
    }

    pub(crate) fn set_disconnected_or_error(&self, message: Option<String>) {
        match message {
            Some(msg) => self.set_error_state(msg),
            None => {
                let Ok(peer) = self.peer_state() else {
                    return;
                };
                let _ = peer.sync_state.send_replace(ModuleSyncState::Connecting);
                let _ = peer
                    .connection_state
                    .send_replace(ConnectionState::Connecting);
            }
        }
    }

    pub fn sync_state(&self) -> watch::Receiver<ModuleSyncState> {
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

    pub(crate) fn publish_modules_updated(&self, update: ModulesUpdated) {
        let Ok(peer) = self.peer_state() else {
            return;
        };
        let _ = peer.last_sync_warning.send_replace(update.warning.clone());
        let _ = peer.modules_updated_tx.send(update);
    }

    fn emit_hot_sync_warning(&self, message: &str) {
        let Ok(peer) = self.peer_state() else {
            return;
        };
        let _ = peer.sync_state.send_replace(ModuleSyncState::Error {
            message: message.to_string(),
        });
        self.publish_modules_updated(ModulesUpdated {
            generation: self.applied_generation(),
            reason: SyncReason::HotReload,
            changed_modules: Vec::new(),
            modules: self.current_modules(),
            warning: Some(message.to_string()),
        });
    }

    /// Synchronizes all enabled peer WASM modules from the central manifest.
    pub async fn sync_modules(&self) -> Result<ModuleSyncState, KernelError> {
        self.sync_modules_with_reason(SyncReason::Manual, Vec::new(), None)
            .await
    }

    pub(crate) async fn sync_modules_with_reason(
        &self,
        reason: SyncReason,
        changed_modules: Vec<String>,
        expected_generation: Option<u64>,
    ) -> Result<ModuleSyncState, KernelError> {
        let peer = self.peer_state()?;
        let _guard = peer.sync_lock.lock().await;
        let was_ready = self.connection_ready();
        if was_ready
            && expected_generation
                .is_some_and(|generation| generation > 0 && generation <= self.applied_generation())
        {
            return Ok(peer.sync_state.borrow().clone());
        }
        let channel = self.module_channel()?;
        if !self.peer_zpeer().is_some_and(|p| p.is_linked()) {
            self.reconnect();
        }
        let _ = peer
            .sync_state
            .send_replace(ModuleSyncState::FetchingManifest);
        if !was_ready {
            let _ = peer.connection_state.send_replace(ConnectionState::Syncing);
        }
        let manifest = match self.fetch_peer_manifest_with_retry(&channel).await {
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
        let active_module_count = manifest.modules.len();
        if was_ready
            && manifest.generation > 0
            && manifest.generation == self.applied_generation()
            && !matches!(reason, SyncReason::Reconnect | SyncReason::Manual)
        {
            let ready = ModuleSyncState::Ready {
                module_count: active_module_count,
            };
            let _ = peer.sync_state.send_replace(ready.clone());
            return Ok(ready);
        }
        if let Err(err) = self.download_missing_blobs(&manifest.modules).await {
            let msg = error_message(&err);
            if was_ready {
                self.emit_hot_sync_warning(&msg);
            } else {
                self.set_error_state(msg);
            }
            return Err(err);
        }
        let prev_modules = self.current_modules();
        let (synced_modules, warnings) = match self.reconcile_modules(&manifest.modules).await {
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
        let effective_changed = if changed_modules.is_empty() {
            diff_changed_modules(&prev_modules, &synced_modules)
        } else {
            changed_modules
        };
        let module_count = synced_modules.len();
        let _ = peer.modules_tx.send(synced_modules.clone());
        if manifest.generation > 0 {
            peer.applied_generation
                .store(manifest.generation, Ordering::Release);
        }
        let ready = ModuleSyncState::Ready { module_count };
        let _ = peer.sync_state.send_replace(ready.clone());
        let _ = peer
            .connection_state
            .send_replace(ConnectionState::Connected { module_count });
        let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
        self.publish_modules_updated(ModulesUpdated {
            generation: manifest.generation,
            reason,
            changed_modules: effective_changed,
            modules: synced_modules.clone(),
            warning,
        });
        if let Some(loader) = crate::module::bus_loader(self.bus()) {
            let keep: HashSet<String> = manifest
                .modules
                .iter()
                .map(|m| m.wasm_sha256.as_str())
                .chain(synced_modules.iter().map(|m| m.wasm_sha256.as_str()))
                .filter(|sha| !sha.is_empty())
                .map(str::to_string)
                .collect();
            if let Err(err) = wasm_executor()
                .spawn_blocking(move || loader.prune_cwasm_cache_with_extra(&keep))
                .await
            {
                eprintln!("warning: peer cwasm cache prune task failed: {err}");
            }
        }
        Ok(ready)
    }

    async fn fetch_peer_manifest_with_retry(
        &self,
        channel: &crate::module::channel::ModuleChannel,
    ) -> Result<crate::module::PeerModuleManifest, KernelError> {
        let zpeer = self.peer_zpeer();
        retry_manifest_on_fast_timeout(
            std::time::Duration::from_secs(5),
            || channel.peer_manifest(),
            |delay| {
                let zpeer = zpeer.clone();
                async move {
                    if let Some(zp) = zpeer
                        && !zp.is_linked()
                    {
                        let _ = zp.wait_linked(std::time::Duration::from_secs(2)).await;
                    } else {
                        tokio::time::sleep(delay).await;
                    }
                }
            },
        )
        .await
    }

    async fn download_missing_blobs(&self, modules: &[PeerModuleEntry]) -> Result<(), KernelError> {
        use futures::StreamExt;
        use std::sync::atomic::{AtomicU64, AtomicUsize};

        enum BlobKind {
            Wasm,
            Assets,
        }

        let peer = self.peer_state()?;
        let peer_cas = peer_blob_cas(&self.inner.paths);
        let assets_cache = self.inner.paths.peer_assets_cache();
        let mut seen_wasm = HashSet::new();
        let mut seen_assets = HashSet::new();
        let mut missing = Vec::new();
        for entry in modules {
            if !entry.wasm_sha256.is_empty()
                && seen_wasm.insert(entry.wasm_sha256.clone())
                && !peer_cas.has_blob(&entry.wasm_sha256, Some(entry.wasm_size))
            {
                missing.push((
                    BlobKind::Wasm,
                    entry.wasm_sha256.clone(),
                    entry.id.clone(),
                    entry.wasm_size,
                ));
            }
            if let Some(sha) = entry.assets_sha256.as_deref().filter(|s| !s.is_empty())
                && seen_assets.insert(sha.to_string())
                && !crate::module::cache::has_cached_assets(&assets_cache, sha)
            {
                missing.push((
                    BlobKind::Assets,
                    sha.to_string(),
                    entry.id.clone(),
                    entry.assets_size,
                ));
            }
        }
        let total = missing.len();
        if total == 0 {
            return Ok(());
        }
        let zpeer = self
            .peer_zpeer()
            .ok_or_else(|| KernelError::Unavailable("peer central link not connected".into()))?;
        let bytes_total: u64 = missing.iter().map(|(_, _, _, size)| *size).sum();
        let completed = AtomicUsize::new(0);
        let bytes_done = AtomicU64::new(0);
        if let Some((_, _, first_label, _)) = missing.first() {
            let _ = peer.sync_state.send_replace(ModuleSyncState::Downloading {
                completed: 0,
                total,
                current: first_label.clone(),
                bytes_done: 0,
                bytes_total,
            });
        }
        let paths = self.inner.paths.clone();
        let mut stream = futures::stream::iter(missing)
            .map(|(kind, sha256, label, size)| {
                let zpeer = std::sync::Arc::clone(&zpeer);
                let paths = paths.clone();
                let completed_ref = &completed;
                let bytes_done_ref = &bytes_done;
                async move {
                    let bytes = zpeer.fetch_blob(&sha256).await?;
                    let byte_len = bytes.len() as u64;
                    tokio::task::spawn_blocking(move || match kind {
                        BlobKind::Wasm => peer_blob_cas(&paths)
                            .write_verified(&sha256, &bytes)
                            .map(drop),
                        BlobKind::Assets => crate::module::cache::write_cached_assets(
                            &paths.peer_assets_cache(),
                            &sha256,
                            &bytes,
                        )
                        .map(drop),
                    })
                    .await
                    .map_err(|err| KernelError::Transport(format!("blob cache worker: {err}")))?
                    .map_err(KernelError::Transport)?;
                    let done_count = completed_ref.fetch_add(1, Ordering::AcqRel) + 1;
                    let done_bytes = bytes_done_ref
                        .fetch_add(size.max(byte_len), Ordering::AcqRel)
                        .saturating_add(size.max(byte_len));
                    let _ = peer.sync_state.send_replace(ModuleSyncState::Downloading {
                        completed: done_count,
                        total,
                        current: label,
                        bytes_done: done_bytes,
                        bytes_total,
                    });
                    Ok::<(), KernelError>(())
                }
            })
            .buffer_unordered(4);
        while let Some(res) = stream.next().await {
            res?;
        }
        Ok(())
    }

    fn preserved_module(&self, id: &str) -> Option<SyncedModule> {
        self.peer_state()
            .ok()?
            .mounted_entry(id)
            .map(|m| SyncedModule {
                id: m.id.clone(),
                storage_key: m.storage_key.clone(),
                version: m.version.clone(),
                wasm_sha256: m.wasm_sha256.clone(),
                assets_sha256: m.assets_sha256.clone(),
                peer_origin_url: m.peer_origin_url,
                central_origin_url: m.central_origin_url,
                sandbox_dir: m.sandbox_dir,
            })
    }

    pub(super) async fn prepare_one_module(
        &self,
        loader: &std::sync::Arc<ModuleLoader>,
        entry: &PeerModuleEntry,
    ) -> Result<super::peer::PreparedPeerModule, String> {
        let peer = self.peer_state().map_err(|err| error_message(&err))?;
        match peer
            .prepare_entry(&self.inner.paths, loader, entry, None)
            .await
        {
            Ok(prepared) => Ok(prepared),
            Err(err)
                if error_message(&err).contains("cached wasm blob")
                    || error_message(&err).contains("cached assets blob") =>
            {
                let zpeer = self
                    .peer_zpeer()
                    .ok_or_else(|| "peer central link not connected".to_string())?;
                let mut prefetched = None;
                if !entry.wasm_sha256.is_empty()
                    && !peer_blob_cas(&self.inner.paths)
                        .has_blob(&entry.wasm_sha256, Some(entry.wasm_size))
                {
                    let fetched = zpeer
                        .fetch_blob(&entry.wasm_sha256)
                        .await
                        .map_err(|e| error_message(&e))?;
                    peer_blob_cas(&self.inner.paths)
                        .write_verified(&entry.wasm_sha256, &fetched)?;
                    prefetched = Some(fetched);
                }
                if let Some(sha) = entry.assets_sha256.as_deref().filter(|s| !s.is_empty())
                    && !crate::module::cache::has_cached_assets(
                        &self.inner.paths.peer_assets_cache(),
                        sha,
                    )
                {
                    let fetched = zpeer.fetch_blob(sha).await.map_err(|e| error_message(&e))?;
                    crate::module::cache::write_cached_assets(
                        &self.inner.paths.peer_assets_cache(),
                        sha,
                        &fetched,
                    )?;
                }
                peer.prepare_entry(&self.inner.paths, loader, entry, prefetched)
                    .await
                    .map_err(|e| error_message(&e))
            }
            Err(err) => Err(error_message(&err)),
        }
    }

    pub(super) async fn reconcile_modules(
        &self,
        modules: &[PeerModuleEntry],
    ) -> Result<(Vec<SyncedModule>, Vec<String>), KernelError> {
        let peer = self.peer_state()?;
        let Some(loader) = crate::module::bus_loader(self.bus()) else {
            return Err(KernelError::Transport(
                "peer orchestrator has no module loader".into(),
            ));
        };
        let desired_keys: HashSet<&str> = modules.iter().map(|entry| entry.id.as_str()).collect();
        let stale: Vec<String> = peer
            .mounted_entries()
            .into_iter()
            .filter(|entry| !desired_keys.contains(entry.id.as_str()))
            .map(|entry| entry.id.clone())
            .collect();
        if !stale.is_empty() {
            // Unmount stale modules in reverse dependency order so dependents stop before dependencies.
            let mut dep_rank: HashMap<&str, usize> = HashMap::new();
            for (idx, entry) in modules.iter().enumerate() {
                dep_rank.insert(entry.id.as_str(), idx);
            }
            let mut ordered_stale = stale;
            ordered_stale.sort_by(|a, b| {
                let ra = dep_rank.get(a.as_str()).copied().unwrap_or(usize::MAX);
                let rb = dep_rank.get(b.as_str()).copied().unwrap_or(usize::MAX);
                rb.cmp(&ra).then_with(|| b.cmp(a))
            });
            for id in ordered_stale {
                peer.unload(self.bus(), &id).await?;
            }
        }
        let pending: Vec<(&PeerModuleEntry, Option<String>)> = modules
            .iter()
            .filter_map(|entry| {
                let central_origin = peer.module_origin_url(&entry.storage_key);
                (!peer.matches_entry(
                    self.bus(),
                    &self.inner.paths,
                    entry,
                    central_origin.as_deref(),
                ))
                .then_some((entry, central_origin))
            })
            .collect();
        let total = pending.len();
        let mut mounted_sandboxes: HashMap<String, PathBuf> = HashMap::new();
        let mut failed_modules: HashMap<String, Option<SyncedModule>> = HashMap::new();
        let mut warnings = collect_peer_compatibility_warnings(
            modules,
            peer.shell_name.as_deref(),
            crate::foundation::PROTOCOL_VERSION,
            crate::build_info::BUILD_INFO.version,
        );
        if total > 0 {
            let _ = peer.sync_state.send_replace(ModuleSyncState::Mounting {
                completed: 0,
                total,
                current: pending[0].0.id.clone(),
            });
            // Precompile/deserialize concurrently (bounded to 2..=4 workers) so CPU-bound
            // Cranelift compilation does not serialize behind dependency order, while still
            // mounting strictly in topological dependency order as each entry becomes ready.
            let concurrency = std::thread::available_parallelism()
                .map(|n| n.get().clamp(2, 4))
                .unwrap_or(4);
            let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency));
            let mut prepare_tasks = tokio::task::JoinSet::new();
            let mut staged = Vec::with_capacity(total);
            for (entry, central_origin_url) in pending {
                let (tx, rx) = tokio::sync::oneshot::channel();
                let runtime = self.clone();
                let loader = std::sync::Arc::clone(&loader);
                let entry_owned = entry.clone();
                let sem = std::sync::Arc::clone(&sem);
                prepare_tasks.spawn_on(
                    async move {
                        let Ok(_permit) = sem.acquire_owned().await else {
                            return;
                        };
                        if tx.is_closed() {
                            return;
                        }
                        let res = runtime.prepare_one_module(&loader, &entry_owned).await;
                        let _ = tx.send(res);
                    },
                    wasm_executor().handle(),
                );
                staged.push((entry, central_origin_url, rx));
            }
            for (idx, (entry, central_origin_url, rx)) in staged.into_iter().enumerate() {
                let blocked_dep = if entry.manifest.is_meta_package() {
                    entry
                        .manifest
                        .packages
                        .iter()
                        .filter(|d| !d.optional)
                        .map(|d| d.package.as_str())
                        .find(|id| failed_modules.contains_key(*id))
                } else {
                    find_failed_upstream_dep(entry, modules, &failed_modules)
                };
                if let Some(dep_id) = blocked_dep {
                    drop(rx);
                    let msg = format!(
                        "{}: skipped because required dependency `{dep_id}` failed to mount",
                        entry.id
                    );
                    warnings.push(msg);
                    failed_modules.insert(entry.id.clone(), self.preserved_module(&entry.id));
                } else {
                    let prepared_res = match rx.await {
                        Ok(res) => res,
                        Err(_) => Err("prepare worker cancelled".to_string()),
                    };
                    match prepared_res {
                        Ok(prepared) => {
                            match peer
                                .mount_prepared(self.bus(), entry, central_origin_url, prepared)
                                .await
                            {
                                Ok(sandbox) => {
                                    mounted_sandboxes.insert(entry.id.clone(), sandbox);
                                }
                                Err(err) => {
                                    warnings.push(format!("{}: {}", entry.id, error_message(&err)));
                                    failed_modules
                                        .insert(entry.id.clone(), self.preserved_module(&entry.id));
                                }
                            }
                        }
                        Err(err) => {
                            warnings.push(format!("{}: {err}", entry.id));
                            failed_modules
                                .insert(entry.id.clone(), self.preserved_module(&entry.id));
                        }
                    }
                }
                let _ = peer.sync_state.send_replace(ModuleSyncState::Mounting {
                    completed: idx + 1,
                    total,
                    current: entry.id.clone(),
                });
            }
        }
        let inventory =
            self.build_synced_inventory(modules, peer, &mut mounted_sandboxes, &mut failed_modules);
        Ok((inventory, warnings))
    }

    fn build_synced_inventory(
        &self,
        modules: &[PeerModuleEntry],
        peer: &super::peer::PeerState,
        mounted_sandboxes: &mut HashMap<String, PathBuf>,
        failed_modules: &mut HashMap<String, Option<SyncedModule>>,
    ) -> Vec<SyncedModule> {
        let mut inventory = Vec::with_capacity(modules.len());
        for entry in modules {
            if let Some(preserved) = failed_modules.remove(&entry.id) {
                if let Some(existing) = preserved {
                    inventory.push(existing);
                }
                continue;
            }
            let sk = storage_key(&entry.id);
            let sandbox_dir = mounted_sandboxes
                .remove(&entry.id)
                .unwrap_or_else(|| self.module_sandbox_for(&entry.id));
            let origin_url = peer.module_origin_url(&sk);
            let peer_origin_url = self
                .bus()
                .http_handler_by_storage_key(&sk)
                .is_some()
                .then(|| origin_url.clone())
                .flatten();
            inventory.push(SyncedModule {
                id: entry.id.clone(),
                storage_key: sk,
                version: entry.version.clone(),
                wasm_sha256: entry.wasm_sha256.clone(),
                assets_sha256: entry.assets_sha256.clone(),
                peer_origin_url,
                central_origin_url: origin_url,
                sandbox_dir,
            });
        }
        inventory
    }
}

fn collect_peer_compatibility_warnings(
    modules: &[PeerModuleEntry],
    shell_name: Option<&str>,
    peer_protocol: &str,
    shell_version: &str,
) -> Vec<String> {
    let shell_ids: &[&str] = shell_name.as_slice();
    let mut warnings = Vec::new();
    for entry in modules {
        for warn in crate::wasm::module_compatibility_warnings(
            Some(entry.manifest.protocol.as_str()),
            entry
                .manifest
                .shells
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str())),
            peer_protocol,
            shell_ids,
            shell_version,
        ) {
            warnings.push(format!("{}: {warn}", entry.id));
        }
    }
    warnings
}

fn find_failed_upstream_dep<'a>(
    entry: &PeerModuleEntry,
    modules: &'a [PeerModuleEntry],
    failed_modules: &HashMap<String, Option<SyncedModule>>,
) -> Option<&'a str> {
    let spec = entry.manifest.compiled_asyncapi()?;
    for op in spec.required_upstream_calls() {
        if crate::asyncapi::kernel_spec::is_reserved_namespace(&op.pattern) {
            continue;
        }
        if let Some(cand) = modules.iter().find(|cand| {
            cand.id != entry.id
                && failed_modules.contains_key(&cand.id)
                && cand
                    .manifest
                    .compiled_asyncapi()
                    .is_some_and(|s| s.find_authority(&op.pattern).is_some())
        }) {
            return Some(cand.id.as_str());
        }
    }
    None
}

async fn retry_manifest_on_fast_timeout<T, F, Fut, W, WFut>(
    fast_threshold: std::time::Duration,
    mut fetch: F,
    mut wait: W,
) -> Result<T, KernelError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, KernelError>>,
    W: FnMut(std::time::Duration) -> WFut,
    WFut: std::future::Future<Output = ()>,
{
    let backoffs_ms = [100u64, 250, 500];
    let mut attempt = 0usize;
    loop {
        let started = tokio::time::Instant::now();
        match fetch().await {
            Ok(val) => return Ok(val),
            Err(KernelError::Timeout(msg)) => {
                let Some(&delay_ms) = backoffs_ms.get(attempt) else {
                    return Err(KernelError::Timeout(msg));
                };
                if started.elapsed() >= fast_threshold {
                    return Err(KernelError::Timeout(msg));
                }
                attempt += 1;
                wait(std::time::Duration::from_millis(delay_ms)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

fn diff_changed_modules(prev: &[SyncedModule], next: &[SyncedModule]) -> Vec<String> {
    let mut changed = BTreeMap::<String, ()>::new();
    let mut all_ids = HashSet::new();
    for id in prev.iter().chain(next.iter()).map(|m| &m.id) {
        all_ids.insert(id.clone());
    }
    for id in all_ids {
        let p: Vec<_> = prev.iter().filter(|m| m.id == id).collect();
        let n: Vec<_> = next.iter().filter(|m| m.id == id).collect();
        if p != n {
            changed.insert(id, ());
        }
    }
    changed.into_keys().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn retry_manifest_on_fast_timeout_retries_fast_and_stops_on_slow_timeout() {
        let fast_calls = Arc::new(AtomicUsize::new(0));
        let fc = Arc::clone(&fast_calls);
        let ok = retry_manifest_on_fast_timeout(
            std::time::Duration::from_secs(5),
            move || {
                let n = fc.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n < 2 {
                        Err(KernelError::Timeout("0-reply".into()))
                    } else {
                        Ok(42usize)
                    }
                }
            },
            |_| async {},
        )
        .await
        .expect("fast timeouts retry and recover");
        assert_eq!(ok, 42);
        assert_eq!(fast_calls.load(Ordering::SeqCst), 3);

        let slow_calls = Arc::new(AtomicUsize::new(0));
        let sc = Arc::clone(&slow_calls);
        let err = retry_manifest_on_fast_timeout(
            std::time::Duration::from_millis(20),
            move || {
                sc.fetch_add(1, Ordering::SeqCst);
                async move {
                    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                    Err::<usize, _>(KernelError::Timeout("real hang".into()))
                }
            },
            |_| async {},
        )
        .await
        .expect_err("slow timeout must not retry");
        assert!(matches!(err, KernelError::Timeout(_)));
        assert_eq!(slow_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn peer_compatibility_warnings_report_protocol_and_shell_mismatches_without_blocking() {
        let mut ok_manifest = crate::wasm::ModuleManifest::new("local/ok").with_wasm("ok.wasm");
        ok_manifest.shells.insert("tauri".into(), "^0.1.0".into());
        let ok_entry = PeerModuleEntry {
            id: "local/ok".into(),
            storage_key: storage_key("local/ok"),
            version: "0.1.0".into(),
            wasm_sha256: "aa".into(),
            wasm_size: 1,
            assets_sha256: None,
            assets_size: 0,
            grants: Default::default(),
            manifest: ok_manifest,
        };
        let mut mismatch_manifest =
            crate::wasm::ModuleManifest::new("local/newer").with_wasm("newer.wasm");
        mismatch_manifest
            .shells
            .insert("tauri".into(), "^0.2.0".into());
        mismatch_manifest.protocol = "^0.2.0".into();
        let mismatch_entry = PeerModuleEntry {
            id: "local/newer".into(),
            storage_key: storage_key("local/newer"),
            version: "0.2.0".into(),
            wasm_sha256: "bb".into(),
            wasm_size: 1,
            assets_sha256: None,
            assets_size: 0,
            grants: Default::default(),
            manifest: mismatch_manifest,
        };

        let warnings = collect_peer_compatibility_warnings(
            &[ok_entry, mismatch_entry],
            Some("tauri"),
            "0.1.2",
            "0.1.2-rc.2",
        );
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains("local/newer") && warnings[0].contains("protocol `^0.2.0`"));
        assert!(
            warnings[1].contains("local/newer") && warnings[1].contains("shell `tauri` `^0.2.0`")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retained_sync_warning_survives_late_subscription_and_clears_on_clean_sync() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = crate::host::RidePaths::new(tmp.path());
        let peer = KernelRuntime::start(
            super::super::KernelConfig::peer("http://127.0.0.1:1").with_paths(paths),
        )
        .await
        .expect("start peer");
        assert_eq!(peer.last_sync_warning(), None);

        peer.publish_modules_updated(ModulesUpdated {
            generation: 1,
            reason: SyncReason::InitialConnect,
            changed_modules: Vec::new(),
            modules: Vec::new(),
            warning: Some("module `local/newer` declares shell `tauri` `^0.2.0`".into()),
        });
        // Late subscriber misses the past broadcast, but still reads the retained warning.
        let rx = peer.modules_updated();
        assert!(rx.is_empty());
        assert_eq!(
            peer.last_sync_warning().as_deref(),
            Some("module `local/newer` declares shell `tauri` `^0.2.0`")
        );

        // Subsequent clean sync clears the retained warning.
        peer.publish_modules_updated(ModulesUpdated {
            generation: 2,
            reason: SyncReason::HotReload,
            changed_modules: Vec::new(),
            modules: Vec::new(),
            warning: None,
        });
        assert_eq!(peer.last_sync_warning(), None);
        peer.shutdown();
    }
}
