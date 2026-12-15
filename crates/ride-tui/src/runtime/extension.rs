//! `ride:ratatui@0.2.0` WIT host extension, live route/command registry, and `RouteHandle`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use ride_client::SyncedModule;
use ride_kernel::wasm::{HostExtension, HostState};
use ride_tui_sdk::types::{CommandSpec, FramePatch, HostAction, LogLevel, RouteSpec, TuiEvent};
use tokio::sync::{mpsc, oneshot, watch};
use wasmtime::component::{Accessor, HasSelf, Linker, StreamReader};

use super::extension_conv::{
    ViewMessageProducer, from_wit_command_spec, from_wit_patch, from_wit_route_spec, to_wit_event,
};
use super::proxy::{HostServices, RouterCommand, check_topic_cap};

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "../ride-tui-sdk/wit",
        world: "ratatui-host",
    });
}

use bindings::ride::ratatui::types as wit;

#[derive(Clone)]
pub struct RegisteredRouteEntry {
    pub instance_id: u64,
    pub bundle: String,
    pub module: String,
    pub spec: RouteSpec,
    pub tx: mpsc::UnboundedSender<wit::ViewMessage>,
}

#[derive(Clone)]
pub struct RegisteredCommandEntry {
    pub instance_id: u64,
    pub bundle: String,
    pub module: String,
    pub spec: CommandSpec,
}

#[derive(Default)]
struct RegistryInner {
    instances: HashMap<u64, (String, String)>,
    routes: Vec<RegisteredRouteEntry>,
    commands: Vec<RegisteredCommandEntry>,
    topics_by_instance: HashMap<u64, Vec<String>>,
    view_instances: HashMap<u64, u64>,
    pending_events: HashMap<u64, oneshot::Sender<Result<bool, String>>>,
    pending_frames: HashMap<u64, oneshot::Sender<Result<FramePatch, String>>>,
    pending_cmds: HashMap<u64, Vec<RouterCommand>>,
    view_streams: HashMap<u64, Vec<u64>>,
}

pub struct TuiRouteRegistry {
    next_instance_id: AtomicU64,
    next_view_id: AtomicU64,
    inner: Mutex<RegistryInner>,
    gen_tx: watch::Sender<u64>,
    services: RwLock<Option<Arc<HostServices>>>,
    call_timeout: Mutex<Duration>,
}

impl Default for TuiRouteRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl TuiRouteRegistry {
    pub fn new() -> Self {
        let (gen_tx, _) = watch::channel(0u64);
        Self {
            next_instance_id: AtomicU64::new(1),
            next_view_id: AtomicU64::new(1),
            inner: Mutex::new(RegistryInner::default()),
            gen_tx,
            services: RwLock::new(None),
            call_timeout: Mutex::new(Duration::from_secs(10)),
        }
    }

    pub fn set_call_timeout(&self, timeout: Duration) {
        *self.call_timeout.lock().unwrap_or_else(|e| e.into_inner()) = timeout;
    }

    pub fn call_timeout(&self) -> Duration {
        *self.call_timeout.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn attach_services(&self, services: Arc<HostServices>) {
        *self.services.write().unwrap_or_else(|e| e.into_inner()) = Some(services);
    }

    pub fn services(&self) -> Option<Arc<HostServices>> {
        self.services
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn watch(&self) -> watch::Receiver<u64> {
        self.gen_tx.subscribe()
    }

    fn bump(&self) {
        self.gen_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    fn alloc_instance(&self, bundle: String, module: String) -> u64 {
        let id = self.next_instance_id.fetch_add(1, Ordering::Relaxed);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .instances
            .insert(id, (bundle, module));
        id
    }

    fn remove_instance(&self, instance_id: u64) {
        let changed = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.instances.remove(&instance_id);
            let before_r = guard.routes.len();
            let before_c = guard.commands.len();
            guard.routes.retain(|r| r.instance_id != instance_id);
            guard.commands.retain(|c| c.instance_id != instance_id);
            guard.topics_by_instance.remove(&instance_id);
            let dropped_views: Vec<u64> = guard
                .view_instances
                .iter()
                .filter_map(|(vid, iid)| (*iid == instance_id).then_some(*vid))
                .collect();
            for vid in dropped_views {
                guard.view_instances.remove(&vid);
                guard.pending_events.remove(&vid);
                guard.pending_frames.remove(&vid);
            }
            guard.routes.len() != before_r || guard.commands.len() != before_c
        };
        if changed {
            self.bump();
        }
    }

    fn register_route(
        &self,
        instance_id: u64,
        spec: RouteSpec,
        tx: mpsc::UnboundedSender<wit::ViewMessage>,
    ) -> Result<(), String> {
        if !spec.path.starts_with('/') || spec.path.contains("..") {
            return Err(format!("invalid ratatui route path `{}`", spec.path));
        }
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let (bundle, module) = guard
                .instances
                .get(&instance_id)
                .cloned()
                .ok_or_else(|| "module instance is no longer active".to_string())?;
            guard
                .routes
                .retain(|r| !(r.instance_id == instance_id && r.spec.path == spec.path));
            guard.routes.push(RegisteredRouteEntry {
                instance_id,
                bundle,
                module,
                spec,
                tx,
            });
        }
        self.bump();
        Ok(())
    }

    fn register_command(&self, instance_id: u64, spec: CommandSpec) -> Result<(), String> {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let (bundle, module) = guard
                .instances
                .get(&instance_id)
                .cloned()
                .ok_or_else(|| "module instance is no longer active".to_string())?;
            guard
                .commands
                .retain(|c| !(c.instance_id == instance_id && c.spec.id == spec.id));
            guard.commands.push(RegisteredCommandEntry {
                instance_id,
                bundle,
                module,
                spec,
            });
        }
        self.bump();
        Ok(())
    }

