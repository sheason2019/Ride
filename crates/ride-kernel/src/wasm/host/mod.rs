//! The Wasmtime 52 WASIp3 Component Model host: the `ride-module` bindgen
//! world, the per-store `HostState` with typed host extension slots, and the
//! WASIp3 stream bus implementation (`delivery`, `request`/`gather`/`publish`, `module-context`).

use super::*;
use std::any::{Any, TypeId};
use std::pin::Pin;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use tokio::sync::mpsc;
use wasmtime::component::{
    Accessor, Component, Destination, HasSelf, Instance, Linker, Resource, ResourceTable, Source,
    StreamConsumer, StreamProducer, StreamReader, StreamResult,
};
use wasmtime::{Config, Engine, Store, StoreContextMut};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

mod actor;
mod bus_host;
mod fs_gate;
pub(crate) mod process_stats;
pub(crate) mod resource_log;
mod runtime;
mod stream;
mod sys_env;
pub(crate) mod telemetry;

pub use actor::WasmModule;
pub(crate) use actor::drop_zenoh_safe;
use bindings::ride::kernel::{process, sys};
pub use process_stats::{ProcessResourceStats, sample_process_stats, sample_self_process_stats};
pub use resource_log::{
    RESOURCE_LOG_INTERVAL, RESOURCE_LOG_RETENTION_MS, ResourceLogEntry, ResourceLogStore,
    ShellProcessOverlay,
};
pub use runtime::WasmRuntime;
#[cfg(test)]
pub(crate) use runtime::cwasm_file_prefix;
pub(crate) use stream::TypedProducer;
pub use stream::pipe_stream;
use stream::{DeliveryResponder, DeliveryStreamProducer, PendingDelivery, SubCleanupGuard};
pub use telemetry::{
    ClusterResourceSnapshot, ModuleResourceStats, ModuleTelemetry, NodeResourceSnapshot,
};
use telemetry::{PollTimedFuture, TrackedResourceLimiter};

pub(super) type SubMap = HashMap<String, Vec<(u64, mpsc::UnboundedSender<PendingDelivery>)>>;
static NEXT_SUB_ID: AtomicU64 = AtomicU64::new(1);
pub(super) static NEXT_TRACE_ID: AtomicU64 = AtomicU64::new(1);

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "ride-module",
        exports: { default: async },
        additional_derives: [
            PartialEq,
            serde::Serialize,
            serde::Deserialize,
        ],
        with: {
            "ride:kernel/bus.delivery": crate::wasm::host::HostDelivery,
            "ride:kernel/bus.liveliness-token": crate::wasm::host::HostLivelinessToken,
            "ride:kernel/bus.module-context": crate::wasm::host::HostModuleContext,
        },
    });
}

/// Counts one active delivery resource so drains observe in-flight calls.
pub struct ActiveDeliveryGuard {
    active: Arc<AtomicUsize>,
    retired: Arc<tokio::sync::Notify>,
    draining: Arc<AtomicBool>,
}

impl ActiveDeliveryGuard {
    pub(super) fn enter(
        active: &Arc<AtomicUsize>,
        retired: &Arc<tokio::sync::Notify>,
        draining: &Arc<AtomicBool>,
    ) -> Self {
        active.fetch_add(1, Ordering::SeqCst);
        Self {
            active: Arc::clone(active),
            retired: Arc::clone(retired),
            draining: Arc::clone(draining),
        }
    }
}

impl Drop for ActiveDeliveryGuard {
    fn drop(&mut self) {
        if self.active.fetch_sub(1, Ordering::SeqCst) == 1 && self.draining.load(Ordering::SeqCst) {
            self.retired.notify_waiters();
        }
    }
}

/// Backing host resource for `ride:kernel/bus.delivery`.
pub struct HostDelivery {
    pub(super) trace_id: u64,
    meta: DeliveryMeta,
    payload: Vec<u8>,
    responder: Option<DeliveryResponder>,
    _active: Option<ActiveDeliveryGuard>,
}

