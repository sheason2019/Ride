//! The Wasmtime 51 WASIp3 Component Model host: the `ride-module` bindgen
//! world, the per-store `HostState` with typed host extension slots, and the
//! WASIp3 stream bus implementation (`context`, `emit`, `module-context`).

use super::*;
use std::any::{Any, TypeId};
use std::pin::Pin;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use tokio::sync::mpsc;
use wasmtime::component::{
    Accessor, Component, Destination, HasSelf, Instance, Linker, Resource, ResourceTable, Source,
    StreamConsumer, StreamProducer, StreamReader, StreamResult,
};
use wasmtime::{Config, Engine, Store, StoreContextMut};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

mod actor;
mod runtime;
mod sqlite;
mod stream;
mod sys_env;

pub use actor::WasmModule;
pub use actor::wasm_executor;
use bindings::ride::kernel::{process, sys};
pub use runtime::WasmRuntime;
pub(crate) use stream::TypedProducer;
pub use stream::pipe_stream;
use stream::{ContextStreamProducer, PendingDelivery};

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
            "ride:kernel/bus.context": crate::wasm::host::HostContextEntry,
            "ride:kernel/bus.module-context": crate::wasm::host::HostModuleContext,
            "ride:kernel/sqlite.connection": crate::wasm::host::sqlite::HostSqliteConn,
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
        active.fetch_add(1, Ordering::AcqRel);
        Self {
            active: Arc::clone(active),
            retired: Arc::clone(retired),
            draining: Arc::clone(draining),
        }
    }
}

impl Drop for ActiveDeliveryGuard {
    fn drop(&mut self) {
        if self.active.fetch_sub(1, Ordering::AcqRel) == 1 && self.draining.load(Ordering::Acquire)
        {
            self.retired.notify_waiters();
        }
    }
}

/// Backing host resource for `ride:kernel/bus.context`.
pub enum HostContextEntry {
    Outbound {
        chain_id: u64,
    },
    Delivery {
        chain_id: u64,
        frame_id: u64,
        next_index: usize,
        allow_next: bool,
        _active: Option<ActiveDeliveryGuard>,
        reply: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    },
}

impl HostContextEntry {
    fn chain_id(&self) -> u64 {
        match self {
            Self::Outbound { chain_id } | Self::Delivery { chain_id, .. } => *chain_id,
        }
    }

    fn frame_id(&self) -> Option<u64> {
        match self {
            Self::Delivery { frame_id, .. } => Some(*frame_id),
            Self::Outbound { .. } => None,
        }
    }

    fn resolve(&mut self, res: Result<(), String>) {
        if let Self::Delivery { reply, _active, .. } = self {
            if let Some(tx) = reply.take() {
                let _ = tx.send(res);
            }
            *_active = None;
        }
    }
}

/// Shared lifecycle state wired between `WasmModule` and the store's `module-context`.
pub struct ActorChannels {
    pub(super) staged_subs:
        std::sync::Mutex<HashMap<String, mpsc::UnboundedSender<PendingDelivery>>>,
    pub(super) active_subs: Arc<RwLock<HashMap<String, mpsc::UnboundedSender<PendingDelivery>>>>,
    pub(super) ready_done: Arc<AtomicBool>,
    pub(super) startup_tx:
        std::sync::Mutex<Option<tokio::sync::oneshot::Sender<Result<(), String>>>>,
    pub(super) teardown_flag: Arc<AtomicBool>,
    pub(super) teardown_notify: Arc<tokio::sync::Notify>,
    pub(super) active_deliveries: Arc<AtomicUsize>,
    pub(super) retired: Arc<tokio::sync::Notify>,
    pub(super) draining: Arc<AtomicBool>,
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
    bundle_ctx: BundleContext,
    module_manifest: ModuleManifest,
    connections: crate::hub::ConnectionHub,
    extension_names: Vec<String>,
    ext_state: HashMap<TypeId, Box<dyn Any + Send>>,
    limits: wasmtime::StoreLimits,
    table: ResourceTable,
}

impl HostState {
    pub fn bus(&self) -> &Bus {
        &self.bus
    }