    fn register_topics(&self, instance_id: u64, topics: Vec<String>) -> Result<(), String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.instances.contains_key(&instance_id) {
            return Err("module instance is no longer active".to_string());
        }
        guard.topics_by_instance.insert(instance_id, topics);
        Ok(())
    }

    pub fn snapshot_routes(&self) -> Vec<RegisteredRouteEntry> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut latest: HashMap<(&str, &str, &str), &RegisteredRouteEntry> = HashMap::new();
        for entry in &guard.routes {
            let key = (
                entry.bundle.as_str(),
                entry.module.as_str(),
                entry.spec.path.as_str(),
            );
            match latest.get(&key) {
                Some(prev) if prev.instance_id >= entry.instance_id => {}
                _ => {
                    latest.insert(key, entry);
                }
            }
        }
        let mut out: Vec<RegisteredRouteEntry> = latest.into_values().cloned().collect();
        out.sort_by(|a, b| {
            a.spec
                .order
                .cmp(&b.spec.order)
                .then_with(|| a.bundle.cmp(&b.bundle))
                .then_with(|| a.module.cmp(&b.module))
                .then_with(|| a.spec.path.cmp(&b.spec.path))
        });
        out
    }

    pub fn snapshot_commands(&self) -> Vec<RegisteredCommandEntry> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut latest: HashMap<(&str, &str, &str), &RegisteredCommandEntry> = HashMap::new();
        for entry in &guard.commands {
            let key = (
                entry.bundle.as_str(),
                entry.module.as_str(),
                entry.spec.id.as_str(),
            );
            match latest.get(&key) {
                Some(prev) if prev.instance_id >= entry.instance_id => {}
                _ => {
                    latest.insert(key, entry);
                }
            }
        }
        let mut out: Vec<RegisteredCommandEntry> = latest.into_values().cloned().collect();
        out.sort_by(|a, b| a.spec.label.cmp(&b.spec.label));
        out
    }

    pub fn topics_for_instance(&self, instance_id: u64) -> Vec<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .topics_by_instance
            .get(&instance_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn count_tui_modules_by_bundle(
        &self,
        synced: &[SyncedModule],
    ) -> (usize, HashMap<String, usize>) {
        let routes = self.snapshot_routes();
        let mut seen: HashMap<(&str, &str), ()> = HashMap::new();
        let mut counts: HashMap<String, usize> = HashMap::new();
        for r in &routes {
            if !synced
                .iter()
                .any(|m| m.bundle == r.bundle && m.module == r.module)
            {
                continue;
            }
            if seen
                .insert((r.bundle.as_str(), r.module.as_str()), ())
                .is_none()
            {
                *counts.entry(r.bundle.clone()).or_insert(0) += 1;
            }
        }
        (seen.len(), counts)
    }

    pub fn mount_view(self: &Arc<Self>, entry: &RegisteredRouteEntry) -> RouteHandle {
        let view_id = self.next_view_id.fetch_add(1, Ordering::Relaxed);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .view_instances
            .insert(view_id, entry.instance_id);
        RouteHandle {
            instance_id: entry.instance_id,
            view_id,
            tx: entry.tx.clone(),
            registry: Arc::clone(self),
        }
    }

    pub fn push_command(&self, view_id: u64, cmd: RouterCommand) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_cmds
            .entry(view_id)
            .or_default()
            .push(cmd);
    }

    pub fn take_commands(&self, view_id: u64) -> Vec<RouterCommand> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = guard.pending_cmds.remove(&view_id).unwrap_or_default();
        if view_id != 0
            && let Some(extra) = guard.pending_cmds.remove(&0)
        {
            out.extend(extra);
        }
        out
    }

    pub fn take_global_commands(&self) -> Vec<RouterCommand> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_cmds
            .remove(&0)
            .unwrap_or_default()
    }

    fn record_stream(&self, view_id: u64, sub_id: u64) {
        if view_id == 0 {
            return;
        }
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .view_streams
            .entry(view_id)
            .or_default()
            .push(sub_id);
    }

    fn finish_event(&self, view_id: u64, res: Result<bool, String>) {
        if let Some(tx) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_events
            .remove(&view_id)
        {
            let _ = tx.send(res);
        }
    }

    fn finish_frame(&self, view_id: u64, res: Result<FramePatch, String>) {
        if let Some(tx) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_frames
            .remove(&view_id)
        {
            let _ = tx.send(res);
        }
    }
}

