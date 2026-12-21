pub mod boot;
pub mod bundles;
pub mod daemon;
pub mod ext;
pub mod media;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use ride_kernel::bundle::BundleView;
use ride_kernel::{BundleSyncState, KernelRuntime, RidePaths, SharedStateStore};
use serde::Serialize;
use tokio::sync::watch;

use crate::error::Failure;
use crate::ext_host::{TauriRouteRegistry, TauriUiModuleDto};
use crate::protocol::media_proxy::{MediaProxyInfo, MediaProxyServer};

#[derive(Debug, Clone, Serialize)]
pub struct BootStatus {
    pub ready: bool,
    pub connection_ready: bool,
    pub ui_module_count: usize,
    pub url: String,
    pub bundle_sync: BundleSyncState,
    pub ui_modules: Vec<TauriUiModuleDto>,
    pub bundles: Option<Vec<BundleView>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

pub struct HostState {
    paths: RidePaths,
    shared_state: Arc<SharedStateStore>,
    client: RwLock<Option<KernelRuntime>>,
    tauri_registry: RwLock<Option<Arc<TauriRouteRegistry>>>,
    boot_lock: tokio::sync::Mutex<()>,
    boot_attempted: AtomicBool,
    boot_error: RwLock<Option<Failure>>,
    stream_stop: Mutex<Option<watch::Sender<bool>>>,
    stream_handles: Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
    module_streams: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    media_proxy: Mutex<Option<MediaProxyServer>>,
    last_window_state: Mutex<Option<(bool, bool)>>,
}

impl Default for HostState {
    fn default() -> Self {
        Self::new(RidePaths::default())
    }
}

impl HostState {
    pub fn new(paths: RidePaths) -> Self {
        let shared_state = SharedStateStore::open(paths.state_file()).unwrap_or_else(|err| {
            eprintln!("warning: failed to load shared state: {err}");
            SharedStateStore::open(
                std::env::temp_dir()
                    .join(format!("ride-state-fallback-{}.json", uuid::Uuid::new_v4())),
            )
            .expect("empty fallback state store")
        });
        Self {
            paths,
            shared_state,
            client: RwLock::new(None),
            tauri_registry: RwLock::new(None),
            boot_lock: tokio::sync::Mutex::new(()),
            boot_attempted: AtomicBool::new(false),
            boot_error: RwLock::new(None),
            stream_stop: Mutex::new(None),
            stream_handles: Mutex::new(Vec::new()),
            module_streams: Arc::new(Mutex::new(HashMap::new())),
            media_proxy: Mutex::new(None),
            last_window_state: Mutex::new(None),
        }
    }

    pub fn paths(&self) -> &RidePaths {
        &self.paths
    }

    pub fn shared_state(&self) -> &Arc<SharedStateStore> {
        &self.shared_state
    }
    pub fn client(&self) -> Result<KernelRuntime, Failure> {
        self.client
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| Failure {
                code: "client_uninitialized".into(),
                message: "daemon client is not connected".into(),
                status: None,
                detail: None,
            })
    }

    pub fn optional_client(&self) -> Option<KernelRuntime> {
        self.client
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn shutdown_client(&self) {
        self.stop_event_stream();
        self.stop_all_module_streams();
        if let Some(prev) = self
            .client
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            prev.shutdown();
        }
    }

    pub fn replace_client(&self, next: KernelRuntime, registry: Arc<TauriRouteRegistry>) {
        self.shutdown_client();
        *self.boot_error.write().unwrap_or_else(|e| e.into_inner()) = None;
        *self
            .tauri_registry
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(registry);
        *self.client.write().unwrap_or_else(|e| e.into_inner()) = Some(next);
        self.boot_attempted.store(true, Ordering::Release);
    }

    pub async fn lock_boot(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.boot_lock.lock().await
    }

    pub fn is_boot_attempted(&self) -> bool {
        self.boot_attempted.load(Ordering::Acquire)
    }

    pub fn record_boot_failure(&self, err: Failure) {
        if self.optional_client().is_none() {
            *self.boot_error.write().unwrap_or_else(|e| e.into_inner()) = Some(err);
        }
        self.boot_attempted.store(true, Ordering::Release);
    }

