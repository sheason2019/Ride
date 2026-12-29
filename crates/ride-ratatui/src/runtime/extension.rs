//! `ride:ratatui@0.1.2` WIT host extension, live route/command registry, `SurfaceSession`,
//! and [`RouteHandle`].

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use crate::types::{RouteSpec, UiEvent};
use ride_kernel::SyncedModule;
use ride_kernel::wasm::{HostExtension, HostState};
use tokio::sync::{mpsc, oneshot, watch};
use wasmtime::component::{Accessor, HasSelf, Linker, Resource, StreamReader};

use crate::engine::SurfaceDom;

use super::dom_host::HostSurface;
use super::extension_conv::{SurfaceStreamProducer, from_wit_route_spec};
use super::proxy::{HostServices, RouterCommand};

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "ratatui-host",
        with: {
            "ride:ratatui/dom.surface": crate::runtime::HostSurface,
            "ride:ratatui/dom.node": crate::runtime::HostNode,
        },
    });
}

use bindings::ride::ratatui::types as wit;

pub struct SurfaceSession {
    pub instance_id: u64,
    pub view_id: u64,
    pub dom: Mutex<SurfaceDom>,
    pub event_tx: Mutex<Option<mpsc::UnboundedSender<UiEvent>>>,
    pub event_rx: Mutex<Option<mpsc::UnboundedReceiver<UiEvent>>>,
    pub ack_queue: Mutex<VecDeque<oneshot::Sender<bool>>>,
    pub closed: AtomicBool,
    pub registry: Arc<TuiRouteRegistry>,
}

impl SurfaceSession {
    fn new(instance_id: u64, view_id: u64, registry: Arc<TuiRouteRegistry>) -> Arc<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            instance_id,
            view_id,
            dom: Mutex::new(SurfaceDom::new()),
            event_tx: Mutex::new(Some(tx)),
            event_rx: Mutex::new(Some(rx)),
            ack_queue: Mutex::new(VecDeque::new()),
            closed: AtomicBool::new(false),
            registry,
        })
    }

    pub fn finish_ack(&self, handled: bool) {
        if let Some(tx) = self
            .ack_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
        {
            let _ = tx.send(handled);
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        *self.event_tx.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.ack_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

#[derive(Clone)]
pub struct RegisteredRouteEntry {
    pub instance_id: u64,
    pub id: String,
    pub spec: RouteSpec,
    pub tx: mpsc::UnboundedSender<Arc<SurfaceSession>>,
}

#[derive(Default)]
struct RegistryInner {
    instances: HashMap<u64, String>,
    routes: Vec<RegisteredRouteEntry>,
    view_sessions: HashMap<u64, (u64, Weak<SurfaceSession>)>,
    pending_cmds: HashMap<u64, Vec<RouterCommand>>,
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

    pub(crate) fn alloc_instance(&self, module_id: String) -> u64 {
        let id = self.next_instance_id.fetch_add(1, Ordering::Relaxed);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .instances
            .insert(id, module_id);
        id
    }

    fn remove_instance(&self, instance_id: u64) {
        let mut to_close = Vec::new();
        let changed = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.instances.remove(&instance_id);
            let before_r = guard.routes.len();
            guard.routes.retain(|r| r.instance_id != instance_id);
            let dropped_views: Vec<u64> = guard
                .view_sessions
                .iter()
                .filter_map(|(vid, (iid, _))| (*iid == instance_id).then_some(*vid))
                .collect();
            for vid in dropped_views {
                if let Some((_, weak)) = guard.view_sessions.remove(&vid) {
                    to_close.push(weak);
                }
                guard.pending_cmds.remove(&vid);
            }
            guard.routes.len() != before_r
        };
        for weak in to_close {
            if let Some(sess) = weak.upgrade() {
                sess.close();
            }
        }
        if changed {
            self.bump();
        }
    }

    pub(crate) fn register_route(
        &self,
        instance_id: u64,
        spec: RouteSpec,
        tx: mpsc::UnboundedSender<Arc<SurfaceSession>>,
    ) -> Result<(), String> {
        if !spec.path.starts_with('/') || spec.path.contains("..") {
            return Err(format!("invalid tui route path `{}`", spec.path));
        }
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard
                .instances
                .get(&instance_id)
                .cloned()
                .ok_or_else(|| "module instance is no longer active".to_string())?;
            guard
                .routes
                .retain(|r| !(r.instance_id == instance_id && r.spec.path == spec.path));
            guard.routes.push(RegisteredRouteEntry {
                instance_id,
                id,
                spec,
                tx,
            });
        }
        self.bump();
        Ok(())
    }

    pub fn snapshot_routes(&self) -> Vec<RegisteredRouteEntry> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut latest: HashMap<(&str, &str), &RegisteredRouteEntry> = HashMap::new();
        for entry in &guard.routes {
            let key = (entry.id.as_str(), entry.spec.path.as_str());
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
                .then_with(|| a.id.cmp(&b.id))
                .then_with(|| a.spec.path.cmp(&b.spec.path))
        });
        out
    }

    pub fn count_tui_modules(&self, synced: &[SyncedModule]) -> usize {
        let routes = self.snapshot_routes();
        let mut seen = std::collections::HashSet::new();
        for r in &routes {
            if synced.iter().any(|m| m.id == r.id) {
                seen.insert(r.id.as_str());
            }
        }
        seen.len()
    }

    pub fn mount_view(self: &Arc<Self>, entry: &RegisteredRouteEntry) -> RouteHandle {
        let view_id = self.next_view_id.fetch_add(1, Ordering::Relaxed);
        let session = SurfaceSession::new(entry.instance_id, view_id, Arc::clone(self));
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .view_sessions
            .insert(view_id, (entry.instance_id, Arc::downgrade(&session)));
        let send_ok = entry.tx.send(Arc::clone(&session)).is_ok();
        if !send_ok {
            session.close();
        }
        RouteHandle { session }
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
}