impl HostDelivery {
    fn resolve(&mut self, res: Result<Vec<u8>, String>) {
        if let Some(responder) = self.responder.take() {
            match responder {
                DeliveryResponder::Unary(tx) => {
                    let _ = tx.send(res);
                }
                DeliveryResponder::Stream(tx) => match res {
                    Ok(bytes) => {
                        if !bytes.is_empty() {
                            let _ = tx.send(Ok(bytes));
                        }
                    }
                    Err(reason) => {
                        let _ = tx.send(Err(reason));
                    }
                },
            }
        }
        self._active = None;
    }
}

/// Backing host resource for `ride:kernel/bus.liveliness-token`.
pub struct HostLivelinessToken {
    token: Option<zenoh::liveliness::LivelinessToken>,
}

impl Drop for HostLivelinessToken {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            drop_zenoh_safe(token);
        }
    }
}

/// Shared lifecycle state wired between `WasmModule` and the store's `module-context`.
pub struct ActorChannels {
    pub(super) staged_subs: std::sync::Mutex<SubMap>,
    pub(super) active_subs: Arc<RwLock<SubMap>>,
    pub(super) ready_done: Arc<AtomicBool>,
    pub(super) startup_tx:
        std::sync::Mutex<Option<tokio::sync::oneshot::Sender<Result<(), String>>>>,
    pub(super) teardown_flag: Arc<AtomicBool>,
    pub(super) teardown_notify: Arc<tokio::sync::Notify>,
    pub(super) active_deliveries: Arc<AtomicUsize>,
    pub(super) retired: Arc<tokio::sync::Notify>,
    pub(super) draining: Arc<AtomicBool>,
    pub(super) telemetry: Arc<ModuleTelemetry>,
}

/// Backing host resource for `ride:kernel/bus.module-context`.
pub struct HostModuleContext {
    channels: Arc<ActorChannels>,
}

pub struct HostState {
    bus: Bus,
    wasi: WasiCtx,
    http_ctx: wasmtime_wasi_http::WasiHttpCtx,
    http_hooks: RideHttpHooks,
    module_ctx: ModuleContext,
    module_manifest: ModuleManifest,
    extension_names: Vec<String>,
    channels: Arc<ActorChannels>,
    ext_state: HashMap<TypeId, Box<dyn Any + Send>>,
    pub(super) active_traces: HashMap<u64, Vec<ModuleKey>>,
    pub(super) host_fds: std::collections::HashSet<u32>,
    pub(super) once_allowed_fds: std::collections::HashMap<u32, (Option<u64>, std::time::Instant)>,
    pub(super) once_fs_traces: std::collections::HashSet<u64>,
    pub(super) telemetry: Arc<ModuleTelemetry>,
    limits: TrackedResourceLimiter,
    table: ResourceTable,
}

impl HostState {
    pub fn bus(&self) -> &Bus {
        &self.bus
    }

    pub fn module_manifest(&self) -> &ModuleManifest {
        &self.module_manifest
    }

    pub fn table(&self) -> &ResourceTable {
        &self.table
    }

    pub fn table_mut(&mut self) -> &mut ResourceTable {
        &mut self.table
    }

    pub fn insert_extension_state<T: Send + 'static>(&mut self, value: T) {
        self.ext_state.insert(TypeId::of::<T>(), Box::new(value));
    }

    pub fn extension_state<T: 'static>(&self) -> Option<&T> {
        self.ext_state
            .get(&TypeId::of::<T>())
            .and_then(|v| v.downcast_ref::<T>())
    }

    pub fn extension_state_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.ext_state
            .get_mut(&TypeId::of::<T>())
            .and_then(|v| v.downcast_mut::<T>())
    }

    fn caller_key(&self) -> ModuleKey {
        if !self.module_ctx.module_id.is_empty() {
            ModuleKey::new(&self.module_ctx.module_id)
        } else {
            ModuleKey::new(&self.module_manifest.id)
        }
    }

    /// Resolves the unforgeable call chain for an outbound Bus call from this
    /// module instance: uses explicit `trace_id` when valid, falls back to the
    /// sole active inbound delivery when unambiguous, and always appends `caller`.
    pub(super) fn resolve_call_chain(
        &self,
        trace_id: Option<u64>,
        caller: &ModuleKey,
    ) -> Vec<ModuleKey> {
        let mut chain = match trace_id {
            Some(id) => self.active_traces.get(&id).cloned().unwrap_or_default(),
            None if self.active_traces.len() == 1 => self
                .active_traces
                .values()
                .next()
                .cloned()
                .unwrap_or_default(),
            None => Vec::new(),
        };
        if chain.last() != Some(caller) {
            chain.push(caller.clone());
        }
        chain
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl wasmtime_wasi_http::WasiHttpView for HostState {
    fn http(&mut self) -> wasmtime_wasi_http::WasiHttpCtxView<'_> {
        wasmtime_wasi_http::WasiHttpCtxView {
            ctx: &mut self.http_ctx,
            table: &mut self.table,
            hooks: &mut self.http_hooks,
        }
    }
}