    pub fn bundle_context(&self) -> &BundleContext {
        &self.bundle_ctx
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
        if !self.bundle_ctx.module_id.is_empty() {
            ModuleKey::new(&self.bundle_ctx.module_id)
        } else {
            ModuleKey::new(&self.module_manifest.id)
        }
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
    allow_net: bool,
    client_auth: Option<crate::auth::ClientCredential>,
}

impl wasmtime_wasi_http::WasiHttpHooks for RideHttpHooks {
    fn send_request(
        &mut self,
        mut request: http::Request<wasmtime_wasi_http::WasiBody>,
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
        if !self.allow_net {
            return Box::new(async { Err(wasmtime_wasi_http::Error::HttpRequestDenied) });
        }
        if let Some(auth) = &self.client_auth
            && !request.headers().contains_key(http::header::COOKIE)
        {
            let token = match auth.token() {
                Ok(token) => token,
                Err(err) => {
                    let message = err.to_string();
                    return Box::new(async move {
                        Err(wasmtime_wasi_http::Error::InternalError(Some(message)))
                    });
                }
            };
            let cookie = format!("{}={token}", crate::auth::SESSION_COOKIE);
            match http::HeaderValue::from_str(&cookie) {
                Ok(value) => {
                    request.headers_mut().insert(http::header::COOKIE, value);
                }
                Err(err) => {
                    let message = err.to_string();
                    return Box::new(async move {
                        Err(wasmtime_wasi_http::Error::InternalError(Some(message)))
                    });
                }
            }
        }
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
        bundle_ctx: BundleContext,
        module_manifest: ModuleManifest,
        extension_names: Vec<String>,
    ) -> Self {
        let http_hooks = RideHttpHooks {
            allow_net: bundle_ctx.allows(DangerousPermission::HostNet),
            client_auth: bundle_ctx.client_auth.clone(),
        };
        let takeover_paths = bundle_ctx
            .allow_embedded_takeover
            .then(|| bundle_ctx.paths.clone());
        let connections = bus
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| {
                crate::hub::ConnectionHub::new(bundle_ctx.client_auth.clone(), takeover_paths)
            })
            .clone();
        let limits = match bundle_ctx.role {
            NodeRole::Peer => wasmtime::StoreLimitsBuilder::new()
                .memory_size(48 * 1024 * 1024)
                .table_elements(20_000)
                .build(),
            NodeRole::Center => wasmtime::StoreLimits::default(),
        };
        let mut builder = build_wasi_ctx(&bundle_ctx);
        Self {
            bus,
            wasi: builder.build(),
            http_ctx: wasmtime_wasi_http::WasiHttpCtx::new(),
            http_hooks,
            bundle_ctx,
            module_manifest,
            connections,
            extension_names,
            ext_state: HashMap::new(),
            limits,
            table: ResourceTable::new(),
        }
    }
}