pub struct RouteHandle {
    pub instance_id: u64,
    pub view_id: u64,
    tx: mpsc::UnboundedSender<wit::ViewMessage>,
    registry: Arc<TuiRouteRegistry>,
}

impl RouteHandle {
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    pub async fn handle_event(&self, ev: TuiEvent) -> Result<(bool, Vec<RouterCommand>), String> {
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self
                .registry
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.pending_events.insert(self.view_id, tx);
        }
        if self
            .tx
            .send(wit::ViewMessage::Event(wit::EventRequest {
                view_id: self.view_id,
                event: to_wit_event(ev),
            }))
            .is_err()
        {
            self.registry
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_events
                .remove(&self.view_id);
            return Err("TUI route stream closed".into());
        }
        let timeout = self.registry.call_timeout();
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => {
                let handled = res?;
                Ok((handled, self.registry.take_commands(self.view_id)))
            }
            Ok(Err(_)) => Err("TUI view instance terminated while handling event".into()),
            Err(_) => {
                self.registry
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_events
                    .remove(&self.view_id);
                Err(format!("TUI handle_event timed out after {timeout:?}"))
            }
        }
    }

    pub async fn render_frame(
        &self,
        width: u16,
        height: u16,
        force_full: bool,
    ) -> Result<(FramePatch, Vec<RouterCommand>), String> {
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self
                .registry
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.pending_frames.insert(self.view_id, tx);
        }
        if self
            .tx
            .send(wit::ViewMessage::Render(wit::RenderRequest {
                view_id: self.view_id,
                width,
                height,
                force_full,
            }))
            .is_err()
        {
            self.registry
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_frames
                .remove(&self.view_id);
            return Err("TUI route stream closed".into());
        }
        let timeout = self.registry.call_timeout();
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => {
                let patch = res?;
                Ok((patch, self.registry.take_commands(self.view_id)))
            }
            Ok(Err(_)) => Err("TUI view instance terminated while rendering".into()),
            Err(_) => {
                self.registry
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_frames
                    .remove(&self.view_id);
                Err(format!("TUI render_frame timed out after {timeout:?}"))
            }
        }
    }
}

impl Drop for RouteHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(wit::ViewMessage::Close(self.view_id));
        let streams = {
            let mut guard = self
                .registry
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.view_instances.remove(&self.view_id);
            guard.pending_events.remove(&self.view_id);
            guard.pending_frames.remove(&self.view_id);
            guard.pending_cmds.remove(&self.view_id);
            guard.view_streams.remove(&self.view_id).unwrap_or_default()
        };
        if let Some(services) = self.registry.services() {
            for sub_id in streams {
                services.stream_close(sub_id);
            }
        }
    }
}

pub fn create_tui_extension() -> (Arc<TuiRouteRegistry>, Arc<dyn HostExtension>) {
    let registry = Arc::new(TuiRouteRegistry::new());
    let ext = Arc::new(RatatuiHostExtension::new(Arc::clone(&registry)));
    (registry, ext)
}

struct RatatuiScopeState {
    registry: Arc<TuiRouteRegistry>,
    instance_id: u64,
}

impl Drop for RatatuiScopeState {
    fn drop(&mut self) {
        self.registry.remove_instance(self.instance_id);
    }
}

pub struct RatatuiHostExtension {
    registry: Arc<TuiRouteRegistry>,
}

impl RatatuiHostExtension {
    pub fn new(registry: Arc<TuiRouteRegistry>) -> Self {
        Self { registry }
    }
}

impl HostExtension for RatatuiHostExtension {
    fn name(&self) -> &str {
        "ride:ratatui@0.2.0"
    }

