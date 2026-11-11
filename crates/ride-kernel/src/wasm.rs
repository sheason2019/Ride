//! Declarative WASIp3 protocol `ride:kernel@0.1.0`: WIT-generated [`Capability`],
//! [`ModuleManifest`], [`BundleManifest`], [`BundleTargets`], [`ModuleTarget`],
//! and [`Frame`], together with [`Bus`], [`BusModule`], [`Bundle`],
//! [`Orchestrator`], and Wasmtime 50 Component Model runtime ([`WasmRuntime`]).

use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock, Weak};
use tokio::sync::mpsc::{self, UnboundedSender};

pub use host::bindings::ride::kernel::types::{
    AgentView, AskAnswerView, AskOptionView, AskQuestionView, AttachmentInput, BundleManifest,
    BundleTargets, Capability, ChatImage, ChatPart, ChatRow, ClientFailure, Frame, InboxLine,
    MenuAnswer, MenuItem, MenuKind, ModelView, ModuleManifest, ModuleTarget, NarratorView,
    ResourceSnapshot, RowSlot, SenderView, StreamErrorsView, WithdrawnView,
};
pub(crate) use host::wasm_executor;
pub use host::{WasmModule, WasmRuntime, bindings};

/// The WIT protocol version of `ride:kernel`.
pub const PROTOCOL_VERSION: &str = "0.1.0";

/// The raw WIT source defining `ride:kernel@0.1.0` (WASIp3).
pub const WIT_DEFINITION: &str = include_str!("../wit/ride.wit");

impl Default for ModuleTarget {
    fn default() -> Self {
        Self::Kernel
    }
}

impl Default for BundleTargets {
    fn default() -> Self {
        Self {
            kernel: Vec::new(),
            client: Vec::new(),
            ratatui: Vec::new(),
            flutter: Vec::new(),
        }
    }
}

impl Default for ResourceSnapshot {
    fn default() -> Self {
        Self {
            pid: 0,
            process_cpu_pct: 0.0,
            process_mem_bytes: 0,
            host_cpu_pct: 0.0,
            host_mem_used_bytes: 0,
        }
    }
}

impl Default for StreamErrorsView {
    fn default() -> Self {
        Self {
            daemon: None,
            agent: None,
        }
    }
}

impl StreamErrorsView {
    pub fn daemon(&self) -> Option<&ClientFailure> {
        self.daemon.as_ref()
    }
}

impl ClientFailure {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: None,
            detail: None,
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn status(&self) -> Option<u16> {
        self.status
    }

    pub fn reason(&self) -> String {
        self.message.clone()
    }
}

impl std::fmt::Display for ClientFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ClientFailure {}

impl Default for ChatImage {
    fn default() -> Self {
        Self {
            url: String::new(),
            width: None,
            height: None,
        }
    }
}

impl Default for ChatPart {
    fn default() -> Self {
        Self {
            kind: String::new(),
            text: None,
            name: None,
            avatar: None,
            streaming: false,
            block: None,
            ended: false,
            started_at: None,
            ended_at: None,
            call: None,
            output: None,
            stderr: None,
            verb: None,
            category: None,
            target: None,
            detail: None,
            connection: None,
            budget_ms: None,
            location: None,
            tag: None,
            arguments: None,
            sizes_json: None,
            exit_code: None,
            cut: false,
            reference_images: 0,
            elapsed_ms: None,
            running: false,
            unfinished: false,
            since: None,
            url: None,
            alt: None,
            width: None,
            height: None,
            size: None,
            questions: None,
            outcome: None,
            answers: None,
            action: None,
            notice: None,
            failed: false,
        }
    }
}

impl Default for ChatRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            role: String::new(),
            sender: None,
            live: false,
            cut: false,
            images: Vec::new(),
            parts: Vec::new(),
        }
    }
}

impl Capability {
    pub fn new(kind: impl Into<String>, name: impl Into<String>, meta: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            name: name.into(),
            meta: meta.into(),
        }
    }

    pub fn service(name: impl Into<String>) -> Self {
        Self::new("service", name, "")
    }

    pub fn agent(name: impl Into<String>) -> Self {
        Self::new("agent", name, "")
    }

    pub fn provider(name: impl Into<String>) -> Self {
        Self::new("provider", name, "")
    }

    pub fn sync(name: impl Into<String>) -> Self {
        Self::new("sync", name, "")
    }

    pub fn tool(name: impl Into<String>, schema_meta: impl Into<String>) -> Self {
        Self::new("tool", name, schema_meta)
    }

    pub fn http(method: impl AsRef<str>, path: impl AsRef<str>) -> Self {
        Self::new("http", format!("{} {}", method.as_ref(), path.as_ref()), "")
    }
}

impl ModuleManifest {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: PROTOCOL_VERSION.to_string(),
            target: ModuleTarget::Kernel,
            provides: Vec::new(),
            subscribes: Vec::new(),
        }
    }

    pub fn client(name: impl Into<String>) -> Self {
        Self::new(name).with_target(ModuleTarget::Client)
    }

    pub fn with_target(mut self, target: ModuleTarget) -> Self {
        self.target = target;
        self
    }

    pub fn with_capability(mut self, capability: Capability) -> Self {
        self.provides.push(capability);
        self
    }

    pub fn with_capabilities(mut self, capabilities: impl IntoIterator<Item = Capability>) -> Self {
        self.provides.extend(capabilities);
        self
    }

    pub fn with_subscription(mut self, topic: impl Into<String>) -> Self {
        self.subscribes.push(topic.into());
        self
    }

    pub fn with_subscriptions<I, S>(mut self, topics: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.subscribes.extend(topics.into_iter().map(Into::into));
        self
    }
}