struct RideHttpHooks {
    telemetry: Arc<ModuleTelemetry>,
}

impl wasmtime_wasi_http::WasiHttpHooks for RideHttpHooks {
    fn send_request(
        &mut self,
        request: http::Request<wasmtime_wasi_http::WasiBody>,
        options: Option<wasmtime_wasi_http::RequestOptions>,
        fut: Box<dyn std::future::Future<Output = Result<(), wasmtime_wasi_http::Error>> + Send>,
    ) -> Box<
        dyn std::future::Future<
                Output = Result<
                    (
                        http::Response<wasmtime_wasi_http::WasiBody>,
                        Box<
                            dyn std::future::Future<Output = Result<(), wasmtime_wasi_http::Error>>
                                + Send,
                        >,
                    ),
                    wasmtime_wasi_http::Error,
                >,
            > + Send,
    > {
        let _ = fut;
        self.telemetry.record_http_out();
        Box::new(async move {
            use http_body_util::BodyExt;
            let sent = options.unwrap_or_default();
            let outer = sent
                .connect_timeout
                .unwrap_or(std::time::Duration::from_secs(30))
                .saturating_add(
                    sent.first_byte_timeout
                        .unwrap_or(std::time::Duration::from_secs(120)),
                );
            let sent = match tokio::time::timeout(
                outer,
                wasmtime_wasi_http::default_send_request(request, Some(sent)),
            )
            .await
            {
                Ok(sent) => sent,
                Err(_) => Err(wasmtime_wasi_http::Error::ConnectionTimeout),
            };
            sent.map(|(response, io)| {
                (
                    response.map(BodyExt::boxed_unsync),
                    Box::new(io)
                        as Box<
                            dyn std::future::Future<Output = Result<(), wasmtime_wasi_http::Error>>
                                + Send,
                        >,
                )
            })
        })
    }
}

impl HostState {
    fn new(
        bus: Bus,
        module_ctx: ModuleContext,
        module_manifest: ModuleManifest,
        extension_names: Vec<String>,
        channels: Arc<ActorChannels>,
    ) -> Self {
        let telemetry = Arc::clone(&channels.telemetry);
        let http_hooks = RideHttpHooks {
            telemetry: Arc::clone(&telemetry),
        };
        let store_limits = match module_ctx.role {
            NodeRole::Peer => wasmtime::StoreLimitsBuilder::new()
                .memory_size(48 * 1024 * 1024)
                .table_elements(20_000)
                .build(),
            NodeRole::Central => wasmtime::StoreLimits::default(),
        };
        let limits = TrackedResourceLimiter::new(store_limits, Arc::clone(&telemetry));
        let declares_host_fs =
            module_manifest.declares_external_channel(crate::foundation::VIRTUAL_HOST_FS);
        let mut builder = build_wasi_ctx(&module_ctx, declares_host_fs);
        Self {
            bus,
            wasi: builder.build(),
            http_ctx: wasmtime_wasi_http::WasiHttpCtx::new(),
            http_hooks,
            module_ctx,
            module_manifest,
            extension_names,
            channels,
            ext_state: HashMap::new(),
            active_traces: HashMap::new(),
            host_fds: std::collections::HashSet::new(),
            once_allowed_fds: std::collections::HashMap::new(),
            once_fs_traces: std::collections::HashSet::new(),
            telemetry,
            limits,
            table: ResourceTable::new(),
        }
    }
}

