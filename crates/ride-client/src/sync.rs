//! Client-side bundle sync loop, manifest reconciliation, and content-addressed `.wasm` cache.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::sync::atomic::{AtomicU64, Ordering};

use ride_kernel::bundle::{ClientBundleModuleEntry, is_valid_sha256_hex, sha256_hex};
use ride_kernel::wasm::{Placement, wasm_executor};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::{AbortGuard, Client, ClientError, ClientInner, WatchSinks, bindings, spawn_watch_loop};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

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
        if let Err(err) = self
            .download_missing_blobs(&cache_dir, &manifest.modules)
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
        modules: &[ClientBundleModuleEntry],
    ) -> Result<(), ClientError> {
        let mut seen = HashSet::new();
        let mut missing = Vec::new();
        for entry in modules {
            if seen.insert(entry.sha256.clone())
                && read_cached_blob(cache_dir, &entry.sha256).is_none()
            {
                missing.push((
                    entry.sha256.clone(),
                    entry.manifest.name.clone(),
                    entry.size,
                ));
            }
        }
        let total = missing.len();
        if total == 0 {
            return Ok(());
        }
        let bytes_total: u64 = missing.iter().map(|(_, _, size)| *size).sum();
        let mut bytes_done = 0u64;
        for (idx, (sha256, label, size)) in missing.into_iter().enumerate() {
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
            write_cached_blob(cache_dir, &sha256, &bytes).map_err(ClientError::Transport)?;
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
        let desired_names: HashSet<&str> = modules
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
            modules
                .iter()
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