impl BundleManifest {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            protocol: PROTOCOL_VERSION.to_string(),
            targets: BundleTargets::default(),
            modules: Vec::new(),
        }
    }
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            head: String::new(),
            body: Vec::new(),
        }
    }
}

impl Frame {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn new(head: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self {
            head: head.into(),
            body: body.into(),
        }
    }

    pub fn json<T: Serialize>(head: impl Into<String>, value: &T) -> Result<Self, String> {
        let body = serde_json::to_vec(value).map_err(|err| err.to_string())?;
        Ok(Self {
            head: head.into(),
            body,
        })
    }

    pub fn decode<T: DeserializeOwned>(&self) -> Result<T, String> {
        serde_json::from_slice(&self.body).map_err(|err| err.to_string())
    }
}

/// The unified declarative module interface matching `world module` in
/// `ride:kernel@0.1.0` (WASIp3).
pub trait BusModule: Send + Sync + 'static {
    fn manifest(&self) -> ModuleManifest;

    fn call(&self, bus: &Bus, target: &str, input: Frame) -> BoxFuture<'_, Result<Frame, String>> {
        let _ = (bus, input);
        let target = target.to_string();
        Box::pin(async move { Err(format!("unhandled call target `{target}`")) })
    }

    fn open(
        &self,
        bus: &Bus,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, String>>, String>> {
        let _ = (bus, input);
        let target = target.to_string();
        Box::pin(async move { Err(format!("unhandled stream target `{target}`")) })
    }

    fn on_event(
        &self,
        bus: &Bus,
        topic: &str,
        event: Frame,
    ) -> BoxFuture<'_, Result<Frame, String>> {
        let _ = (bus, topic);
        Box::pin(async move { Ok(event) })
    }
}

/// A distributable package of declarative [`BusModule`]s.
#[derive(Clone)]
pub struct Bundle {
    manifest: BundleManifest,
    modules: Vec<Arc<dyn BusModule>>,
}

impl Default for Bundle {
    fn default() -> Self {
        Self::new("default", PROTOCOL_VERSION)
    }
}

impl Bundle {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            manifest: BundleManifest::new(name, version),
            modules: Vec::new(),
        }
    }

    pub fn from_manifest(manifest: BundleManifest) -> Result<Self, String> {
        if manifest.protocol != PROTOCOL_VERSION {
            return Err(format!(
                "bundle `{}` targets kernel protocol `{}`, expected `{PROTOCOL_VERSION}`",
                manifest.name, manifest.protocol
            ));
        }
        Ok(Self {
            manifest,
            modules: Vec::new(),
        })
    }

    pub fn with_module(mut self, module: impl BusModule) -> Self {
        self.add_module(module);
        self
    }

    pub fn add_module(&mut self, module: impl BusModule) -> &mut Self {
        let manifest = module.manifest();
        self.manifest.modules.push(manifest);
        self.modules.push(Arc::new(module));
        self
    }

    pub fn add_shared(&mut self, module: Arc<dyn BusModule>) -> &mut Self {
        self.manifest.modules.push(module.manifest());
        self.modules.push(module);
        self
    }

    pub fn manifest(&self) -> &BundleManifest {
        &self.manifest
    }

    pub fn modules(&self) -> &[Arc<dyn BusModule>] {
        &self.modules
    }
}

type LinkSenders = Arc<std::sync::Mutex<Vec<UnboundedSender<Frame>>>>;

#[derive(Default)]
struct RoutingTable {
    target: ModuleTarget,
    modules: Vec<Arc<dyn BusModule>>,
    capabilities: Vec<Capability>,
    routes: HashMap<String, usize>,
    topics: HashMap<String, Vec<usize>>,
    link_senders: LinkSenders,
    parent: Option<Bus>,
    children: Vec<Bus>,
}

/// The pure microkernel orchestrator.
#[derive(Clone, Default)]
pub struct Orchestrator {
    table: Arc<RwLock<RoutingTable>>,
}

/// Handle to the [`Orchestrator`]'s message and stream bus.
#[derive(Clone)]
pub struct Bus {
    table: Weak<RwLock<RoutingTable>>,
}

impl Orchestrator {
    pub fn new() -> Self {
        Self::for_target(ModuleTarget::Kernel)
    }

    pub fn for_client() -> Self {
        Self::for_target(ModuleTarget::Client)
    }

    pub fn for_target(target: ModuleTarget) -> Self {
        Self {
            table: Arc::new(RwLock::new(RoutingTable {
                target,
                ..RoutingTable::default()
            })),
        }
    }

    pub fn target(&self) -> ModuleTarget {
        self.table.read().expect("orchestrator lock").target
    }

    pub fn attach_link(&self, egress: UnboundedSender<Frame>) {
        let senders = self
            .table
            .read()
            .expect("orchestrator lock")
            .link_senders
            .clone();
        senders.lock().expect("link lock").push(egress);
    }