fn build_wasi_ctx(bundle_ctx: &BundleContext) -> WasiCtxBuilder {
    let mut builder = WasiCtxBuilder::new();
    builder
        .allow_blocking_current_thread(true)
        .stdout(std::io::stderr())
        .inherit_stderr();
    if bundle_ctx.allows(DangerousPermission::HostEnv) {
        for (k, v) in std::env::vars() {
            if k != "PWD" {
                builder.env(&k, &v);
            }
        }
    }
    if let Err(err) = std::fs::create_dir_all(&bundle_ctx.sandbox_dir) {
        eprintln!(
            "warning: cannot create sandbox dir `{}`: {err}",
            bundle_ctx.sandbox_dir.display()
        );
    }
    let sandbox_dir = sys_env::canonical_dir(&bundle_ctx.sandbox_dir);
    if let Err(err) = builder.preopened_dir(&sandbox_dir, "/bundle", FsPerms::ReadWrite) {
        eprintln!(
            "warning: cannot preopen sandbox dir `{}` as `/bundle`: {err}",
            sandbox_dir.display()
        );
    }
    builder.env("RIDE_SANDBOX_DIR", "/bundle");
    if let Some(assets_dir) = &bundle_ctx.assets_dir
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
    if bundle_ctx.allows(DangerousPermission::HostFs) {
        let ride_root = sys_env::canonical_dir(bundle_ctx.paths.root());
        let plan = mount_host_preopen(&mut builder, &ride_root);
        builder.env("RIDE_HOME", sys_env::guest_ride_home(&plan, &ride_root));
        let host_tmp = if cfg!(target_os = "android") {
            sys_env::canonical_dir(&std::env::temp_dir())
        } else {
            std::env::temp_dir()
        };
        builder.env("TMPDIR", sys_env::guest_tmp_dir(&plan, &host_tmp));
    } else {
        let _ = std::fs::create_dir_all(bundle_ctx.sandbox_dir.join("tmp"));
        builder.env("TMPDIR", "/bundle/tmp");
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
    items: Vec<super::network::ContributionData>,
) -> Vec<bindings::ride::kernel::bus::Contribution> {
    items
        .into_iter()
        .map(|c| bindings::ride::kernel::bus::Contribution {
            source: c.source.0,
            outcome: c.outcome,
        })
        .collect()
}

fn from_wit_contributions(
    items: Vec<bindings::ride::kernel::bus::Contribution>,
) -> Vec<super::network::ContributionData> {
    items
        .into_iter()
        .map(|c| super::network::ContributionData {
            source: ModuleKey::new(c.source),
            outcome: c.outcome,
        })
        .collect()
}

impl bindings::ride::kernel::process::Host for HostState {}
impl bindings::ride::kernel::bus::Host for HostState {}

impl bindings::ride::kernel::bus::HostContext for HostState {
    fn new(&mut self) -> Resource<HostContextEntry> {
        let chain_id = self.bus.network.open();
        self.table
            .push(HostContextEntry::Outbound { chain_id })
            .expect("push outbound context")
    }

    fn meta(
        &mut self,
        self_: Resource<HostContextEntry>,
    ) -> bindings::ride::kernel::bus::DeliveryMeta {
        let default_caller = self.caller_key();
        let Ok(entry) = self.table.get(&self_) else {
            return bindings::ride::kernel::bus::DeliveryMeta {
                channel: String::new(),
                caller: default_caller.0,
                peer: None,
                ordering_key: None,
                trace_id: 0,
            };
        };
        let chain_id = entry.chain_id();
        if let Some(frame_id) = entry.frame_id()
            && let Some(meta) = self.bus.network.frame_meta(chain_id, frame_id)
        {
            return bindings::ride::kernel::bus::DeliveryMeta {
                channel: meta.channel,
                caller: meta.caller.0,
                peer: meta.peer,
                ordering_key: meta.ordering_key,
                trace_id: meta.trace_id,
            };
        }
        bindings::ride::kernel::bus::DeliveryMeta {
            channel: String::new(),
            caller: default_caller.0,
            peer: None,
            ordering_key: None,
            trace_id: chain_id,
        }
    }

    fn request(&mut self, self_: Resource<HostContextEntry>) -> Vec<u8> {
        let Ok(entry) = self.table.get(&self_) else {
            return Vec::new();
        };
        self.bus.network.request(entry.chain_id())
    }

    fn set_request(&mut self, self_: Resource<HostContextEntry>, data: Vec<u8>) {
        if let Ok(entry) = self.table.get(&self_) {
            self.bus.network.set_request(entry.chain_id(), data);
        }
    }

    fn response(&mut self, self_: Resource<HostContextEntry>) -> Option<Vec<u8>> {
        let chain_id = self.table.get(&self_).ok()?.chain_id();
        self.bus.network.response(chain_id)
    }

    fn set_response(&mut self, self_: Resource<HostContextEntry>, data: Vec<u8>) {
        if let Ok(entry) = self.table.get(&self_) {
            self.bus.network.set_response(entry.chain_id(), data);
        }
    }

    fn contributions(
        &mut self,
        self_: Resource<HostContextEntry>,
    ) -> Vec<bindings::ride::kernel::bus::Contribution> {
        let Ok(entry) = self.table.get(&self_) else {
            return Vec::new();
        };
        to_wit_contributions(self.bus.network.contributions(entry.chain_id()))
    }

    fn set_contributions(
        &mut self,
        self_: Resource<HostContextEntry>,
        items: Vec<bindings::ride::kernel::bus::Contribution>,
    ) {
        if let Ok(entry) = self.table.get(&self_) {
            self.bus
                .network
                .set_contributions(entry.chain_id(), from_wit_contributions(items));
        }
    }

    fn get_attr(&mut self, self_: Resource<HostContextEntry>, key: String) -> Option<Vec<u8>> {
        let chain_id = self.table.get(&self_).ok()?.chain_id();
        self.bus.network.get_attr(chain_id, &key)
    }

    fn set_attr(&mut self, self_: Resource<HostContextEntry>, key: String, value: Vec<u8>) {
        if let Ok(entry) = self.table.get(&self_) {
            self.bus.network.set_attr(entry.chain_id(), key, value);
        }
    }

    fn finish(&mut self, self_: Resource<HostContextEntry>) {
        if let Ok(entry) = self.table.get_mut(&self_) {
            entry.resolve(Ok(()));
        }
    }

    fn fail(&mut self, self_: Resource<HostContextEntry>, reason: String) {
        if let Ok(entry) = self.table.get_mut(&self_) {
            entry.resolve(Err(reason));
        }
    }

    fn drop(&mut self, rep: Resource<HostContextEntry>) -> wasmtime::Result<()> {
        if let Ok(mut entry) = self.table.delete(rep) {
            match entry {
                HostContextEntry::Outbound { chain_id } => self.bus.network.close(chain_id),
                HostContextEntry::Delivery { .. } => entry.resolve(Ok(())),
            }
        }
        Ok(())
    }
}

impl bindings::ride::kernel::bus::HostContextWithStore<HostState> for HasSelf<HostState> {
    async fn next(
        accessor: &Accessor<HostState, Self>,
        self_: Resource<HostContextEntry>,
    ) -> Result<(), String> {
        let (hop, bus) = accessor.with(|mut access| {
            let state = access.get();
            let hop = match state.table.get(&self_) {
                Ok(HostContextEntry::Delivery {
                    chain_id,
                    frame_id,
                    next_index,
                    allow_next,
                    ..
                }) => Some((*chain_id, *frame_id, *next_index, *allow_next)),
                _ => None,
            };
            (hop, state.bus.clone())
        });
        let (chain_id, frame_id, next_index, allow_next) =
            hop.ok_or_else(|| "`next` was called outside a listening chain".to_string())?;
        if !allow_next {
            return Err("`next` is not permitted in publish or contributor handlers".to_string());
        }
        bus.run_network_frame(chain_id, frame_id, next_index).await
    }
}

impl bindings::ride::kernel::bus::HostModuleContext for HostState {
    fn origin(&mut self, _ctx: Resource<HostModuleContext>) -> String {
        self.caller_key().0
    }

    fn node_info(&mut self, _ctx: Resource<HostModuleContext>) -> sys::NodeInfo {
        let assets_dir = self
            .bundle_ctx
            .assets_dir
            .as_ref()
            .filter(|dir| dir.is_dir())
            .map(|_| "/assets".to_string());
        let role = match self.bundle_ctx.role {
            NodeRole::Center => sys::NodeRole::Center,
            NodeRole::Peer => sys::NodeRole::Peer,
        };
        sys::NodeInfo {
            role,
            home_dir: self.bundle_ctx.paths.root().display().to_string(),
            assets_dir,
        }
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
        let Ok(ctx) = self.table.get(&self_) else {
            return;
        };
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
        for (ch, tx) in staged.drain() {
            active.insert(ch, tx);
        }
        ctx.channels.ready_done.store(true, Ordering::Release);
        if let Some(tx) = ctx
            .channels
            .startup_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(Ok(()));
        }
    }

    fn drop(&mut self, rep: Resource<HostModuleContext>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep);
        Ok(())
    }
}