fn build_wasi_ctx(module_ctx: &ModuleContext, declares_host_fs: bool) -> WasiCtxBuilder {
    let mut builder = WasiCtxBuilder::new();
    builder
        .allow_blocking_current_thread(true)
        .stdout(std::io::stderr())
        .inherit_stderr();
    if let Err(err) = std::fs::create_dir_all(&module_ctx.sandbox_dir) {
        eprintln!(
            "warning: cannot create sandbox dir `{}`: {err}",
            module_ctx.sandbox_dir.display()
        );
    }
    let sandbox_dir = sys_env::canonical_dir(&module_ctx.sandbox_dir);
    if let Err(err) = builder.preopened_dir(&sandbox_dir, "/module", FsPerms::ReadWrite) {
        eprintln!(
            "warning: cannot preopen sandbox dir `{}` as `/module`: {err}",
            sandbox_dir.display()
        );
    }
    builder.env("RIDE_SANDBOX_DIR", "/module");
    if let Some(assets_dir) = &module_ctx.assets_dir
        && assets_dir.is_dir()
    {
        let canon_assets = sys_env::canonical_dir(assets_dir);
        if let Err(err) = builder.preopened_dir(&canon_assets, "/assets", FsPerms::ReadOnly) {
            eprintln!(
                "warning: cannot preopen assets dir `{}` as `/assets`: {err}",
                canon_assets.display()
            );
        } else {
            builder.env("RIDE_ASSETS_DIR", "/assets");
        }
    }
    if declares_host_fs {
        let ride_root = sys_env::canonical_dir(module_ctx.paths.root());
        let plan = mount_host_preopen(&mut builder, &ride_root);
        builder.env("RIDE_HOME", sys_env::guest_ride_home(&plan, &ride_root));
        let host_tmp = if cfg!(target_os = "android") {
            sys_env::canonical_dir(&std::env::temp_dir())
        } else {
            std::env::temp_dir()
        };
        builder.env("TMPDIR", sys_env::guest_tmp_dir(&plan, &host_tmp));
    } else {
        let _ = std::fs::create_dir_all(module_ctx.sandbox_dir.join("tmp"));
        builder.env("TMPDIR", "/module/tmp");
    }
    builder
}

fn mount_host_preopen(
    builder: &mut WasiCtxBuilder,
    ride_root: &std::path::Path,
) -> sys_env::HostMountPlan {
    #[cfg(unix)]
    match builder.preopened_dir("/", "/host", FsPerms::ReadWrite) {
        Ok(_) => sys_env::HostMountPlan::SystemRoot,
        Err(err) => {
            eprintln!(
                "warning: cannot preopen `/` as `/host` ({err}); mounting `{}` as `/host`",
                ride_root.display()
            );
            let _ = std::fs::create_dir_all(ride_root.join("tmp"));
            if let Err(err) = builder.preopened_dir(ride_root, "/host", FsPerms::ReadWrite) {
                eprintln!(
                    "warning: cannot preopen `{}` as `/host`: {err}",
                    ride_root.display()
                );
            }
            sys_env::HostMountPlan::RideHome
        }
    }
    #[cfg(windows)]
    {
        let _ = ride_root;
        for letter in b'A'..=b'Z' {
            let drive = char::from(letter);
            let root = format!("{drive}:\\");
            if std::path::Path::new(&root).is_dir() {
                let _ = builder.preopened_dir(&root, format!("/host/{drive}"), FsPerms::ReadWrite);
            }
        }
        sys_env::HostMountPlan::SystemRoot
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = ride_root;
        sys_env::HostMountPlan::SystemRoot
    }
}

fn to_wit_contributions(
    items: Vec<ContributionData>,
) -> Vec<bindings::ride::kernel::bus::Contribution> {
    items
        .into_iter()
        .map(|c| bindings::ride::kernel::bus::Contribution {
            source: c.source.0,
            outcome: c.outcome,
        })
        .collect()
}

