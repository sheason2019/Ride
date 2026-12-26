pub mod boot;
pub mod central;
pub mod modules;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use ride_kernel::module::ModuleView;
use ride_kernel::{KernelRuntime, ModuleSyncState, RidePaths, SharedStateStore};
use serde::Serialize;
use tokio::sync::watch;

use crate::error::Failure;
use crate::ext_host::{TauriUiModuleDto, gather_tauri_ui_modules};

#[derive(Debug, Clone, Serialize)]
pub struct BootStatus {
    pub ready: bool,
    pub connection_ready: bool,
    pub ui_module_count: usize,
    pub url: String,
    pub module_sync: ModuleSyncState,
    pub ui_modules: Vec<TauriUiModuleDto>,
    pub modules: Option<Vec<ModuleView>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

pub struct HostState {
    paths: RidePaths,
    shared_state: Arc<SharedStateStore>,
    peer: RwLock<Option<KernelRuntime>>,
    boot_lock: tokio::sync::Mutex<()>,
    boot_attempted: AtomicBool,
    boot_error: RwLock<Option<Failure>>,
    stream_stop: Mutex<Option<watch::Sender<bool>>>,
    stream_handles: Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
    presence: ride_kernel::CentralPresenceWatcher,
    presence_stream_stop: Mutex<Option<watch::Sender<bool>>>,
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
        let presence = ride_kernel::CentralPresenceWatcher::new(paths.clone());
        Self {
            paths,
            shared_state,
            peer: RwLock::new(None),
            boot_lock: tokio::sync::Mutex::new(()),
            boot_attempted: AtomicBool::new(false),
            boot_error: RwLock::new(None),
            stream_stop: Mutex::new(None),
            stream_handles: Mutex::new(Vec::new()),
            presence,
            presence_stream_stop: Mutex::new(None),
            last_window_state: Mutex::new(None),
        }
    }

    pub fn paths(&self) -> &RidePaths {
        &self.paths
    }

    pub fn presence(&self) -> &ride_kernel::CentralPresenceWatcher {
        &self.presence
    }

    pub fn set_presence_stream(&self, stop: watch::Sender<bool>) {
        if let Some(prev) = self
            .presence_stream_stop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(stop)
        {
            let _ = prev.send(true);
        }
    }

    pub fn shared_state(&self) -> &Arc<SharedStateStore> {
        &self.shared_state
    }
    pub fn peer(&self) -> Result<KernelRuntime, Failure> {
        self.peer
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| Failure {
                code: "peer_uninitialized".into(),
                message: "central peer is not connected".into(),
                detail: None,
            })
    }

    pub fn optional_peer(&self) -> Option<KernelRuntime> {
        self.peer.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn shutdown_peer(&self) {
        self.stop_event_stream();
        if let Some(prev) = self.peer.write().unwrap_or_else(|e| e.into_inner()).take() {
            prev.shutdown();
        }
    }

    pub fn replace_peer(&self, next: KernelRuntime) {
        self.shutdown_peer();
        *self.boot_error.write().unwrap_or_else(|e| e.into_inner()) = None;
        *self.peer.write().unwrap_or_else(|e| e.into_inner()) = Some(next);
        self.boot_attempted.store(true, Ordering::Release);
    }

    pub async fn lock_boot(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.boot_lock.lock().await
    }

    pub fn is_boot_attempted(&self) -> bool {
        self.boot_attempted.load(Ordering::Acquire)
    }

    pub fn record_boot_failure(&self, err: Failure) {
        if self.optional_peer().is_none() {
            *self.boot_error.write().unwrap_or_else(|e| e.into_inner()) = Some(err);
        }
        self.boot_attempted.store(true, Ordering::Release);
    }

    fn build_boot_status(
        &self,
        peer: Option<&KernelRuntime>,
        ui_modules: Vec<TauriUiModuleDto>,
    ) -> BootStatus {
        let Some(peer) = peer else {
            let error = self
                .boot_error
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let module_sync = match &error {
                Some(err) => ModuleSyncState::Error {
                    message: err.message.clone(),
                },
                None => ModuleSyncState::Connecting,
            };
            return BootStatus {
                ready: false,
                connection_ready: false,
                ui_module_count: 0,
                url: String::new(),
                module_sync,
                ui_modules: Vec::new(),
                modules: None,
                error,
            };
        };
        let module_sync = peer.sync_state().borrow().clone();
        let ui_module_count = ui_modules.len();
        let modules = peer
            .module_channel()
            .ok()
            .and_then(|ch| ch.watch().borrow().clone());
        BootStatus {
            ready: true,
            connection_ready: peer.connection_ready(),
            ui_module_count,
            url: peer.url().to_string(),
            module_sync,
            ui_modules,
            modules,
            error: None,
        }
    }

    pub fn boot_status_snapshot(&self) -> BootStatus {
        let peer = self.optional_peer();
        self.build_boot_status(peer.as_ref(), Vec::new())
    }

    pub async fn boot_status(&self) -> BootStatus {
        let Some(peer) = self.optional_peer() else {
            return self.build_boot_status(None, Vec::new());
        };
        let synced = peer.current_modules();
        let ui_modules = gather_tauri_ui_modules(&peer, &synced).await;
        self.build_boot_status(Some(&peer), ui_modules)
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

    pub fn reconnect_if_ready(&self) {
        self.presence.reconnect_all();
        if let Some(peer) = self.optional_peer() {
            peer.reconnect();
        }
    }

    pub fn flush_on_suspend(&self) {
        if let Some(peer) = self.optional_peer() {
            tauri::async_runtime::block_on(async {
                let _ =
                    tokio::time::timeout(std::time::Duration::from_millis(800), peer.flush()).await;
            });
        }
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
    fn host_state_without_peer_reports_unready_boot_status_cleanly() {
        let state = HostState::default();
        assert!(state.optional_peer().is_none());
        assert_eq!(
            state.peer().err().map(|err| err.code),
            Some("peer_uninitialized".to_string())
        );

        let status = state.boot_status_snapshot();
        assert!(!status.ready);
        assert!(!status.connection_ready);
        assert_eq!(status.ui_module_count, 0);
        assert!(status.url.is_empty());
        assert_eq!(status.module_sync, ModuleSyncState::Connecting);
        assert!(status.ui_modules.is_empty());
        assert!(status.modules.is_none());
        assert!(status.error.is_none());
        assert!(!state.is_boot_attempted());

        state.record_boot_failure(Failure::internal("central offline"));
        assert!(state.is_boot_attempted());
        let failed = state.boot_status_snapshot();
        assert!(!failed.ready);
        assert_eq!(
            failed.module_sync,
            ModuleSyncState::Error {
                message: "central offline".into()
            }
        );
        assert_eq!(
            failed.error.map(|err| err.message),
            Some("central offline".to_string())
        );
    }

    #[test]
    fn host_state_window_state_deduplicates_without_peer() {
        let state = HostState::default();
        assert!(state.record_window_state(false, true));
        assert!(!state.record_window_state(false, true));
        assert!(state.record_window_state(true, true));
    }
}