impl bindings::ride::kernel::bus::HostModuleContextWithStore<HostState> for HasSelf<HostState> {
    async fn subscribe(
        accessor: &Accessor<HostState, Self>,
        self_: Resource<HostModuleContext>,
        channel: String,
    ) -> Result<StreamReader<Resource<HostContextEntry>>, String> {
        let (channels, resolved) = accessor.with(|mut access| {
            let state = access.get();
            let caller = state.caller_key();
            let resolved = crate::bundle::resolve_channel(&channel, &caller.0);
            let allowed = resolved
                .as_ref()
                .is_ok_and(|ch| state.module_manifest.allows_listen_channel(ch));
            let channels = state
                .table
                .get(&self_)
                .map(|ctx| Arc::clone(&ctx.channels))
                .map_err(|_| "module-context is no longer valid".to_string());
            (channels, resolved.map(|ch| (ch, allowed)))
        });
        let channels = channels?;
        let (channel, allowed) = resolved?;
        if !allowed {
            return Err(format!(
                "module is not declared to listen on channel `{channel}`"
            ));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        if channels.ready_done.load(Ordering::Acquire) {
            let mut active = channels
                .active_subs
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if active
                .get(&channel)
                .is_some_and(|existing| !existing.is_closed())
            {
                return Err(format!("channel `{channel}` is already subscribed"));
            }
            active.insert(channel, tx);
        } else {
            let mut staged = channels
                .staged_subs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if staged.contains_key(&channel) {
                return Err(format!("channel `{channel}` is already subscribed"));
            }
            staged.insert(channel, tx);
        }
        let producer = ContextStreamProducer {
            rx,
            peeked: None,
            active: Arc::clone(&channels.active_deliveries),
            retired: Arc::clone(&channels.retired),
            draining: Arc::clone(&channels.draining),
        };
        accessor
            .with(|mut access| StreamReader::new(&mut access, producer))
            .map_err(|err| err.to_string())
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

impl<T: 'static> bindings::ride::kernel::process::HostWithStore<T> for HasSelf<HostState> {
    async fn spawn(
        accessor: &Accessor<T, Self>,
        req: process::SpawnRequest,
        stdin: Option<StreamReader<String>>,
    ) -> Result<StreamReader<process::ProcessEvent>, process::SpawnError> {
        let allowed = accessor.with(|mut access| {
            access
                .get()
                .bundle_ctx
                .allows(DangerousPermission::HostExec)
        });
        if !allowed {
            return Err(process::SpawnError::Forbidden(
                "bundle lacks dangerous permission `host_exec`".into(),
            ));
        }
        let stdin = match stdin {
            None => None,
            Some(reader) => Some(
                pipe_stream(accessor, reader)
                    .map_err(|err| process::SpawnError::Failed(err.reason()))?,
            ),
        };
        let stream = crate::host::spawn_process(req, stdin)
            .map_err(|err| process::SpawnError::Failed(err.reason()))?;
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

fn prepare_bus_dispatch(
    accessor: &Accessor<HostState, HasSelf<HostState>>,
    channel: &str,
    ctx: Resource<HostContextEntry>,
) -> Result<(Bus, ModuleKey, String, u64, Option<String>), String> {
    let (bus, caller, resolved, chain_id, peer) = accessor.with(|mut access| {
        let state = access.get();
        let caller = state.caller_key();
        let resolved = crate::bundle::resolve_channel(channel, &caller.0).map(|ch| {
            let allowed = state.module_manifest.allows_emit_channel(&ch);
            (ch, allowed)
        });
        let entry = state.table.get(&ctx).ok();
        let chain_id = entry.map(HostContextEntry::chain_id);
        let peer = entry
            .and_then(|e| {
                e.frame_id()
                    .and_then(|f| state.bus.network.frame_meta(e.chain_id(), f))
            })
            .and_then(|m| m.peer);
        (state.bus.clone(), caller, resolved, chain_id, peer)
    });
    let chain_id = chain_id.ok_or_else(|| "invalid network context".to_string())?;
    let (channel, allowed) = resolved?;
    if !allowed {
        return Err(format!(
            "module `{caller}` is not permitted to emit on channel `{channel}`"
        ));
    }
    Ok((bus, caller, channel, chain_id, peer))
}

impl bindings::ride::kernel::bus::HostWithStore<HostState> for HasSelf<HostState> {
    async fn call(
        accessor: &Accessor<HostState, Self>,
        channel: String,
        ctx: Resource<HostContextEntry>,
        opts: bindings::ride::kernel::bus::CallOptions,
    ) -> Result<(), String> {
        let (bus, caller, channel, chain_id, peer) = prepare_bus_dispatch(accessor, &channel, ctx)?;
        bus.call_on_chain(
            chain_id,
            caller,
            peer,
            &channel,
            CallOptions {
                allow_draining: opts.allow_draining,
                optional: opts.optional,
                target: opts.target.map(ModuleKey::new),
                timeout_ms: opts.timeout_ms,
            },
        )
        .await
    }

    async fn gather(
        accessor: &Accessor<HostState, Self>,
        channel: String,
        ctx: Resource<HostContextEntry>,
        opts: bindings::ride::kernel::bus::GatherOptions,
    ) -> Result<Vec<bindings::ride::kernel::bus::Contribution>, String> {
        let (bus, caller, channel, chain_id, peer) = prepare_bus_dispatch(accessor, &channel, ctx)?;
        let items = bus
            .gather_on_chain(
                chain_id,
                caller,
                peer,
                &channel,
                GatherOptions {
                    timeout_ms: opts.timeout_ms,
                },
            )
            .await?;
        Ok(to_wit_contributions(items))
    }

    async fn publish(
        accessor: &Accessor<HostState, Self>,
        channel: String,
        payload: Vec<u8>,
        ordering_key: Option<String>,
    ) -> Result<(), String> {
        let (bus, caller, resolved) = accessor.with(|mut access| {
            let state = access.get();
            let caller = state.caller_key();
            let resolved = crate::bundle::resolve_channel(&channel, &caller.0).map(|ch| {
                let allowed = state.module_manifest.allows_emit_channel(&ch);
                (ch, allowed)
            });
            (state.bus.clone(), caller, resolved)
        });
        let (channel, allowed) = resolved?;
        if !allowed {
            return Err(format!(
                "module `{caller}` is not permitted to emit on channel `{channel}`"
            ));
        }
        bus.publish_from(caller, None, &channel, payload, ordering_key)
            .await
    }
}
