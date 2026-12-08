pub mod boot;
pub mod bundles;
pub mod config;
pub mod daemon;
pub mod ext;
pub mod media;
pub mod session;
pub mod storage;

use std::sync::{Mutex, RwLock};

use ride_std_client_adapter::{Client, CompatBundleSyncState};
use serde::Serialize;
use tokio::sync::watch;

use crate::error::Failure;
use crate::protocol::media_proxy::{MediaProxyInfo, MediaProxyServer};

#[derive(Debug, Clone, Serialize)]
pub struct BootStatus {
    pub ready: bool,
    pub connection_ready: bool,
    pub engine_ready: bool,
    pub ui_module_count: usize,
    pub url: String,
    pub selected: Option<String>,
    pub bundle_sync: CompatBundleSyncState,
}

#[derive(Default)]
pub struct HostState {
    client: RwLock<Option<Client>>,
    selected: Mutex<Option<String>>,
    sub_selected: Mutex<Option<String>>,
    stream_stop: Mutex<Option<watch::Sender<bool>>>,
    stream_handles: Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
    media_proxy: Mutex<Option<MediaProxyServer>>,
    last_window_state: Mutex<Option<(bool, bool)>>,
    storage_lock: Mutex<()>,
}

impl HostState {
    pub fn client(&self) -> Result<Client, Failure> {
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

    pub fn optional_client(&self) -> Option<Client> {
        self.client
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn replace_client(&self, next: Client) {
        self.stop_event_stream();
        *self.selected.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.sub_selected.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.client.write().unwrap_or_else(|e| e.into_inner()) = Some(next);
    }

    pub fn boot_status_snapshot(&self) -> BootStatus {
        let Some(client) = self.optional_client() else {
            return BootStatus {
                ready: false,
                connection_ready: false,
                engine_ready: false,
                ui_module_count: 0,
                url: String::new(),
                selected: None,
                bundle_sync: CompatBundleSyncState::Connecting,
            };
        };
        let bundle_sync = client.compat_sync_state();
        let ui_module_count = match &bundle_sync {
            CompatBundleSyncState::Ready {
                ui_module_count, ..
            } => *ui_module_count,
            _ => client.current_ui_modules().len(),
        };
        BootStatus {
            ready: true,
            connection_ready: client.connection_ready(),
            engine_ready: client.engine_ready(),
            ui_module_count,
            url: client.url().to_string(),
            selected: self.selected_id(),
            bundle_sync,
        }
    }

    pub fn set_selected(&self, id: Option<String>, sub_agent: bool) {
        *self.selected.lock().unwrap_or_else(|e| e.into_inner()) = id.clone();
        *self.sub_selected.lock().unwrap_or_else(|e| e.into_inner()) =
            if sub_agent { id } else { None };
    }

    pub fn selected_id(&self) -> Option<String> {
        let id = self
            .selected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        let Some(client) = self.optional_client() else {
            return Some(id);
        };
        let agents = client.agent_list();
        let held = agents.borrow();
        let in_agents = held
            .as_ref()
            .is_some_and(|list| list.iter().any(|info| info.id == id));
        if in_agents {
            return Some(id);
        }
        let sub = self
            .sub_selected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if sub.as_deref() == Some(id.as_str()) {
            return Some(id);
        }
        if held.is_some() {
            return None;
        }
        Some(id)
    }

    pub fn require_selected(&self) -> Result<String, Failure> {
        self.selected_id()
            .ok_or_else(|| Failure::invalid("no agent selected"))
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

    pub fn storage_guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.storage_lock.lock().unwrap_or_else(|e| e.into_inner())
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
        assert!(!status.engine_ready);
        assert_eq!(status.ui_module_count, 0);
        assert!(status.url.is_empty());
        assert!(status.selected.is_none());
        assert_eq!(status.bundle_sync, CompatBundleSyncState::Connecting);
    }

    #[test]
    fn host_state_selection_and_window_state_work_without_client() {
        let state = HostState::default();
        assert!(state.selected_id().is_none());
        assert!(state.require_selected().is_err());

        state.set_selected(Some("agent-1".into()), false);
        assert_eq!(state.selected_id().as_deref(), Some("agent-1"));

        state.set_selected(None, false);
        assert!(state.selected_id().is_none());

        assert!(state.record_window_state(false, true));
        assert!(!state.record_window_state(false, true));
        assert!(state.record_window_state(true, true));
    }
}