    pub fn detach_link(&self) {
        let senders = self
            .table
            .read()
            .expect("orchestrator lock")
            .link_senders
            .clone();
        senders.lock().expect("link lock").clear();
    }

    pub fn share_link(&self, child: &Orchestrator) {
        let senders = self
            .table
            .read()
            .expect("orchestrator lock")
            .link_senders
            .clone();
        {
            let mut child_table = child.table.write().expect("orchestrator lock");
            child_table.link_senders = senders;
            child_table.parent = Some(self.bus());
        }
        self.table
            .write()
            .expect("orchestrator lock")
            .children
            .push(child.bus());
    }

    pub fn with_bundle(self, bundle: Bundle) -> Self {
        self.mount_bundle(bundle);
        self
    }

    pub fn with_module(self, module: impl BusModule) -> Self {
        self.mount_module(Arc::new(module));
        self
    }

    pub fn mount_bundle(&self, bundle: Bundle) {
        for module in bundle.modules {
            self.mount_module(module);
        }
    }

    pub fn mount_module(&self, module: Arc<dyn BusModule>) {
        let manifest = module.manifest();
        let mut table = self.table.write().expect("orchestrator lock");
        if manifest.target != table.target {
            return;
        }
        let idx = table.modules.len();
        table.modules.push(module);
        for cap in manifest.provides {
            table.routes.insert(cap.name.clone(), idx);
            table.capabilities.push(cap);
        }
        for topic in manifest.subscribes {
            table.topics.entry(topic).or_default().push(idx);
        }
    }

    pub fn bus(&self) -> Bus {
        Bus {
            table: Arc::downgrade(&self.table),
        }
    }
}

impl Bus {
    fn upgrade(&self) -> Result<Arc<RwLock<RoutingTable>>, String> {
        self.table
            .upgrade()
            .ok_or_else(|| "kernel orchestrator is closed".to_string())
    }

    pub fn target(&self) -> ModuleTarget {
        self.upgrade()
            .map(|table| table.read().expect("orchestrator lock").target)
            .unwrap_or_default()
    }

    pub fn catalog(&self, kind: &str) -> Vec<Capability> {
        let Ok(table) = self.upgrade() else {
            return Vec::new();
        };
        let (mut own, parent) = {
            let table = table.read().expect("orchestrator lock");
            let own: Vec<Capability> = table
                .capabilities
                .iter()
                .filter(|cap| kind.is_empty() || cap.kind == kind)
                .cloned()
                .collect();
            (own, table.parent.clone())
        };
        if let Some(parent) = parent {
            for cap in parent.catalog(kind) {
                if !own.iter().any(|existing| existing.name == cap.name) {
                    own.push(cap);
                }
            }
        }
        own
    }

    pub async fn call(&self, target: &str, input: Frame) -> Result<Frame, String> {
        if target == "link.send" {
            self.link_send(input)?;
            return Ok(Frame::empty());
        }
        let (module, parent) = {
            let table = self.upgrade()?;
            let table = table.read().expect("orchestrator lock");
            let module = table
                .routes
                .get(target)
                .map(|&idx| table.modules[idx].clone());
            (module, table.parent.clone())
        };
        match (module, parent) {
            (Some(module), _) => module.call(self, target, input).await,
            (None, Some(parent)) => Box::pin(parent.call(target, input)).await,
            (None, None) => Err(format!("no module provides `{target}`")),
        }
    }

    pub fn link_send(&self, frame: Frame) -> Result<(), String> {
        let senders = {
            let table = self.upgrade()?;
            let table = table.read().expect("orchestrator lock");
            table.link_senders.clone()
        };
        let mut guard = senders.lock().expect("link lock");
        let mut sent = false;
        guard.retain(|sender| {
            let ok = sender.send(frame.clone()).is_ok();
            sent |= ok;
            ok
        });
        if sent {
            Ok(())
        } else {
            Err("no active websocket link attached to orchestrator".into())
        }
    }

    pub async fn link_receive(&self, frame: Frame) -> Result<Frame, String> {
        let specific = format!("link.frame:{}", frame.head);
        let frame = self.publish("link.frame", frame).await?;
        let frame = self.publish(&specific, frame).await?;
        for child in self.children() {
            let _ = Box::pin(child.link_receive(frame.clone())).await;
        }
        Ok(frame)
    }

    pub async fn link_open(&self, peer_meta: Frame) -> Result<Frame, String> {
        let out = self.publish("link.open", peer_meta.clone()).await?;
        for child in self.children() {
            let _ = Box::pin(child.link_open(peer_meta.clone())).await;
        }
        Ok(out)
    }

    pub async fn link_close(&self) -> Result<Frame, String> {
        let out = self.publish("link.close", Frame::empty()).await?;
        for child in self.children() {
            let _ = Box::pin(child.link_close()).await;
        }
        Ok(out)
    }

    fn children(&self) -> Vec<Bus> {
        let Ok(table) = self.upgrade() else {
            return Vec::new();
        };
        let mut table = table.write().expect("orchestrator lock");
        table
            .children
            .retain(|child| child.table.strong_count() > 0);
        table.children.clone()
    }