impl bindings::ride::kernel::process::Host for HostState {}
impl bindings::ride::kernel::bus::Host for HostState {}

impl bindings::ride::kernel::bus::HostLivelinessToken for HostState {
    fn drop(&mut self, rep: Resource<HostLivelinessToken>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep);
        Ok(())
    }
}

impl bindings::ride::kernel::bus::HostDelivery for HostState {
    fn meta(&mut self, self_: Resource<HostDelivery>) -> bindings::ride::kernel::bus::DeliveryMeta {
        let default_caller = self.caller_key();
        match self.table.get(&self_) {
            Ok(entry) => bindings::ride::kernel::bus::DeliveryMeta {
                channel: entry.meta.channel.clone(),
                caller: entry.meta.caller.0.clone(),
                peer: entry.meta.peer.clone(),
                call_chain: entry.meta.call_chain.iter().map(|k| k.0.clone()).collect(),
            },
            Err(_) => bindings::ride::kernel::bus::DeliveryMeta {
                channel: String::new(),
                caller: default_caller.0.clone(),
                peer: None,
                call_chain: vec![default_caller.0],
            },
        }
    }

    fn payload(&mut self, self_: Resource<HostDelivery>) -> Vec<u8> {
        self.table
            .get(&self_)
            .map(|entry| entry.payload.clone())
            .unwrap_or_default()
    }

    fn trace_id(&mut self, self_: Resource<HostDelivery>) -> u64 {
        self.table
            .get(&self_)
            .map(|entry| entry.trace_id)
            .unwrap_or(0)
    }

    fn reply_chunk(&mut self, self_: Resource<HostDelivery>, data: Vec<u8>) -> Result<(), String> {
        let len = data.len();
        let entry = self
            .table
            .get_mut(&self_)
            .map_err(|_| "delivery is no longer valid".to_string())?;
        let res = match &entry.responder {
            Some(DeliveryResponder::Stream(tx)) => tx
                .send(Ok(data))
                .map_err(|_| "stream caller disconnected".to_string()),
            Some(DeliveryResponder::Unary(_)) => {
                Err("cannot call reply-chunk on a unary request".to_string())
            }
            None => Err("delivery already completed".to_string()),
        };
        if res.is_ok() {
            self.telemetry.record_bus_tx(len);
        }
        res
    }

    fn reply(&mut self, self_: Resource<HostDelivery>, data: Vec<u8>) {
        let len = data.len();
        if let Ok(entry) = self.table.get_mut(&self_) {
            if entry.responder.is_some() {
                self.telemetry.record_bus_tx(len);
            }
            entry.resolve(Ok(data));
        }
    }

    fn fail(&mut self, self_: Resource<HostDelivery>, reason: String) {
        if let Ok(entry) = self.table.get_mut(&self_) {
            entry.resolve(Err(reason));
        }
    }

    fn drop(&mut self, rep: Resource<HostDelivery>) -> wasmtime::Result<()> {
        if let Ok(mut entry) = self.table.delete(rep) {
            self.active_traces.remove(&entry.trace_id);
            self.once_fs_traces.remove(&entry.trace_id);
            let now = std::time::Instant::now();
            self.once_allowed_fds
                .retain(|_, (tid, exp)| *tid != Some(entry.trace_id) && *exp > now);
            if let Some(responder) = entry.responder.take() {
                if let DeliveryResponder::Unary(tx) = responder {
                    let _ = tx.send(Err(format!(
                        "module dropped unary delivery on `{}` without replying",
                        entry.meta.channel
                    )));
                }
                entry._active = None;
            }
        }
        Ok(())
    }
}

impl bindings::ride::kernel::bus::HostDeliveryWithStore<HostState> for HasSelf<HostState> {
    async fn wait_cancelled(
        accessor: &Accessor<HostState, Self>,
        self_: Resource<HostDelivery>,
    ) -> () {
        let tx = accessor.with(|mut access| {
            let entry = access.get().table.get(&self_).ok()?;
            match &entry.responder {
                Some(DeliveryResponder::Stream(tx)) => Some(tx.clone()),
                _ => None,
            }
        });
        match tx {
            Some(tx) => tx.closed().await,
            None => std::future::pending::<()>().await,
        }
    }
}

