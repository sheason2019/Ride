//! Capability proxy binding `(caller_bundle, caller_module)` immutably for
//! `ride:tui-view/host-api@0.1.0` imports.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use ride_client::storage::{
    ensure_tui_storage_capability, is_safe_segment, storage_get, storage_remove, storage_set,
};
use ride_client::{
    Client, MODULE_RPC_CHANNEL, ModuleAddress, ScopedHttpRequest, SyncedTuiModule,
    authorize_module_call_with_tui, capability_matches,
};
use ride_tui_sdk::types::{HostAction, LogLevel};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use wasmtime::StoreLimits;
use wasmtime::component::ResourceTable;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::platform::{ClipboardProvider, check_clipboard_cap};

use super::topics::{TopicBus, check_topic_cap};

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "../ride-tui-sdk/wit",
        world: "ride:tui-view/tui-module@0.1.0",
        imports: { default: async },
        exports: { default: async },
    });
}

use bindings::ride::tui_view::host_api::{
    self, HostAction as WitHostAction, LogLevel as WitLogLevel,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterCommand {
    Navigate {
        caller_bundle: String,
        caller_module: String,
        route_path: String,
        params_json: Option<String>,
    },
    OpenModal {
        caller_bundle: String,
        caller_module: String,
        route_path: String,
        params_json: Option<String>,
    },
    CloseModal,
    GoBack,
    Toast {
        level: LogLevel,
        msg: String,
    },
    TopicUpdated {
        topic: String,
        payload_json: String,
    },
    HostAction(HostAction),
}

#[derive(Debug, Clone)]
pub struct StreamWake {
    pub instance_id: u64,
    pub sub_id: u64,
    pub payload_json: String,
}

pub struct HostServices {
    pub client: Client,
    pub clipboard: Arc<dyn ClipboardProvider>,
    pub topics: Mutex<TopicBus>,
    pub stream_tx: mpsc::UnboundedSender<StreamWake>,
    pub tui_modules: RwLock<Vec<SyncedTuiModule>>,
    pub logs: Mutex<VecDeque<(LogLevel, String)>>,
}

impl HostServices {
    pub fn new(
        client: Client,
        clipboard: Arc<dyn ClipboardProvider>,
        stream_tx: mpsc::UnboundedSender<StreamWake>,
    ) -> Self {
        let initial = client.current_tui_modules();
        Self {
            client,
            clipboard,
            topics: Mutex::new(TopicBus::default()),
            stream_tx,
            tui_modules: RwLock::new(initial),
            logs: Mutex::new(VecDeque::with_capacity(256)),
        }
    }

    pub fn set_tui_modules(&self, modules: Vec<SyncedTuiModule>) {
        *self.tui_modules.write().unwrap_or_else(|e| e.into_inner()) = modules;
    }

    pub fn snapshot_tui_modules(&self) -> Vec<SyncedTuiModule> {
        self.tui_modules
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn push_log(&self, level: LogLevel, msg: String) {
        let mut logs = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        if logs.len() >= 256 {
            logs.pop_front();
        }
        logs.push_back((level, msg));
    }
}

pub struct GuestHostState {
    pub wasi: WasiCtx,
    pub table: ResourceTable,
    pub limits: StoreLimits,
    pub instance_id: u64,
    pub caller_bundle: String,
    pub caller_module: String,
    pub capabilities: Vec<String>,
    pub shared_context_topics: Vec<String>,
    pub services: Arc<HostServices>,
    pub pending_commands: Vec<RouterCommand>,
    pub host_grace_ticks: u64,
    next_sub_id: AtomicU64,
    active_streams: Mutex<HashMap<u64, AbortHandle>>,
}

impl GuestHostState {
    pub fn new(
        instance_id: u64,
        module: &SyncedTuiModule,
        limits: StoreLimits,
        services: Arc<HostServices>,
        wasi: WasiCtx,
    ) -> Self {
        Self {
            wasi,
            table: ResourceTable::new(),
            limits,
            instance_id,
            caller_bundle: module.bundle.clone(),
            caller_module: module.module.clone(),
            capabilities: module.tui.capabilities.clone(),
            shared_context_topics: module.tui.shared_context_topics.clone(),
            services,
            pending_commands: Vec::new(),
            host_grace_ticks: 0,
            next_sub_id: AtomicU64::new(1),
            active_streams: Mutex::new(HashMap::new()),
        }
    }

    fn record_host_wait(&mut self, started: Instant) {
        let ticks = (started.elapsed().as_millis() as u64) / super::engine::EPOCH_TICK_MS + 1;
        self.host_grace_ticks = self.host_grace_ticks.saturating_add(ticks);
    }

    fn caller_address(&self) -> Result<ModuleAddress, String> {
        if self.caller_bundle == "host" || self.caller_bundle == "shell" {
            return Err("403 forbidden: reserved caller identity".to_string());
        }
        if !is_safe_segment(&self.caller_bundle) || !is_safe_segment(&self.caller_module) {
            return Err("invalid caller module scope".to_string());
        }
        Ok(ModuleAddress::new(&self.caller_bundle, &self.caller_module))
    }

    fn target_address(bundle: &str, module: &str) -> Result<ModuleAddress, String> {
        if !is_safe_segment(bundle) || !is_safe_segment(module) {
            return Err("invalid target module scope".to_string());
        }
        Ok(ModuleAddress::new(bundle, module))
    }

    fn authorize(&self, target: &ModuleAddress, kind: &str) -> Result<ModuleAddress, String> {
        let caller = self.caller_address()?;
        if !capability_matches(&self.capabilities, &caller, target, kind) {
            return Err(format!(
                "403 capability denied ({kind}) for TUI module `{}::{}` -> `{}::{}`",
                caller.bundle, caller.module, target.bundle, target.module
            ));
        }
        let tuis = self.services.snapshot_tui_modules();
        let uis = self.services.client.current_ui_modules();
        let clients = self.services.client.current_client_modules();
        authorize_module_call_with_tui(&caller, target, kind, &uis, &tuis, &clients)
            .map_err(|err| err.to_string())?;
        Ok(caller)
    }

    fn check_storage(&self) -> Result<(), String> {
        let tuis = self.services.snapshot_tui_modules();
        ensure_tui_storage_capability(&tuis, &self.caller_bundle, &self.caller_module)
            .map_err(|err| err.to_string())
    }
}

impl Drop for GuestHostState {
    fn drop(&mut self) {
        let handles: Vec<AbortHandle> = self
            .active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, h)| h)
            .collect();
        for handle in handles {
            handle.abort();
        }
    }
}