    pub async fn open(
        &self,
        target: &str,
        input: Frame,
    ) -> Result<BoxStream<'static, Result<Frame, String>>, String> {
        let (module, parent) = {
            let table = self.upgrade()?;
            let table = table.read().expect("orchestrator lock");
            let module = table
                .routes
                .get(target)
                .map(|&idx| table.modules[idx].clone());
            (module, table.parent.clone())
        };
        match (module, parent) {
            (Some(module), _) => module.open(self, target, input).await,
            (None, Some(parent)) => Box::pin(parent.open(target, input)).await,
            (None, None) => Err(format!("no module provides stream `{target}`")),
        }
    }

    pub async fn publish(&self, topic: &str, mut event: Frame) -> Result<Frame, String> {
        let subscribers: Vec<Arc<dyn BusModule>> = {
            let table = self.upgrade()?;
            let table = table.read().expect("orchestrator lock");
            table
                .topics
                .get(topic)
                .into_iter()
                .flatten()
                .map(|&idx| table.modules[idx].clone())
                .collect()
        };
        for module in subscribers {
            event = module.on_event(self, topic, event).await?;
        }
        Ok(event)
    }
}

mod host {
    use super::*;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use wasmtime::component::{
        Accessor, Component, Destination, HasSelf, Linker, ResourceTable, Source, StreamConsumer,
        StreamProducer, StreamReader, StreamResult,
    };
    use wasmtime::{Config, Engine, Store, StoreContextMut};
    use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

    pub mod bindings {
        wasmtime::component::bindgen!({
            path: "wit",
            world: "module",
            exports: { default: async },
            additional_derives: [
                PartialEq,
                serde::Serialize,
                serde::Deserialize,
            ],
        });
    }

    pub struct HostState {
        bus: Bus,
        wasi: WasiCtx,
        table: ResourceTable,
    }