pub struct InFlightAck {
    pub rx: oneshot::Receiver<bool>,
    pub deadline: tokio::time::Instant,
}

pub enum DispatchOutcome {
    Ready {
        handled: bool,
        cmds: Vec<RouterCommand>,
    },
    Pending(InFlightAck),
    Faulted(String),
}

pub(crate) fn fast_ack_budget(timeout: Duration) -> Duration {
    const MAX_FAST_BUDGET: Duration = Duration::from_millis(40);
    if timeout < Duration::from_secs(1) {
        timeout
    } else {
        MAX_FAST_BUDGET
    }
}

pub struct RouteHandle {
    pub session: Arc<SurfaceSession>,
}

impl RouteHandle {
    pub fn view_id(&self) -> u64 {
        self.session.view_id
    }

    pub fn is_closed(&self) -> bool {
        self.session.closed.load(Ordering::Acquire)
    }

    pub fn is_capturing_text(&self) -> bool {
        self.session
            .dom
            .lock()
            .map(|d| d.is_input_focused())
            .unwrap_or(false)
    }

    pub fn has_non_empty_focused_input(&self) -> bool {
        self.session
            .dom
            .lock()
            .map(|d| d.has_non_empty_focused_input())
            .unwrap_or(false)
    }

    pub async fn dispatch_event(&self, ev: UiEvent, fast_budget: Duration) -> DispatchOutcome {
        if self.is_closed() {
            return DispatchOutcome::Faulted("TUI surface closed".into());
        }
        let (tx, mut rx) = oneshot::channel();
        self.session
            .ack_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(tx);
        let sent = self
            .session
            .event_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|ch| ch.send(ev).is_ok());
        if !sent {
            self.session
                .ack_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_back();
            return DispatchOutcome::Faulted("TUI surface event stream closed".into());
        }
        let timeout = self.session.registry.call_timeout();
        let now = tokio::time::Instant::now();
        let deadline = now + timeout;
        let fast_deadline = (now + fast_budget).min(deadline);
        tokio::select! {
            biased;
            res = &mut rx => match res {
                Ok(handled) => DispatchOutcome::Ready {
                    handled,
                    cmds: self.session.registry.take_commands(self.session.view_id),
                },
                Err(_) => DispatchOutcome::Faulted(
                    "TUI view instance terminated while handling event".into(),
                ),
            },
            _ = tokio::time::sleep_until(deadline) => {
                self.session.close();
                DispatchOutcome::Faulted(format!("TUI handle_event timed out after {timeout:?}"))
            }
            _ = tokio::time::sleep_until(fast_deadline) => {
                DispatchOutcome::Pending(InFlightAck { rx, deadline })
            }
        }
    }
}

