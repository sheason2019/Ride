pub mod boot;
pub mod central;
pub mod modules;
pub mod updater;

use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use ride_kernel::auth::load_central_prefs;
use ride_kernel::module::ModuleView;
use ride_kernel::{KernelRuntime, ModuleSyncState, RidePaths, SharedStateStore};
use serde::Serialize;
use tokio::sync::{broadcast, watch};

use crate::error::Failure;
use crate::ext_host::{TauriUiModuleDto, gather_tauri_ui_modules};

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CentralLifecycleNotice {
    Switched {
        active_central_key: String,
    },
    Forgotten {
        forgotten_url: String,
        active_central_key: String,
    },
}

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

type StreamEntry = (
    watch::Sender<bool>,
    Vec<tauri::async_runtime::JoinHandle<()>>,
);

#[derive(Clone)]
pub struct HostState(Arc<HostStateInner>);

impl Deref for HostState {
    type Target = HostStateInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Default for HostState {
    fn default() -> Self {
        Self::new(RidePaths::default())
    }
}

impl HostState {
    pub fn new(paths: RidePaths) -> Self {
        Self(Arc::new(HostStateInner::new(paths)))
    }

    pub fn shared() -> Self {
        static SHARED_HOST_STATE: OnceLock<HostState> = OnceLock::new();
        SHARED_HOST_STATE
            .get_or_init(|| {
                ride_kernel::set_default_build_flavor(crate::shell_assets::app_build_flavor());
                Self::default()
            })
            .clone()
    }
}

fn monotonic_ms() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

pub struct HostStateInner {
    paths: RidePaths,
    shared_state: Arc<SharedStateStore>,
    peer: RwLock<Option<KernelRuntime>>,
    boot_lock: tokio::sync::Mutex<()>,
    boot_attempted: AtomicBool,
    boot_error: RwLock<Option<Failure>>,
    stream_stop: Mutex<Option<watch::Sender<bool>>>,
    stream_handles: Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
    aux_streams: Mutex<BTreeMap<u64, StreamEntry>>,
    next_aux_stream_id: AtomicU64,
    central_lifecycle_tx: broadcast::Sender<CentralLifecycleNotice>,
    presence: ride_kernel::CentralPresenceWatcher,
    presence_stream_stop: Mutex<Option<watch::Sender<bool>>>,
    resource_stream_stop: Mutex<Option<(u64, watch::Sender<bool>)>>,
    next_resource_stream_id: AtomicU64,
    app_handle: OnceLock<tauri::AppHandle>,
    last_window_state: Mutex<Option<(bool, bool)>>,
    macos_entering_fullscreen_until_ms: AtomicU64,
    updater_state: updater::UpdaterRuntimeState,
}

impl HostStateInner {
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
        let (central_lifecycle_tx, _) = broadcast::channel(16);
        Self {
            paths,
            shared_state,
            peer: RwLock::new(None),
            boot_lock: tokio::sync::Mutex::new(()),
            boot_attempted: AtomicBool::new(false),
            boot_error: RwLock::new(None),
            stream_stop: Mutex::new(None),
            stream_handles: Mutex::new(Vec::new()),
            aux_streams: Mutex::new(BTreeMap::new()),
            next_aux_stream_id: AtomicU64::new(1),
            central_lifecycle_tx,
            presence,
            presence_stream_stop: Mutex::new(None),
            resource_stream_stop: Mutex::new(None),
            next_resource_stream_id: AtomicU64::new(1),
            app_handle: OnceLock::new(),
            last_window_state: Mutex::new(None),
            macos_entering_fullscreen_until_ms: AtomicU64::new(0),
            updater_state: updater::UpdaterRuntimeState::default(),
        }
    }

    pub fn updater(&self) -> &updater::UpdaterRuntimeState {
        &self.updater_state
    }

    pub fn paths(&self) -> &RidePaths {
        &self.paths
    }

    pub fn set_app_handle(&self, handle: tauri::AppHandle) {
        let _ = self.app_handle.set(handle);
    }

    pub fn app_handle(&self) -> Option<tauri::AppHandle> {
        self.app_handle.get().cloned()
    }