    impl WasiView for HostState {
        fn ctx(&mut self) -> WasiCtxView<'_> {
            WasiCtxView {
                ctx: &mut self.wasi,
                table: &mut self.table,
            }
        }
    }

    impl HostState {
        fn new(bus: Bus) -> Self {
            let mut builder = WasiCtxBuilder::new();
            builder
                .allow_blocking_current_thread(true)
                .inherit_env()
                .inherit_stdout()
                .inherit_stderr();
            for (host, guest) in [
                ("/var", "/var"),
                ("/tmp", "/tmp"),
                ("/etc", "/etc"),
                ("/", "/"),
                (".", "."),
            ] {
                if Path::new(host).is_dir() {
                    let _ = builder.preopened_dir(host, guest, FsPerms::ReadWrite);
                }
            }
            Self {
                bus,
                wasi: builder.build(),
                table: ResourceTable::new(),
            }
        }

        fn bus<T>(accessor: &Accessor<T, HasSelf<Self>>) -> Bus {
            accessor.with(|mut access| access.get().bus.clone())
        }
    }

    impl bindings::ride::kernel::types::Host for HostState {}

    impl bindings::ride::kernel::bus::Host for HostState {
        fn host_target(&mut self) -> ModuleTarget {
            self.bus.target()
        }
    }

    impl<T: 'static> bindings::ride::kernel::bus::HostWithStore<T> for HasSelf<HostState> {
        async fn catalog(accessor: &Accessor<T, Self>, kind: String) -> Vec<Capability> {
            HostState::bus(accessor).catalog(&kind)
        }

        async fn call(
            accessor: &Accessor<T, Self>,
            target: String,
            input: Frame,
        ) -> Result<Frame, String> {
            HostState::bus(accessor).call(&target, input).await
        }

        async fn open(
            accessor: &Accessor<T, Self>,
            target: String,
            input: Frame,
        ) -> Result<StreamReader<Frame>, String> {
            let stream = HostState::bus(accessor).open(&target, input).await?;
            accessor
                .with(|mut access| StreamReader::new(&mut access, FrameProducer { stream }))
                .map_err(|err| err.to_string())
        }

        async fn publish(
            accessor: &Accessor<T, Self>,
            topic: String,
            event: Frame,
        ) -> Result<Frame, String> {
            HostState::bus(accessor).publish(&topic, event).await
        }
    }

    struct FrameProducer {
        stream: BoxStream<'static, Result<Frame, String>>,
    }

    impl<D> StreamProducer<D> for FrameProducer {
        type Item = Frame;
        type Buffer = Option<Self::Item>;

        fn poll_produce<'a>(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            _store: StoreContextMut<'a, D>,
            mut dst: Destination<'a, Self::Item, Self::Buffer>,
            finish: bool,
        ) -> Poll<wasmtime::Result<StreamResult>> {
            match self.stream.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(frame))) => {
                    dst.set_buffer(Some(frame));
                    Poll::Ready(Ok(StreamResult::Completed))
                }
                Poll::Ready(Some(Err(err))) => Poll::Ready(Err(wasmtime::Error::msg(err))),
                Poll::Ready(None) => Poll::Ready(Ok(StreamResult::Dropped)),
                Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => Poll::Pending,
            }
        }
    }

    struct FrameConsumer {
        tx: UnboundedSender<Result<Frame, String>>,
        _done: tokio::sync::oneshot::Sender<()>,
    }

    impl StreamConsumer<HostState> for FrameConsumer {
        type Item = Frame;

        fn poll_consume(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            mut store: StoreContextMut<HostState>,
            mut source: Source<'_, Self::Item>,
            _finish: bool,
        ) -> Poll<wasmtime::Result<StreamResult>> {
            let count = source.remaining(&mut store).max(1);
            let mut batch = Vec::with_capacity(count);
            source.read(&mut store, &mut batch)?;
            for item in batch {
                if self.tx.send(Ok(item)).is_err() {
                    return Poll::Ready(Ok(StreamResult::Dropped));
                }
            }
            Poll::Ready(Ok(StreamResult::Completed))
        }
    }

    /// The Wasmtime 50 WASIp3 Component Model runtime that loads declarative
    /// `ride:kernel/module@0.1.0` components and [`Bundle`]s.
    #[derive(Clone)]
    pub struct WasmRuntime {
        engine: Engine,
        component_cache: Arc<std::sync::Mutex<std::collections::HashMap<u64, Component>>>,
    }

    impl Default for WasmRuntime {
        fn default() -> Self {
            Self::new().expect("default wasmtime WASIp3 engine builds")
        }
    }

    impl WasmRuntime {
        pub fn new() -> Result<Self, String> {
            let mut config = Config::new();
            config.wasm_component_model(true);
            config.wasm_component_model_async(true);
            let engine = Engine::new(&config).map_err(|err| err.to_string())?;
            Ok(Self {
                engine,
                component_cache: Arc::default(),
            })
        }

        pub fn bare() -> Self {
            Self::default()
        }

        pub fn load_module(&self, bytes: impl AsRef<[u8]>) -> Result<WasmModule, String> {
            self.load_module_for(ModuleTarget::Kernel, bytes)
        }

        pub fn load_module_for(
            &self,
            expected: ModuleTarget,
            bytes: impl AsRef<[u8]>,
        ) -> Result<WasmModule, String> {
            let raw = bytes.as_ref();
            let hash = {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                raw.hash(&mut hasher);
                hasher.finish()
            };
            let component = {
                let mut cache = self
                    .component_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(comp) = cache.get(&hash).cloned() {
                    comp
                } else {
                    let cwasm_path =
                        std::env::temp_dir().join(format!("ride-wasm-v50-{hash:016x}.cwasm"));
                    let comp = if raw.len() > 256 * 1024
                        && cwasm_path.is_file()
                        && let Ok(loaded) =
                            unsafe { Component::deserialize_file(&self.engine, &cwasm_path) }
                    {
                        loaded
                    } else {
                        let comp =
                            Component::new(&self.engine, raw).map_err(|err| err.to_string())?;
                        if raw.len() > 256 * 1024
                            && let Ok(serialized) = comp.serialize()
                        {
                            let tmp =
                                cwasm_path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
                            if std::fs::write(&tmp, serialized).is_ok() {
                                let _ = std::fs::rename(&tmp, &cwasm_path);
                            }
                        }
                        comp
                    };
                    cache.insert(hash, comp.clone());
                    comp
                }
            };
            let dummy_orch = Orchestrator::for_target(expected);
            let manifest = futures::executor::block_on(async {
                let (mut store, instance) = self.instantiate(&component, dummy_orch.bus()).await?;
                instance
                    .call_manifest(&mut store)
                    .await
                    .map_err(|err| err.to_string())
            })?;
            if manifest.target != expected {
                return Err(format!(
                    "module `{}` targets `{:?}`, cannot be consumed by `{expected:?}` host",
                    manifest.name, manifest.target
                ));
            }
            Ok(WasmModule {
                runtime: self.clone(),
                component,
                manifest,
                actor: std::sync::Mutex::new(None),
            })
        }

        pub async fn load_bundle_dir(&self, dir: &Path) -> Result<Bundle, String> {
            self.load_bundle_dir_for(ModuleTarget::Kernel, dir).await
        }

        pub async fn load_bundle_dir_for(
            &self,
            target: ModuleTarget,
            dir: &Path,
        ) -> Result<Bundle, String> {
            let manifest_path = dir.join("bundle.json");
            let mut bundle = if let Ok(raw) = tokio::fs::read_to_string(&manifest_path).await {
                let manifest: BundleManifest =
                    serde_json::from_str(&raw).map_err(|err| err.to_string())?;
                Bundle::from_manifest(manifest)?
            } else {
                let name = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "bundle".into());
                Bundle::new(name, PROTOCOL_VERSION)
            };

            let (declared, subdir) = match target {
                ModuleTarget::Kernel => (&bundle.manifest.targets.kernel, "kernel"),
                ModuleTarget::Client => (&bundle.manifest.targets.client, "client"),
                ModuleTarget::Ratatui => (&bundle.manifest.targets.ratatui, "ratatui"),
                ModuleTarget::Flutter => (&bundle.manifest.targets.flutter, "flutter"),
            };

            let files = if !declared.is_empty() {
                declared.iter().map(|rel| dir.join(rel)).collect::<Vec<_>>()
            } else {
                let target_dir = if dir.join(subdir).is_dir() {
                    dir.join(subdir)
                } else if target == ModuleTarget::Kernel {
                    dir.to_path_buf()
                } else {
                    return Ok(bundle);
                };
                let Ok(mut entries) = tokio::fs::read_dir(&target_dir).await else {
                    return Ok(bundle);
                };
                let mut paths = Vec::new();
                while let Some(entry) = entries.next_entry().await.map_err(|err| err.to_string())? {
                    let path = entry.path();
                    if path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext == "wasm" || ext == "wat")
                    {
                        paths.push(path);
                    }
                }
                paths.sort();
                paths
            };

            for path in files {
                let bytes = tokio::fs::read(&path)
                    .await
                    .map_err(|err| format!("{}: {err}", path.display()))?;
                let module = self.load_module_for(target, &bytes)?;
                bundle.add_module(module);
            }
            Ok(bundle)
        }

        async fn instantiate(
            &self,
            component: &Component,
            bus: Bus,
        ) -> Result<(Store<HostState>, bindings::Module), String> {
            let mut linker = Linker::new(&self.engine);
            wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(|err| err.to_string())?;
            wasmtime_wasi::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
            bindings::Module::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                .map_err(|err| err.to_string())?;
            let mut store = Store::new(&self.engine, HostState::new(bus));
            let instance = bindings::Module::instantiate_async(&mut store, component, &linker)
                .await
                .map_err(|err| err.to_string())?;
            Ok((store, instance))
        }
    }

    enum WasmCommand {
        Call {
            bus: Bus,
            target: String,
            input: Frame,
            reply: tokio::sync::oneshot::Sender<Result<Frame, String>>,
        },
        Open {
            bus: Bus,
            target: String,
            input: Frame,
            tx: UnboundedSender<Result<Frame, String>>,
            ready: tokio::sync::oneshot::Sender<Result<(), String>>,
        },
        OnEvent {
            bus: Bus,
            topic: String,
            event: Frame,
            reply: tokio::sync::oneshot::Sender<Result<Frame, String>>,
        },
    }

    struct ActorHandle {
        tx: UnboundedSender<WasmCommand>,
        _abort: AbortOnDrop,
    }

    struct AbortOnDrop(tokio::task::AbortHandle);

    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    /// A compiled WASIp3 component implementing `ride:kernel/module@0.1.0`,
    /// backed by a single persistent `Store::run_concurrent` event loop.
    pub struct WasmModule {
        runtime: WasmRuntime,
        component: Component,
        manifest: ModuleManifest,
        actor: std::sync::Mutex<Option<ActorHandle>>,
    }

    pub(crate) fn wasm_executor() -> &'static tokio::runtime::Runtime {
        static EXEC: std::sync::LazyLock<tokio::runtime::Runtime> =
            std::sync::LazyLock::new(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("wasm executor runtime builds")
            });
        &EXEC
    }

    impl WasmModule {
        fn sender(&self, bus: &Bus) -> UnboundedSender<WasmCommand> {
            let mut guard = self.actor.lock().expect("wasm actor lock");
            if let Some(handle) = guard.as_ref()
                && !handle.tx.is_closed()
            {
                return handle.tx.clone();
            }
            let (tx, mut rx) = mpsc::unbounded_channel::<WasmCommand>();
            let runtime = self.runtime.clone();
            let component = self.component.clone();
            let init_bus = bus.clone();
            let has_pump = self
                .manifest
                .provides
                .iter()
                .any(|cap| cap.name == "__ride_pump");
            let abort = wasm_executor()
                .spawn(async move {
                    let Ok((mut store, instance)) = runtime.instantiate(&component, init_bus).await
                    else {
                        return;
                    };
                    let instance = Arc::new(instance);
                    let _ = store
                        .run_concurrent(async move |accessor| {
                            if has_pump {
                                let inst = instance.clone();
                                let _ = accessor.spawn(async move |acc| {
                                    let _ = inst
                                        .call_call(acc, "__ride_pump".into(), Frame::empty())
                                        .await;
                                    Ok(())
                                });
                            }
                            while let Some(cmd) = rx.recv().await {
                                match cmd {
                                    WasmCommand::Call {
                                        bus,
                                        target,
                                        input,
                                        reply,
                                    } => {
                                        accessor.with(|mut access| access.get().bus = bus);
                                        let inst = instance.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = inst
                                                .call_call(acc, target, input)
                                                .await
                                                .map_err(|err| err.to_string())
                                                .and_then(|inner| inner);
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::Open {
                                        bus,
                                        target,
                                        input,
                                        tx,
                                        ready,
                                    } => {
                                        accessor.with(|mut access| access.get().bus = bus);
                                        let inst = instance.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let opened = inst
                                                .call_open(acc, target, input)
                                                .await
                                                .map_err(|err| err.to_string())
                                                .and_then(|inner| inner);
                                            match opened {
                                                Ok(reader) => {
                                                    let (done_tx, done_rx) =
                                                        tokio::sync::oneshot::channel();
                                                    let piped = acc
                                                        .with(|mut access| {
                                                            reader.pipe(
                                                                &mut access,
                                                                FrameConsumer {
                                                                    tx: tx.clone(),
                                                                    _done: done_tx,
                                                                },
                                                            )
                                                        })
                                                        .map_err(|err| err.to_string());
                                                    match piped {
                                                        Ok(()) => {
                                                            let _ = ready.send(Ok(()));
                                                            let _ = done_rx.await;
                                                        }
                                                        Err(err) => {
                                                            let _ = ready.send(Err(err));
                                                        }
                                                    }
                                                }
                                                Err(err) => {
                                                    let _ = ready.send(Err(err));
                                                }
                                            }
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::OnEvent {
                                        bus,
                                        topic,
                                        event,
                                        reply,
                                    } => {
                                        accessor.with(|mut access| access.get().bus = bus);
                                        let inst = instance.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = inst
                                                .call_on_event(acc, topic, event)
                                                .await
                                                .map_err(|err| err.to_string())
                                                .and_then(|inner| inner);
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                }
                            }
                        })
                        .await;
                })
                .abort_handle();
            *guard = Some(ActorHandle {
                tx: tx.clone(),
                _abort: AbortOnDrop(abort),
            });
            tx
        }
    }

    impl BusModule for WasmModule {
        fn manifest(&self) -> ModuleManifest {
            self.manifest.clone()
        }

        fn call(
            &self,
            bus: &Bus,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, String>> {
            let sender = self.sender(bus);
            let bus = bus.clone();
            let target = target.to_string();
            Box::pin(async move {
                let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::Call {
                        bus,
                        target,
                        input,
                        reply: reply_tx,
                    })
                    .map_err(|_| "wasm module actor stopped".to_string())?;
                reply_rx
                    .await
                    .map_err(|_| "wasm module call cancelled".to_string())?
            })
        }

        fn open(
            &self,
            bus: &Bus,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, String>>, String>> {
            let sender = self.sender(bus);
            let bus = bus.clone();
            let target = target.to_string();
            Box::pin(async move {
                let (tx, rx) = mpsc::unbounded_channel();
                let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::Open {
                        bus,
                        target,
                        input,
                        tx,
                        ready: ready_tx,
                    })
                    .map_err(|_| "wasm module actor stopped".to_string())?;
                ready_rx
                    .await
                    .map_err(|_| "wasm module open cancelled".to_string())??;
                Ok(stream::unfold(rx, |mut rx| async move {
                    let item = rx.recv().await?;
                    Some((item, rx))
                })
                .boxed())
            })
        }

        fn on_event(
            &self,
            bus: &Bus,
            topic: &str,
            event: Frame,
        ) -> BoxFuture<'_, Result<Frame, String>> {
            let sender = self.sender(bus);
            let bus = bus.clone();
            let topic = topic.to_string();
            Box::pin(async move {
                let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::OnEvent {
                        bus,
                        topic,
                        event,
                        reply: reply_tx,
                    })
                    .map_err(|_| "wasm module actor stopped".to_string())?;
                reply_rx
                    .await
                    .map_err(|_| "wasm module event cancelled".to_string())?
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Mutex;

    #[test]
    fn wit_protocol_is_purely_declarative_over_bus() {
        assert_eq!(PROTOCOL_VERSION, "0.1.0");
        assert!(WIT_DEFINITION.contains("package ride:kernel@0.1.0;"));
        assert!(WIT_DEFINITION.contains("interface bus"));
        assert!(WIT_DEFINITION.contains("export manifest: func() -> module-manifest"));
        assert!(!WIT_DEFINITION.contains("register-provider"));
        assert!(!WIT_DEFINITION.contains("register-tool"));
    }

    struct DeclarativeAllInOne {
        events_seen: Arc<Mutex<Vec<String>>>,
    }

    impl BusModule for DeclarativeAllInOne {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("all-in-one")
                .with_capability(Capability::provider("ai.stream"))
                .with_capability(Capability::tool("echo_tool", r#"{"type":"object"}"#))
                .with_capability(Capability::http("GET", "/api/health"))
                .with_subscriptions(["agent.boot", "agent.change", "agent.event"])
        }

        fn call(
            &self,
            _bus: &Bus,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, String>> {
            let target = target.to_string();
            Box::pin(async move {
                match target.as_str() {
                    "echo_tool" => {
                        let args: Value = input.decode()?;
                        Frame::json(&input.head, &format!("tool:{args}"))
                    }
                    "GET /api/health" => Frame::json("200", &json!({"ok": true})),
                    other => Err(format!("unknown target: {other}")),
                }
            })
        }

        fn open(
            &self,
            _bus: &Bus,
            target: &str,
            _input: Frame,
        ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, String>>, String>> {
            let target = target.to_string();
            Box::pin(async move {
                let frame = Frame::new("delta", format!("reply from {target}").into_bytes());
                Ok(stream::once(async move { Ok(frame) }).boxed())
            })
        }

        fn on_event(
            &self,
            _bus: &Bus,
            topic: &str,
            event: Frame,
        ) -> BoxFuture<'_, Result<Frame, String>> {
            self.events_seen.lock().unwrap().push(topic.to_string());
            let topic = topic.to_string();
            Box::pin(async move {
                if topic == "agent.boot" {
                    Frame::json("agent.boot", &vec!["booted"])
                } else {
                    Ok(event)
                }
            })
        }
    }

    #[tokio::test]
    async fn orchestrator_routes_provider_tool_http_and_lifecycle_from_declarative_bundle() {
        let events_seen = Arc::new(Mutex::new(Vec::new()));
        let bundle = Bundle::new("core-bundle", "0.1.0").with_module(DeclarativeAllInOne {
            events_seen: events_seen.clone(),
        });

        let orchestrator = Orchestrator::new().with_bundle(bundle);
        let bus = orchestrator.bus();

        assert_eq!(bus.catalog("provider").len(), 1);
        assert_eq!(bus.catalog("tool").len(), 1);
        assert_eq!(bus.catalog("http").len(), 1);

        let boot_out = bus.publish("agent.boot", Frame::empty()).await.unwrap();
        assert_eq!(boot_out.decode::<Vec<String>>().unwrap(), vec!["booted"]);
        bus.publish("agent.change", Frame::empty()).await.unwrap();
        bus.publish("agent.event", Frame::empty()).await.unwrap();
        assert_eq!(
            events_seen.lock().unwrap().as_slice(),
            &["agent.boot", "agent.change", "agent.event"]
        );

        let mut stream = bus.open("ai.stream", Frame::empty()).await.unwrap();
        let first = stream.next().await.unwrap().unwrap();
        assert_eq!(first.body, b"reply from ai.stream");

        let tool_resp = bus
            .call("echo_tool", Frame::json("c1", &json!({"k": "v"})).unwrap())
            .await
            .unwrap();
        assert_eq!(tool_resp.decode::<String>().unwrap(), r#"tool:{"k":"v"}"#);

        let http_resp = bus.call("GET /api/health", Frame::empty()).await.unwrap();
        assert_eq!(http_resp.head, "200");
        assert_eq!(http_resp.decode::<Value>().unwrap(), json!({"ok": true}));
    }

    #[test]
    fn kernel_orchestrator_ignores_client_ratatui_and_flutter_targeted_modules() {
        struct TargetModule(ModuleTarget);

        impl BusModule for TargetModule {
            fn manifest(&self) -> ModuleManifest {
                ModuleManifest::new("scoped")
                    .with_target(self.0)
                    .with_capability(Capability::service("scoped.op"))
            }
        }

        let kernel_orch = Orchestrator::new()
            .with_module(TargetModule(ModuleTarget::Client))
            .with_module(TargetModule(ModuleTarget::Ratatui))
            .with_module(TargetModule(ModuleTarget::Flutter));
        assert!(kernel_orch.bus().catalog("").is_empty());

        let client_orch = Orchestrator::for_client()
            .with_module(TargetModule(ModuleTarget::Kernel))
            .with_module(TargetModule(ModuleTarget::Client))
            .with_module(TargetModule(ModuleTarget::Ratatui));
        assert_eq!(client_orch.bus().catalog("").len(), 1);
    }

    #[tokio::test]
    async fn kernel_and_client_modules_sync_over_shared_duplex_link() {
        struct DaemonSyncModule;

        impl BusModule for DaemonSyncModule {
            fn manifest(&self) -> ModuleManifest {
                ModuleManifest::new("daemon-sync")
                    .with_capability(Capability::sync("sync.state"))
                    .with_subscriptions(["link.open", "link.frame:client.delta"])
            }

            fn on_event(
                &self,
                bus: &Bus,
                topic: &str,
                event: Frame,
            ) -> BoxFuture<'_, Result<Frame, String>> {
                let bus = bus.clone();
                let topic = topic.to_string();
                Box::pin(async move {
                    if topic == "link.open" {
                        bus.link_send(Frame::new("daemon.snapshot", b"v1".to_vec()))?;
                    } else if topic == "link.frame:client.delta" {
                        let mut ack = b"ack:".to_vec();
                        ack.extend_from_slice(&event.body);
                        bus.link_send(Frame::new("daemon.ack", ack))?;
                    }
                    Ok(event)
                })
            }
        }

        struct ClientSyncModule {
            log: Arc<Mutex<Vec<String>>>,
        }

        impl BusModule for ClientSyncModule {
            fn manifest(&self) -> ModuleManifest {
                ModuleManifest::client("client-sync")
                    .with_capability(Capability::sync("sync.state"))
                    .with_subscriptions(["link.frame:daemon.snapshot", "link.frame:daemon.ack"])
            }

            fn on_event(
                &self,
                bus: &Bus,
                topic: &str,
                event: Frame,
            ) -> BoxFuture<'_, Result<Frame, String>> {
                let bus = bus.clone();
                let topic = topic.to_string();
                let log = self.log.clone();
                Box::pin(async move {
                    let text = String::from_utf8_lossy(&event.body).into_owned();
                    log.lock().unwrap().push(format!("{topic}={text}"));
                    if topic == "link.frame:daemon.snapshot" {
                        bus.call("link.send", Frame::new("client.delta", b"op2".to_vec()))
                            .await?;
                    }
                    Ok(event)
                })
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let bundle = Bundle::new("full-sync-bundle", "0.1.0")
            .with_module(DaemonSyncModule)
            .with_module(ClientSyncModule { log: log.clone() });

        let daemon_orch = Orchestrator::new().with_bundle(bundle.clone());
        let client_orch = Orchestrator::for_client().with_bundle(bundle);

        let (d2c_tx, mut d2c_rx) = mpsc::unbounded_channel();
        let (c2d_tx, mut c2d_rx) = mpsc::unbounded_channel();
        daemon_orch.attach_link(d2c_tx);
        client_orch.attach_link(c2d_tx);

        daemon_orch.bus().link_open(Frame::empty()).await.unwrap();
        let snap = d2c_rx.recv().await.unwrap();
        client_orch.bus().link_receive(snap).await.unwrap();
        let delta = c2d_rx.recv().await.unwrap();
        daemon_orch.bus().link_receive(delta).await.unwrap();
        let ack = d2c_rx.recv().await.unwrap();
        client_orch.bus().link_receive(ack).await.unwrap();

        assert_eq!(
            log.lock().unwrap().as_slice(),
            &[
                "link.frame:daemon.snapshot=v1",
                "link.frame:daemon.ack=ack:op2",
            ]
        );
    }
}