impl bindings::ride::kernel::bus::HostModuleContext for HostState {
    fn origin(&mut self, _ctx: Resource<HostModuleContext>) -> String {
        self.caller_key().0
    }

    fn node_info(&mut self, _ctx: Resource<HostModuleContext>) -> sys::NodeInfo {
        self.build_node_info()
    }

    fn has_extension(&mut self, _ctx: Resource<HostModuleContext>, iface: String) -> bool {
        self.extension_names
            .iter()
            .any(|name| crate::wasm::wit_interface_matches(name, &iface))
    }

    fn extensions(&mut self, _ctx: Resource<HostModuleContext>) -> Vec<String> {
        self.extension_names.clone()
    }

    fn ready(&mut self, self_: Resource<HostModuleContext>) {
        let startup_tx = {
            let Ok(ctx) = self.table.get(&self_) else {
                return;
            };
            {
                let mut staged = ctx
                    .channels
                    .staged_subs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let mut active = ctx
                    .channels
                    .active_subs
                    .write()
                    .unwrap_or_else(|e| e.into_inner());
                for (ch, entries) in staged.drain() {
                    active.entry(ch).or_default().extend(entries);
                }
                ctx.channels.ready_done.store(true, Ordering::Release);
            }
            ctx.channels
                .startup_tx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        };
        if let Some(tx) = startup_tx {
            let _ = tx.send(Ok(()));
        }
    }

    fn drop(&mut self, rep: Resource<HostModuleContext>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep);
        Ok(())
    }
}

async fn subscribe_channel(
    accessor: &Accessor<HostState, HasSelf<HostState>>,
    ctx_res: Option<Resource<HostModuleContext>>,
    channel: String,
) -> Result<StreamReader<Resource<HostDelivery>>, String> {
    let (bus, caller, channels, resolved) = accessor.with(|mut access| {
        let state = access.get();
        let caller = state.caller_key();
        let bus = state.bus.clone();
        let resolved = crate::identity::parse_channel_pattern(&channel);
        let channels = match ctx_res {
            Some(ref res) => state
                .table
                .get(res)
                .map(|ctx| Arc::clone(&ctx.channels))
                .map_err(|_| "module-context is no longer valid".to_string()),
            None => Ok(Arc::clone(&state.channels)),
        };
        (bus, caller, channels, resolved)
    });
    let channels = channels?;
    let pattern = resolved?;
    bus.authorize_subscribe(&caller, &pattern)
        .await
        .map_err(|err| err.guest_error())?;
    let (tx, rx) = mpsc::unbounded_channel();
    let sub_id = NEXT_SUB_ID.fetch_add(1, Ordering::Relaxed);
    if channels.ready_done.load(Ordering::Acquire) {
        channels
            .active_subs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .entry(pattern.clone())
            .or_default()
            .push((sub_id, tx));
        bus.sync_module_subscriptions_async(&caller).await;
    } else {
        channels
            .staged_subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(pattern.clone())
            .or_default()
            .push((sub_id, tx));
    }
    let producer = DeliveryStreamProducer {
        rx,
        peeked: None,
        active: Arc::clone(&channels.active_deliveries),
        retired: Arc::clone(&channels.retired),
        draining: Arc::clone(&channels.draining),
        _cleanup: SubCleanupGuard {
            sub_id,
            pattern,
            channels,
            bus,
            caller,
        },
    };
    accessor
        .with(|mut access| StreamReader::new(&mut access, producer))
        .map_err(|err| err.to_string())
}

impl bindings::ride::kernel::bus::HostModuleContextWithStore<HostState> for HasSelf<HostState> {
    async fn subscribe(
        accessor: &Accessor<HostState, Self>,
        self_: Resource<HostModuleContext>,
        channel: String,
    ) -> Result<StreamReader<Resource<HostDelivery>>, String> {
        subscribe_channel(accessor, Some(self_), channel).await
    }