    pub fn active_central_key(&self) -> Result<String, Failure> {
        load_central_prefs(self.paths.root())
            .map(|p| p.current.trim().to_string())
            .map_err(|err| Failure {
                code: "pref_io".into(),
                message: err.to_string(),
                detail: None,
            })
    }

    pub fn subscribe_central_lifecycle(&self) -> broadcast::Receiver<CentralLifecycleNotice> {
        self.central_lifecycle_tx.subscribe()
    }

    pub fn notify_central_lifecycle(&self, notice: CentralLifecycleNotice) {
        let _ = self.central_lifecycle_tx.send(notice);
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

    pub fn set_resource_stream(&self, stop: watch::Sender<bool>) -> u64 {
        let id = self.next_resource_stream_id.fetch_add(1, Ordering::Relaxed);
        if let Some((_, prev)) = self
            .resource_stream_stop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace((id, stop))
        {
            let _ = prev.send(true);
        }
        id
    }

    pub fn stop_resource_stream(&self, stream_id: Option<u64>) {
        let mut slot = self
            .resource_stream_stop
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let matches = match (stream_id, slot.as_ref()) {
            (None, Some(_)) => true,
            (Some(target), Some((current, _))) => *current == target,
            (_, None) => false,
        };
        if matches && let Some((_, prev)) = slot.take() {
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
        let aux = std::mem::take(&mut *self.aux_streams.lock().unwrap_or_else(|e| e.into_inner()));
        for (_id, (stop, handles)) in aux {
            let _ = stop.send(true);
            for handle in handles {
                handle.abort();
            }
        }
    }

    pub fn insert_aux_event_stream(
        &self,
        stop: watch::Sender<bool>,
        handles: Vec<tauri::async_runtime::JoinHandle<()>>,
    ) -> u64 {
        let id = self.next_aux_stream_id.fetch_add(1, Ordering::Relaxed);
        self.aux_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, (stop, handles));
        id
    }

    pub fn attach_aux_event_stream_handles(
        &self,
        sub_id: u64,
        handles: Vec<tauri::async_runtime::JoinHandle<()>>,
    ) {
        let mut guard = self.aux_streams.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_stop, existing)) = guard.get_mut(&sub_id) {
            existing.extend(handles);
        } else {
            for handle in handles {
                handle.abort();
            }
        }
    }

    pub fn remove_aux_event_stream(&self, sub_id: u64) {
        if let Some((stop, handles)) = self
            .aux_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sub_id)
        {
            let _ = stop.send(true);
            for handle in handles {
                handle.abort();
            }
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

    pub fn mark_macos_entering_fullscreen(&self) {
        self.macos_entering_fullscreen_until_ms
            .store(monotonic_ms().saturating_add(1500), Ordering::Release);
    }

    pub fn clear_macos_entering_fullscreen(&self) {
        self.macos_entering_fullscreen_until_ms
            .store(0, Ordering::Release);
    }

    pub fn is_macos_entering_fullscreen(&self) -> bool {
        let until = self
            .macos_entering_fullscreen_until_ms
            .load(Ordering::Acquire);
        until != 0 && monotonic_ms() < until
    }

    pub fn record_window_state_transition(
        &self,
        fullscreen: bool,
        maximized: bool,
    ) -> Option<Option<bool>> {
        let mut guard = self
            .last_window_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let next = Some((fullscreen, maximized));
        if *guard == next {
            None
        } else {
            let prev_fullscreen = guard.map(|(fs, _)| fs);
            *guard = next;
            Some(prev_fullscreen)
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
    fn host_state_clone_shares_aux_streams_and_lifecycle_broadcast() {
        let state = HostState::default();
        let cloned = state.clone();

        let (stop_tx, stop_rx) = watch::channel(false);
        let sub_id = state.insert_aux_event_stream(stop_tx, Vec::new());
        assert!(!*stop_rx.borrow());
        cloned.remove_aux_event_stream(sub_id);
        assert!(*stop_rx.borrow());

        let (stop_tx2, stop_rx2) = watch::channel(false);
        let _ = cloned.insert_aux_event_stream(stop_tx2, Vec::new());
        state.stop_event_stream();
        assert!(*stop_rx2.borrow());

        let mut rx = cloned.subscribe_central_lifecycle();
        state.notify_central_lifecycle(CentralLifecycleNotice::Switched {
            active_central_key: "http://127.0.0.1:17433".into(),
        });
        match rx.try_recv().expect("switched notice") {
            CentralLifecycleNotice::Switched { active_central_key } => {
                assert_eq!(active_central_key, "http://127.0.0.1:17433");
            }
            other => panic!("unexpected notice: {other:?}"),
        }

        state.notify_central_lifecycle(CentralLifecycleNotice::Forgotten {
            forgotten_url: "http://192.168.1.5:17433".into(),
            active_central_key: String::new(),
        });
        match rx.try_recv().expect("forgotten notice") {
            CentralLifecycleNotice::Forgotten {
                forgotten_url,
                active_central_key,
            } => {
                assert_eq!(forgotten_url, "http://192.168.1.5:17433");
                assert!(active_central_key.is_empty());
            }
            other => panic!("unexpected notice: {other:?}"),
        }
    }

    #[tokio::test]
    async fn aux_stream_attaches_and_aborts_task_handles_on_remove() {
        let state = HostState::default();
        let (stop_tx, _stop_rx) = watch::channel(false);
        let sub_id = state.insert_aux_event_stream(stop_tx, Vec::new());
        let handle = tauri::async_runtime::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        state.attach_aux_event_stream_handles(sub_id, vec![handle]);
        state.remove_aux_event_stream(sub_id);

        // Attaching after removal immediately aborts orphan handles.
        let orphan = tauri::async_runtime::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        state.attach_aux_event_stream_handles(sub_id, vec![orphan]);
    }

    #[test]
    fn active_central_key_returns_err_on_corrupt_prefs_json() {
        let dir = std::env::temp_dir().join(format!("ride-prefs-err-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("centrals.json"), "{not-json").unwrap();
        let state = HostState::new(RidePaths::new(dir.clone()));
        let err = state
            .active_central_key()
            .expect_err("corrupt prefs must fail");
        assert_eq!(err.code, "pref_io");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_state_transition_reports_previous_fullscreen_and_tracks_enter_guard() {
        let state = HostState::default();
        assert_eq!(
            state.record_window_state_transition(false, false),
            Some(None)
        );
        assert_eq!(state.record_window_state_transition(false, false), None);
        assert_eq!(
            state.record_window_state_transition(true, false),
            Some(Some(false))
        );
        assert_eq!(
            state.record_window_state_transition(false, false),
            Some(Some(true))
        );

        assert!(!state.is_macos_entering_fullscreen());
        state.mark_macos_entering_fullscreen();
        assert!(state.is_macos_entering_fullscreen());
        state.clear_macos_entering_fullscreen();
        assert!(!state.is_macos_entering_fullscreen());
    }

    #[test]
    fn stop_resource_stream_with_stale_id_preserves_newer_stream() {
        let state = HostState::default();
        let (tx1, rx1) = watch::channel(false);
        let id1 = state.set_resource_stream(tx1);
        assert!(!*rx1.borrow());

        let (tx2, rx2) = watch::channel(false);
        let id2 = state.set_resource_stream(tx2);
        assert!(id2 > id1);
        assert!(*rx1.borrow(), "replacing stream cancels previous stream");
        assert!(!*rx2.borrow());

        // Stale unsubscribe for id1 must NOT cancel stream id2.
        state.stop_resource_stream(Some(id1));
        assert!(
            !*rx2.borrow(),
            "stale stream ID must not cancel newer stream"
        );

        // Matching stream ID stops stream id2.
        state.stop_resource_stream(Some(id2));
        assert!(*rx2.borrow(), "matching stream ID cancels active stream");

        // Unkeyed None still stops any active stream.
        let (tx3, rx3) = watch::channel(false);
        let _id3 = state.set_resource_stream(tx3);
        state.stop_resource_stream(None);
        assert!(*rx3.borrow());
    }
}