impl Drop for RouteHandle {
    fn drop(&mut self) {
        let vid = self.session.view_id;
        self.session.close();
        let mut guard = self
            .session
            .registry
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.view_sessions.remove(&vid);
        guard.pending_cmds.remove(&vid);
    }
}

pub fn create_tui_extension() -> (Arc<TuiRouteRegistry>, Arc<dyn HostExtension>) {
    let registry = Arc::new(TuiRouteRegistry::new());
    let ext = Arc::new(TuiHostExtension::new(Arc::clone(&registry)));
    (registry, ext)
}

struct TuiScopeState {
    registry: Arc<TuiRouteRegistry>,
    instance_id: u64,
}

impl Drop for TuiScopeState {
    fn drop(&mut self) {
        self.registry.remove_instance(self.instance_id);
    }
}

pub struct TuiHostExtension {
    registry: Arc<TuiRouteRegistry>,
}

impl TuiHostExtension {
    pub fn new(registry: Arc<TuiRouteRegistry>) -> Self {
        Self { registry }
    }
}

impl HostExtension for TuiHostExtension {
    fn name(&self) -> &str {
        "ride:ratatui@0.1.2"
    }

    fn on_store_init(&self, state: &mut HostState) {
        let id = state.module_manifest().id.clone();
        let instance_id = self.registry.alloc_instance(id);
        state.insert_extension_state(TuiScopeState {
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
    ) -> Result<StreamReader<Resource<HostSurface>>, String> {
        let (registry, instance_id) = accessor.with(|mut access| {
            access
                .get()
                .extension_state::<TuiScopeState>()
                .map(|s| (Arc::clone(&s.registry), s.instance_id))
                .ok_or_else(|| "ride:ratatui@0.1.2 state not initialized".to_string())
        })?;
        let (tx, rx) = mpsc::unbounded_channel();
        registry.register_route(instance_id, from_wit_route_spec(spec), tx)?;
        let producer = SurfaceStreamProducer { rx, peeked: None };
        accessor
            .with(|mut access| StreamReader::new(&mut access, producer))
            .map_err(|err| err.to_string())
    }
}

fn scope_of(state: &HostState) -> Result<(Arc<TuiRouteRegistry>, u64), String> {
    state
        .extension_state::<TuiScopeState>()
        .map(|s| (Arc::clone(&s.registry), s.instance_id))
        .ok_or_else(|| "ride:ratatui@0.1.2 state not initialized".to_string())
}

fn services_of(registry: &TuiRouteRegistry) -> Result<Arc<HostServices>, String> {
    registry
        .services()
        .ok_or_else(|| "TUI host services are not attached".to_string())
}

impl bindings::ride::ratatui::host::Host for HostState {
    fn register_command(
        &mut self,
        wit::CommandSpec { .. }: wit::CommandSpec,
    ) -> Result<(), String> {
        scope_of(self).map(|_| ())
    }

    fn log(&mut self, level: wit::LogLevel, msg: String) {
        let tag = match level {
            wit::LogLevel::Warn => "warn",
            wit::LogLevel::Error => "error",
            wit::LogLevel::Debug | wit::LogLevel::Info => return,
        };
        eprintln!("[ride-guest:{tag}] {msg}");
    }

    fn clipboard_write(&mut self, text: String) -> Result<(), String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        services.clipboard_write(self.bus(), &self.module_manifest().id, &text)
    }

    fn clipboard_read_text(&mut self) -> Result<Option<String>, String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        services.clipboard_read_text(self.bus(), &self.module_manifest().id)
    }

    fn clipboard_read_image(&mut self) -> Result<Option<Vec<u8>>, String> {
        let (registry, _) = scope_of(self)?;
        let services = services_of(&registry)?;
        services.clipboard_read_image(self.bus(), &self.module_manifest().id)
    }
}