impl WasiView for GuestHostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

fn map_log_level(level: WitLogLevel) -> LogLevel {
    match level {
        WitLogLevel::Debug => LogLevel::Debug,
        WitLogLevel::Info => LogLevel::Info,
        WitLogLevel::Warn => LogLevel::Warn,
        WitLogLevel::Error => LogLevel::Error,
    }
}

impl bindings::ride::tui_view::types::Host for GuestHostState {}

impl host_api::Host for GuestHostState {
    async fn log(&mut self, level: WitLogLevel, msg: String) {
        let mapped = map_log_level(level);
        self.services.push_log(
            mapped,
            format!("[{}::{}] {msg}", self.caller_bundle, self.caller_module),
        );
    }

    async fn rpc_call(
        &mut self,
        target_bundle: String,
        target_module: String,
        channel: String,
        payload_json: String,
    ) -> Result<String, String> {
        let target = Self::target_address(&target_bundle, &target_module)?;
        let caller = self.authorize(&target, "module_rpc")?;
        let ch = if channel.trim().is_empty() {
            MODULE_RPC_CHANNEL
        } else {
            channel.trim()
        };
        let req: Value = if payload_json.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&payload_json).map_err(|err| err.to_string())?
        };
        let started = Instant::now();
        let reply = self
            .services
            .client
            .module_rpc(&caller, &target, ch, req)
            .await;
        self.record_host_wait(started);
        let reply = reply.map_err(|err| err.to_string())?;
        serde_json::to_string(&reply).map_err(|err| err.to_string())
    }

    async fn ext_http(
        &mut self,
        target_bundle: String,
        target_module: String,
        method: String,
        path: String,
        query: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> Result<(u16, Vec<u8>), String> {
        let target = Self::target_address(&target_bundle, &target_module)?;
        let caller = self.authorize(&target, "ext_http")?;
        let started = Instant::now();
        let reply = self
            .services
            .client
            .ext_http(
                &caller,
                &target,
                ScopedHttpRequest {
                    method,
                    path,
                    query,
                    headers: Vec::new(),
                    body,
                },
            )
            .await;
        self.record_host_wait(started);
        let reply = reply.map_err(|err| err.to_string())?;
        Ok((reply.status, reply.body))
    }

    async fn stream_open(
        &mut self,
        target_bundle: String,
        target_module: String,
        channel: String,
        filter_json: Option<String>,
    ) -> Result<u64, String> {
        let target = Self::target_address(&target_bundle, &target_module)?;
        let caller = self.authorize(&target, "module_stream")?;
        let clean_ch = channel.trim();
        if clean_ch.is_empty() {
            return Err("stream channel must not be empty".to_string());
        }
        let filter = match filter_json {
            Some(raw) if !raw.trim().is_empty() => {
                Some(serde_json::from_str::<Value>(&raw).map_err(|err| err.to_string())?)
            }
            _ => None,
        };
        let started = Instant::now();
        let sub = self
            .services
            .client
            .subscribe_module_stream(&caller, &target, clean_ch, filter)
            .await;
        self.record_host_wait(started);
        let mut sub = sub.map_err(|err| err.to_string())?;
        let sub_id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        let instance_id = self.instance_id;
        let tx = self.services.stream_tx.clone();
        let abort = tokio::spawn(async move {
            while let Some(ev) = sub.recv().await {
                if let Ok(payload_json) = serde_json::to_string(&ev.payload)
                    && tx
                        .send(StreamWake {
                            instance_id,
                            sub_id,
                            payload_json,
                        })
                        .is_err()
                {
                    break;
                }
            }
            sub.unsubscribe().await;
        })
        .abort_handle();
        self.active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sub_id, abort);
        Ok(sub_id)
    }

    async fn stream_close(&mut self, sub_id: u64) {
        if let Some(handle) = self
            .active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sub_id)
        {
            handle.abort();
        }
    }

    async fn storage_get(&mut self, key: String) -> Result<Option<String>, String> {
        self.check_storage()?;
        storage_get(
            self.services.client.paths(),
            &self.caller_bundle,
            &self.caller_module,
            &key,
        )
        .map_err(|err| err.to_string())
    }

    async fn storage_set(&mut self, key: String, value: String) -> Result<(), String> {
        self.check_storage()?;
        storage_set(
            self.services.client.paths(),
            &self.caller_bundle,
            &self.caller_module,
            &key,
            &value,
        )
        .map_err(|err| err.to_string())
    }

    async fn storage_remove(&mut self, key: String) -> Result<(), String> {
        self.check_storage()?;
        storage_remove(
            self.services.client.paths(),
            &self.caller_bundle,
            &self.caller_module,
            &key,
        )
        .map_err(|err| err.to_string())
    }

    async fn topic_get(&mut self, topic: String) -> Result<Option<String>, String> {
        check_topic_cap(
            &self.capabilities,
            &self.shared_context_topics,
            &topic,
            false,
        )?;
        Ok(self
            .services
            .topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&topic))
    }

    async fn topic_set(&mut self, topic: String, payload_json: String) -> Result<(), String> {
        check_topic_cap(
            &self.capabilities,
            &self.shared_context_topics,
            &topic,
            true,
        )?;
        let clean = topic.trim().to_string();
        self.services
            .topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(clean.clone(), payload_json.clone());
        self.pending_commands.push(RouterCommand::TopicUpdated {
            topic: clean,
            payload_json,
        });
        Ok(())
    }

    async fn navigate(
        &mut self,
        route_path: String,
        params_json: Option<String>,
    ) -> Result<(), String> {
        if route_path.trim().is_empty() {
            return Err("route_path must not be empty".to_string());
        }
        self.pending_commands.push(RouterCommand::Navigate {
            caller_bundle: self.caller_bundle.clone(),
            caller_module: self.caller_module.clone(),
            route_path,
            params_json,
        });
        Ok(())
    }

    async fn open_modal(
        &mut self,
        route_path: String,
        params_json: Option<String>,
    ) -> Result<(), String> {
        if route_path.trim().is_empty() {
            return Err("route_path must not be empty".to_string());
        }
        self.pending_commands.push(RouterCommand::OpenModal {
            caller_bundle: self.caller_bundle.clone(),
            caller_module: self.caller_module.clone(),
            route_path,
            params_json,
        });
        Ok(())
    }

    async fn close_modal(&mut self) -> Result<(), String> {
        self.pending_commands.push(RouterCommand::CloseModal);
        Ok(())
    }

    async fn go_back(&mut self) -> Result<(), String> {
        self.pending_commands.push(RouterCommand::GoBack);
        Ok(())
    }

    async fn toast(&mut self, level: WitLogLevel, msg: String) {
        self.pending_commands.push(RouterCommand::Toast {
            level: map_log_level(level),
            msg,
        });
    }

    async fn clipboard_write(&mut self, text: String) -> Result<(), String> {
        check_clipboard_cap(&self.capabilities, true)?;
        self.services.clipboard.write_text(&text)
    }

    async fn clipboard_read_text(&mut self) -> Result<Option<String>, String> {
        check_clipboard_cap(&self.capabilities, false)?;
        self.services.clipboard.read_text()
    }

    async fn clipboard_read_image(&mut self) -> Result<Option<Vec<u8>>, String> {
        check_clipboard_cap(&self.capabilities, false)?;
        self.services.clipboard.read_image()
    }

    async fn request_host_action(&mut self, action: WitHostAction) -> Result<(), String> {
        let mapped = match action {
            WitHostAction::OpenManager => HostAction::OpenManager,
            WitHostAction::Quit => HostAction::Quit,
        };
        self.pending_commands
            .push(RouterCommand::HostAction(mapped));
        Ok(())
    }
}