    pub fn tauri_registry(&self) -> Option<Arc<TauriRouteRegistry>> {
        self.tauri_registry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn boot_status_snapshot(&self) -> BootStatus {
        let Some(client) = self.optional_client() else {
            let error = self
                .boot_error
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let bundle_sync = match &error {
                Some(err) => BundleSyncState::Error {
                    message: err.message.clone(),
                },
                None => BundleSyncState::Connecting,
            };
            return BootStatus {
                ready: false,
                connection_ready: false,
                ui_module_count: 0,
                url: String::new(),
                bundle_sync,
                ui_modules: Vec::new(),
                bundles: None,
                error,
            };
        };
        let bundle_sync = client.sync_state().borrow().clone();
        let ui_modules = self
            .tauri_registry()
            .map(|r| r.collect_ui_modules(&client.current_modules()))
            .unwrap_or_default();
        let ui_module_count = ui_modules.len();
        let bundles = client
            .bundle_channel()
            .ok()
            .and_then(|ch| ch.watch().borrow().clone());
        BootStatus {
            ready: true,
            connection_ready: client.connection_ready(),
            ui_module_count,
            url: client.url().to_string(),
            bundle_sync,
            ui_modules,
            bundles,
            error: None,
        }
    }

    pub fn stop_event_stream(&self) {
        if let Some(stop) = self
            .stream_stop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = stop.send(true);
        }
        let handles = std::mem::take(
            &mut *self
                .stream_handles
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        for handle in handles {
            handle.abort();
        }
    }

    pub fn set_event_stream(
        &self,
        stop: watch::Sender<bool>,
        handles: Vec<tauri::async_runtime::JoinHandle<()>>,
    ) {
        self.stop_event_stream();
        *self.stream_stop.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop);
        *self
            .stream_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = handles;
    }

    pub fn insert_module_stream(&self, stream_id: String, stop: watch::Sender<bool>) {
        if let Some(old) = self
            .module_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(stream_id, stop)
        {
            let _ = old.send(true);
        }
    }

    pub fn module_streams_handle(&self) -> Arc<Mutex<HashMap<String, watch::Sender<bool>>>> {
        Arc::clone(&self.module_streams)
    }

    pub fn stop_module_stream(&self, stream_id: &str) -> bool {
        if let Some(stop) = self
            .module_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(stream_id)
        {
            let _ = stop.send(true);
            true
        } else {
            false
        }
    }

    pub fn stop_all_module_streams(&self) {
        let mut guard = self
            .module_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (_, stop) in guard.drain() {
            let _ = stop.send(true);
        }
    }

    pub fn reconnect_if_ready(&self) {
        if let Some(client) = self.optional_client() {
            client.reconnect();
        }
    }

    pub fn flush_on_suspend(&self) {
        if let Some(client) = self.optional_client() {
            tauri::async_runtime::block_on(async {
                let _ = tokio::time::timeout(std::time::Duration::from_millis(800), client.flush())
                    .await;
            });
        }
    }

    pub fn set_media_proxy(&self, server: MediaProxyServer) {
        *self.media_proxy.lock().unwrap_or_else(|e| e.into_inner()) = Some(server);
    }

    pub fn media_proxy_info(&self) -> Option<MediaProxyInfo> {
        self.media_proxy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|server| server.info.clone())
    }

    pub fn record_window_state(&self, fullscreen: bool, maximized: bool) -> bool {
        let mut guard = self
            .last_window_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let next = Some((fullscreen, maximized));
        if *guard == next {
            false
        } else {
            *guard = next;
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_state_without_client_reports_unready_boot_status_cleanly() {
        let state = HostState::default();
        assert!(state.optional_client().is_none());
        assert_eq!(
            state.client().err().map(|err| err.code),
            Some("client_uninitialized".to_string())
        );

        let status = state.boot_status_snapshot();
        assert!(!status.ready);
        assert!(!status.connection_ready);
        assert_eq!(status.ui_module_count, 0);
        assert!(status.url.is_empty());
        assert_eq!(status.bundle_sync, BundleSyncState::Connecting);
        assert!(status.ui_modules.is_empty());
        assert!(status.bundles.is_none());
        assert!(status.error.is_none());
        assert!(!state.is_boot_attempted());

        state.record_boot_failure(Failure::internal("daemon offline"));
        assert!(state.is_boot_attempted());
        let failed = state.boot_status_snapshot();
        assert!(!failed.ready);
        assert_eq!(
            failed.bundle_sync,
            BundleSyncState::Error {
                message: "daemon offline".into()
            }
        );
        assert_eq!(
            failed.error.map(|err| err.message),
            Some("daemon offline".to_string())
        );
    }

    #[test]
    fn host_state_window_state_and_module_streams_work_without_client() {
        let state = HostState::default();
        assert!(state.record_window_state(false, true));
        assert!(!state.record_window_state(false, true));
        assert!(state.record_window_state(true, true));

        let (tx, rx) = watch::channel(false);
        state.insert_module_stream("sub-1".into(), tx);
        let (ev_stop_tx, _ev_stop_rx) = watch::channel(false);
        state.set_event_stream(ev_stop_tx, Vec::new());
        assert!(
            !*rx.borrow(),
            "re-binding host event stream must not stop active module streams"
        );
        assert!(state.stop_module_stream("sub-1"));
        assert!(*rx.borrow());
        assert!(!state.stop_module_stream("sub-1"));
    }
}