    fn on_store_init(&self, state: &mut HostState) {
        let bundle = state.bundle_context().bundle_name.clone();
        let module = state.module_manifest().name.clone();
        let instance_id = self.registry.alloc_instance(bundle, module);
        state.insert_extension_state(RatatuiScopeState {
            registry: Arc::clone(&self.registry),
            instance_id,
        });
    }

    fn add_to_linker(&self, linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
        bindings::RatatuiHost::add_to_linker::<HostState, HasSelf<HostState>>(linker, |s| s)
    }
}

impl bindings::ride::ratatui::types::Host for HostState {}

impl bindings::ride::ratatui::host::HostWithStore<HostState> for HasSelf<HostState> {
    async fn register_route(
        accessor: &Accessor<HostState, Self>,
        spec: wit::RouteSpec,
    ) -> Result<StreamReader<wit::ViewMessage>, String> {
        let (registry, instance_id) = accessor.with(|mut access| {
            access
                .get()
                .extension_state::<RatatuiScopeState>()
                .map(|s| (Arc::clone(&s.registry), s.instance_id))
                .ok_or_else(|| "ride:ratatui@0.2.0 state not initialized".to_string())
        })?;
        let (tx, rx) = mpsc::unbounded_channel();
        registry.register_route(instance_id, from_wit_route_spec(spec), tx)?;
        let producer = ViewMessageProducer { rx, peeked: None };
        accessor
            .with(|mut access| StreamReader::new(&mut access, producer))
            .map_err(|err| err.to_string())
    }
}

fn scope_of(state: &HostState) -> Result<(Arc<TuiRouteRegistry>, u64), String> {
    state
        .extension_state::<RatatuiScopeState>()
        .map(|s| (Arc::clone(&s.registry), s.instance_id))
        .ok_or_else(|| "ride:ratatui@0.2.0 state not initialized".to_string())
}

fn services_of(registry: &TuiRouteRegistry) -> Result<Arc<HostServices>, String> {
    registry
        .services()
        .ok_or_else(|| "TUI host services are not attached".to_string())
}

impl bindings::ride::ratatui::host::Host for HostState {
    fn register_command(&mut self, spec: wit::CommandSpec) -> Result<(), String> {
        let (registry, instance_id) = scope_of(self)?;
        registry.register_command(instance_id, from_wit_command_spec(spec))
    }

    fn register_topics(&mut self, topics: Vec<String>) -> Result<(), String> {
        let (registry, instance_id) = scope_of(self)?;
        registry.register_topics(instance_id, topics)
    }

    fn reply_event(&mut self, view_id: u64, res: Result<bool, String>) {
        if let Ok((registry, _)) = scope_of(self) {
            registry.finish_event(view_id, res);
        }
    }

    fn reply_frame(&mut self, view_id: u64, res: Result<wit::FramePatch, String>) {
        if let Ok((registry, _)) = scope_of(self) {
            registry.finish_frame(view_id, res.map(from_wit_patch));
        }
    }

    fn log(&mut self, level: wit::LogLevel, msg: String) {
        let tag = match level {
            wit::LogLevel::Debug => "DEBUG",
            wit::LogLevel::Info => "INFO",
            wit::LogLevel::Warn => "WARN",
            wit::LogLevel::Error => "ERROR",
        };
        let _ = (tag, msg);
    }