    async fn wait_teardown(
        accessor: &Accessor<HostState, Self>,
        self_: Resource<HostModuleContext>,
    ) -> () {
        let (flag, notify) = match accessor.with(|mut access| {
            access
                .get()
                .table
                .get(&self_)
                .map(|ctx| {
                    (
                        Arc::clone(&ctx.channels.teardown_flag),
                        Arc::clone(&ctx.channels.teardown_notify),
                    )
                })
                .ok()
        }) {
            Some(pair) => pair,
            None => return,
        };
        loop {
            let wait = notify.notified();
            if flag.load(Ordering::Acquire) {
                return;
            }
            wait.await;
        }
    }
}

struct ProcessActiveGuard(Option<Arc<ModuleTelemetry>>);

impl ProcessActiveGuard {
    fn enter(telemetry: Arc<ModuleTelemetry>) -> Self {
        telemetry.inc_process();
        Self(Some(telemetry))
    }

    fn finish(&mut self) {
        if let Some(t) = self.0.take() {
            t.dec_process();
        }
    }
}

impl Drop for ProcessActiveGuard {
    fn drop(&mut self) {
        self.finish();
    }
}

impl<T: 'static> bindings::ride::kernel::process::HostWithStore<T> for HasSelf<HostState> {
    async fn spawn(
        accessor: &Accessor<T, Self>,
        req: process::SpawnRequest,
        stdin: Option<StreamReader<String>>,
    ) -> Result<StreamReader<process::ProcessEvent>, process::SpawnError> {
        let (bus, caller, call_chain, telemetry, default_cwd) = accessor.with(|mut access| {
            let state = access.get();
            let caller = state.caller_key();
            let call_chain = state.resolve_call_chain(None, &caller);
            (
                state.bus.clone(),
                caller,
                call_chain,
                Arc::clone(&state.telemetry),
                state.module_ctx.paths.root().display().to_string(),
            )
        });
        let detail = format!("{} {}", req.command, req.args.join(" "));
        bus.authorize_virtual(
            &caller,
            crate::foundation::VIRTUAL_HOST_EXEC,
            Some(detail),
            &call_chain,
        )
        .await
        .map_err(|err| process::SpawnError::Forbidden(err.guest_error()))?;
        let stdin = match stdin {
            None => None,
            Some(reader) => {
                let in_tel = Arc::clone(&telemetry);
                let piped = pipe_stream(accessor, reader)
                    .map_err(|err| process::SpawnError::Failed(err.reason()))?
                    .map(move |line| {
                        in_tel.record_process_stdio(line.len().saturating_add(1));
                        line
                    })
                    .boxed();
                Some(piped)
            }
        };
        let cwd = match req.cwd.filter(|c| !c.trim().is_empty()) {
            Some(cwd) => Some(cwd),
            None => {
                let _ = std::fs::create_dir_all(&default_cwd);
                Some(default_cwd)
            }
        };
        let host_req = crate::host::HostSpawnRequest {
            command: req.command,
            args: req.args,
            env: req.env,
            cwd,
        };
        let raw_stream = crate::host::spawn_process(host_req, stdin)
            .map_err(|err| process::SpawnError::Failed(err.reason()))?;
        let mut active_guard = ProcessActiveGuard::enter(Arc::clone(&telemetry));
        let out_tel = telemetry;
        let stream = raw_stream
            .map(move |ev| {
                ev.map(|item| match item {
                    crate::host::HostProcessEvent::Stdout(s) => {
                        out_tel.record_process_stdio(s.len());
                        process::ProcessEvent::Stdout(s)
                    }
                    crate::host::HostProcessEvent::Stderr(s) => {
                        out_tel.record_process_stdio(s.len());
                        process::ProcessEvent::Stderr(s)
                    }
                    crate::host::HostProcessEvent::Exit(code) => {
                        active_guard.finish();
                        process::ProcessEvent::Exit(code)
                    }
                })
            })
            .boxed();
        accessor
            .with(|mut access| {
                StreamReader::new(
                    &mut access,
                    TypedProducer {
                        stream,
                        on_error: Some(process::ProcessEvent::Exit(-1)),
                    },
                )
            })
            .map_err(|err| process::SpawnError::Failed(err.to_string()))
    }
}