    fn rpc_call(
        &mut self,
        target_bundle: String,
        target_module: String,
        channel: String,
        payload_json: String,
    ) -> Result<String, String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        services.rpc_call(
            self.bundle_context(),
            self.module_manifest(),
            &target_bundle,
            &target_module,
            &channel,
            &payload_json,
        )
    }

    fn ext_http(
        &mut self,
        target_bundle: String,
        target_module: String,
        method: String,
        path: String,
        query: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> Result<(u16, Vec<u8>), String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        let caller = ride_client::ModuleAddress::new(
            &self.bundle_context().bundle_name,
            &self.module_manifest().name,
        );
        let target = ride_client::ModuleAddress::new(target_bundle, target_module);
        services.ext_http(
            &caller,
            &target,
            ride_client::ScopedHttpRequest {
                method,
                path,
                query,
                headers: Vec::new(),
                body,
            },
        )
    }

    fn stream_open(
        &mut self,
        view_id: u64,
        target_bundle: String,
        target_module: String,
        channel: String,
        filter_json: Option<String>,
    ) -> Result<u64, String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        let caller = ride_client::ModuleAddress::new(
            &self.bundle_context().bundle_name,
            &self.module_manifest().name,
        );
        let target = ride_client::ModuleAddress::new(target_bundle, target_module);
        let sub_id =
            services.stream_open(view_id, &caller, &target, &channel, filter_json.as_deref())?;
        registry.record_stream(view_id, sub_id);
        Ok(sub_id)
    }

    fn stream_close(&mut self, _view_id: u64, sub_id: u64) {
        if let Ok((registry, _)) = scope_of(self)
            && let Some(services) = registry.services()
        {
            services.stream_close(sub_id);
        }
    }

    fn storage_get(&mut self, key: String) -> Result<Option<String>, String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        services.storage_get(self.bundle_context(), self.module_manifest(), &key)
    }

    fn storage_set(&mut self, key: String, value: String) -> Result<(), String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        services.storage_set(self.bundle_context(), self.module_manifest(), &key, &value)
    }

    fn storage_remove(&mut self, key: String) -> Result<(), String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        services.storage_remove(self.bundle_context(), self.module_manifest(), &key)
    }

    fn topic_get(&mut self, topic: String) -> Result<Option<String>, String> {
        let (registry, instance_id) = scope_of(self)?;
        let topics = registry.topics_for_instance(instance_id);
        check_topic_cap(&self.module_manifest().capabilities, &topics, &topic, false)?;
        let services = services_of(&registry)?;
        let val = services
            .topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&topic);
        Ok(val)
    }

    fn topic_set(
        &mut self,
        view_id: u64,
        topic: String,
        payload_json: String,
    ) -> Result<(), String> {
        let (registry, instance_id) = scope_of(self)?;
        let topics = registry.topics_for_instance(instance_id);
        check_topic_cap(&self.module_manifest().capabilities, &topics, &topic, true)?;
        let services = services_of(&registry)?;
        services
            .topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set(topic.clone(), payload_json.clone());
        registry.push_command(
            view_id,
            RouterCommand::TopicUpdated {
                topic,
                payload_json,
            },
        );
        Ok(())
    }

    fn navigate(
        &mut self,
        view_id: u64,
        route_path: String,
        params_json: Option<String>,
    ) -> Result<(), String> {
        let (registry, _) = scope_of(self)?;
        registry.push_command(
            view_id,
            RouterCommand::Navigate {
                caller_bundle: self.bundle_context().bundle_name.clone(),
                caller_module: self.module_manifest().name.clone(),
                route_path,
                params_json,
            },
        );
        Ok(())
    }

    fn open_modal(
        &mut self,
        view_id: u64,
        route_path: String,
        params_json: Option<String>,
    ) -> Result<(), String> {
        let (registry, _) = scope_of(self)?;
        registry.push_command(
            view_id,
            RouterCommand::OpenModal {
                caller_bundle: self.bundle_context().bundle_name.clone(),
                caller_module: self.module_manifest().name.clone(),
                route_path,
                params_json,
            },
        );
        Ok(())
    }

    fn close_modal(&mut self, view_id: u64) -> Result<(), String> {
        let (registry, _) = scope_of(self)?;
        registry.push_command(view_id, RouterCommand::CloseModal);
        Ok(())
    }

    fn go_back(&mut self, view_id: u64) -> Result<(), String> {
        let (registry, _) = scope_of(self)?;
        registry.push_command(view_id, RouterCommand::GoBack);
        Ok(())
    }

    fn toast(&mut self, view_id: u64, level: wit::LogLevel, msg: String) {
        if let Ok((registry, _)) = scope_of(self) {
            let lvl = match level {
                wit::LogLevel::Debug => LogLevel::Debug,
                wit::LogLevel::Info => LogLevel::Info,
                wit::LogLevel::Warn => LogLevel::Warn,
                wit::LogLevel::Error => LogLevel::Error,
            };
            registry.push_command(view_id, RouterCommand::Toast { level: lvl, msg });
        }
    }

    fn clipboard_write(&mut self, text: String) -> Result<(), String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        services.clipboard_write(self.module_manifest(), &text)
    }

    fn clipboard_read_text(&mut self) -> Result<Option<String>, String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        services.clipboard_read_text(self.module_manifest())
    }

    fn clipboard_read_image(&mut self) -> Result<Option<Vec<u8>>, String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        services.clipboard_read_image(self.module_manifest())
    }

    fn request_host_action(&mut self, view_id: u64, action: wit::HostAction) -> Result<(), String> {
        let (registry, _) = scope_of(self)?;
        let mapped = match action {
            wit::HostAction::OpenManager => HostAction::OpenManager,
            wit::HostAction::Quit => HostAction::Quit,
        };
        registry.push_command(view_id, RouterCommand::HostAction(mapped));
        Ok(())
    }
}
