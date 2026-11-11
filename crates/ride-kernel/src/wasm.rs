//! Declarative WASIp3 protocol `ride:kernel@0.1.0`: [`Capability`],
//! [`ModuleManifest`], [`BundleManifest`], [`Frame`], [`Bus`], [`BusModule`],
//! [`Bundle`], [`Orchestrator`], and Wasmtime 50 Component Model bindings.
//!
//! Everything in Ride — the Agent Loop, Model Providers, Loro Storage, Tools,
//! and Daemon HTTP handlers — implements a single unified [`BusModule`]
//! contract matching `world module` in `wit/ride.wit`.
//!
//! Modules are 100% declarative: each exposes a pure [`BusModule::manifest`]
//! declaring the [`Capability`] endpoints it `provides` and the topics it
//! `subscribes` to. [`Orchestrator`] mounts one or more [`Bundle`]s, builds the
//! routing and subscription tables from their manifests, and gives every
//! module a [`Bus`] handle.

use crate::entry::Entry;
use crate::event::{Change, ChangeRecord, Event};
use crate::module::{Answer, Module, ProviderModule, Tool};
use crate::types::{ContentBlock, ModelConfig, Prompt, PromptDelta, Tool as ToolSpec};
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::error::Error;
use std::marker::PhantomData;
use std::path::Path;
use std::sync::{Arc, RwLock, Weak};
use tokio::sync::mpsc::{self, UnboundedSender};

/// The WIT protocol version of `ride:kernel`.
pub const PROTOCOL_VERSION: &str = "0.1.0";

/// The raw WIT source defining `ride:kernel@0.1.0` (WASIp3).
pub const WIT_DEFINITION: &str = include_str!("../wit/ride.wit");

fn default_protocol_version() -> String {
    PROTOCOL_VERSION.to_string()
}

/// The four strictly isolated host subjects that load and consume modules:
/// - `Kernel`: Daemon-side orchestration, agent loop, providers, tools, storage.
/// - `Client`: Shared local-first client state & Loro CRDT sync over the WebSocket link.
/// - `Ratatui`: Terminal UI declarative `TuiNode` rendering.
/// - `Flutter`: Desktop/mobile GUI declarative A2UI rendering.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleTarget {
    #[default]
    Kernel,
    Client,
    Ratatui,
    Flutter,
}

/// Per-target module artifact paths packaged inside a distributable [`Bundle`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleTargets {
    #[serde(default)]
    pub kernel: Vec<String>,
    #[serde(default)]
    pub client: Vec<String>,
    #[serde(default)]
    pub ratatui: Vec<String>,
    #[serde(default)]
    pub flutter: Vec<String>,
}

/// A declarative capability endpoint exposed by a [`BusModule`] on the kernel
/// [`Bus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capability {
    /// Capability category: `"agent"` | `"provider"` | `"tool"` | `"service"` | `"http"`.
    pub kind: String,
    /// Route name on the kernel bus, e.g. `"agent.send"`, `"ai.stream"`,
    /// `"tool.bash"`, `"doc.read"`, `"GET /api/agents"`.
    pub name: String,
    /// Declarative metadata or JSON Schema (e.g. serialized [`ToolSpec`]).
    #[serde(default)]
    pub meta: String,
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

    pub fn tool(spec: &ToolSpec) -> Self {
        let meta = serde_json::to_string(spec).unwrap_or_default();
        Self::new("tool", spec.name.to_string(), meta)
    }

    pub fn http(method: impl AsRef<str>, path: impl AsRef<str>) -> Self {
        Self::new("http", format!("{} {}", method.as_ref(), path.as_ref()), "")
    }
}

/// Declarative manifest of a single [`BusModule`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleManifest {
    pub name: String,
    #[serde(default = "default_protocol_version")]
    pub version: String,
    #[serde(default)]
    pub target: ModuleTarget,
    #[serde(default)]
    pub provides: Vec<Capability>,
    #[serde(default)]
    pub subscribes: Vec<String>,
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

/// Declarative manifest of a distributable [`Bundle`] containing modules
/// partitioned by target (`kernel`, `ratatui`, `flutter`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub name: String,
    #[serde(default = "default_protocol_version")]
    pub version: String,
    #[serde(default = "default_protocol_version")]
    pub protocol: String,
    #[serde(default)]
    pub targets: BundleTargets,
    #[serde(default)]
    pub modules: Vec<ModuleManifest>,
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

/// A universal payload frame routed across the kernel [`Bus`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub head: String,
    pub body: Vec<u8>,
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
///
/// The Agent Loop, Model Providers, Loro Storage, Tools, and Daemon HTTP
/// handlers all implement this single trait.
pub trait BusModule: Send + Sync + 'static {
    /// Pure declarative self-description read by the [`Orchestrator`] when
    /// mounting the module.
    fn manifest(&self) -> ModuleManifest;

    /// Handles a unary request routed to `target`.
    fn call(&self, bus: &Bus, target: &str, input: Frame) -> BoxFuture<'_, Result<Frame, String>> {
        let _ = (bus, input);
        let target = target.to_string();
        Box::pin(async move { Err(format!("unhandled call target `{target}`")) })
    }

    /// Opens a stream of [`Frame`]s routed to `target`.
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

    /// Handles an event published to `topic`. Returning a non-empty [`Frame`]
    /// allows pipeline-style topics (such as `"agent.boot"`) to transform the
    /// payload for subsequent subscribers.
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

    /// Adds a declarative [`BusModule`] to this bundle, recording its
    /// [`ModuleManifest`] in the bundle's manifest.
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
///
/// `Orchestrator` is parameterized by its host [`ModuleTarget`] (`Kernel` on
/// the daemon, `Client` on the local-first client). It mounts only modules
/// matching its target, builds the routing and subscription tables from each
/// module's declarative [`ModuleManifest`], and bridges the active duplex
/// WebSocket link (`"link.open"`, `"link.close"`, `"link.frame"`, `"link.send"`)
/// so daemon-side and client-side modules can synchronize state (such as Loro
/// CRDT updates) over a single shared socket.
#[derive(Clone, Default)]
pub struct Orchestrator {
    table: Arc<RwLock<RoutingTable>>,
}

/// Handle to the [`Orchestrator`]'s message and stream bus, passed to every
/// [`BusModule`] and usable by the host.
#[derive(Clone)]
pub struct Bus {
    table: Weak<RwLock<RoutingTable>>,
}

impl Orchestrator {
    pub fn new() -> Self {
        Self::for_target(ModuleTarget::Kernel)
    }

    /// Creates an [`Orchestrator`] for the `Client` host subject.
    pub fn for_client() -> Self {
        Self::for_target(ModuleTarget::Client)
    }

    /// Creates an [`Orchestrator`] that strictly accepts modules targeting `target`.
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

    /// Binds the outbound sender of the active duplex WebSocket link to this
    /// orchestrator, enabling any mounted module to push frames to the remote
    /// peer via `bus.link_send(frame)` or `bus.call("link.send", frame)`.
    pub fn attach_link(&self, egress: UnboundedSender<Frame>) {
        let senders = self
            .table
            .read()
            .expect("orchestrator lock")
            .link_senders
            .clone();
        senders.lock().expect("link lock").push(egress);
    }

    /// Detaches all outbound WebSocket link senders when the socket closes.
    pub fn detach_link(&self) {
        let senders = self
            .table
            .read()
            .expect("orchestrator lock")
            .link_senders
            .clone();
        senders.lock().expect("link lock").clear();
    }

    /// Shares this orchestrator's single duplex WebSocket link and parent
    /// capability catalog with `child`, so modules mounted on `child` can call
    /// workspace-level modules (such as `AiModule`) and send/receive over the
    /// same socket.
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

    /// Mounts all modules in `bundle` matching this orchestrator's [`ModuleTarget`].
    pub fn with_bundle(self, bundle: Bundle) -> Self {
        self.mount_bundle(bundle);
        self
    }

    /// Mounts a single declarative [`BusModule`].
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

    /// Returns a [`Bus`] handle connected to this orchestrator.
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

    /// Lists all capabilities matching `kind` (or every capability when `kind`
    /// is empty), including inherited capabilities from any parent orchestrator.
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

    /// Routes a unary call to the module that declared `target` (or pushes `input`
    /// onto the active duplex WebSocket link when `target == "link.send"`).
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

    /// Pushes `frame` onto the active duplex WebSocket link attached to this
    /// orchestrator (`Orchestrator::attach_link`).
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

    /// Delivers an inbound frame received from the duplex WebSocket link to
    /// modules subscribed to `"link.frame"` and `"link.frame:<head>"`.
    pub async fn link_receive(&self, frame: Frame) -> Result<Frame, String> {
        let specific = format!("link.frame:{}", frame.head);
        let frame = self.publish("link.frame", frame).await?;
        let frame = self.publish(&specific, frame).await?;
        for child in self.children() {
            let _ = Box::pin(child.link_receive(frame.clone())).await;
        }
        Ok(frame)
    }

    /// Notifies all modules subscribed to `"link.open"` that the duplex
    /// WebSocket link is established (`peer_meta` may carry initial version
    /// vectors or handshake state).
    pub async fn link_open(&self, peer_meta: Frame) -> Result<Frame, String> {
        let out = self.publish("link.open", peer_meta.clone()).await?;
        for child in self.children() {
            let _ = Box::pin(child.link_open(peer_meta.clone())).await;
        }
        Ok(out)
    }

    /// Notifies all modules subscribed to `"link.close"` that the duplex
    /// WebSocket link has disconnected.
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

    /// Opens a stream from the module that declared `target`.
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

    /// Publishes `event` to every module subscribed to `topic` in registration
    /// order, threading the returned [`Frame`] through each subscriber.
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

    /// Returns a [`ProviderModule`] that routes model streaming requests over
    /// this [`Bus`] to `target` (e.g. `"ai.stream"`).
    pub fn provider(&self, target: impl Into<String>) -> Arc<dyn ProviderModule> {
        let target = target.into();
        self.provider_named(target.clone(), target)
    }

    /// Returns a [`ProviderModule`] that routes model streaming requests over
    /// this [`Bus`] to `target` naming `provider` in the request frame.
    pub fn provider_named(
        &self,
        target: impl Into<String>,
        provider: impl Into<String>,
    ) -> Arc<dyn ProviderModule> {
        Arc::new(BusProvider {
            bus: self.clone(),
            target: target.into(),
            provider: provider.into(),
        })
    }

    /// Discovers all `kind == "tool"` capabilities declared on this [`Bus`] and
    /// returns [`Tool`] adapters that route calls to their declaring modules.
    pub fn tools(&self) -> Vec<Box<dyn Tool>> {
        self.catalog("tool")
            .into_iter()
            .filter_map(|cap| {
                let spec: ToolSpec = serde_json::from_str(&cap.meta).ok()?;
                Some(Box::new(BusTool {
                    bus: self.clone(),
                    target: cap.name,
                    spec,
                }) as Box<dyn Tool>)
            })
            .collect()
    }

    /// Returns a lifecycle [`Module<M>`] that publishes `"agent.boot"`,
    /// `"agent.change"`, and `"agent.event"` frames onto this [`Bus`].
    pub fn lifecycle<M>(&self) -> BusLifecycle<M> {
        BusLifecycle {
            bus: self.clone(),
            _meta: PhantomData,
        }
    }
}

/// Payload sent over the bus for a provider streaming request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusProviderRequest {
    #[serde(default)]
    pub provider: String,
    pub model: ModelConfig,
    pub session: String,
    pub prompts: Vec<Prompt>,
    pub tools: Vec<ToolSpec>,
}

struct BusProvider {
    bus: Bus,
    target: String,
    provider: String,
}

impl ProviderModule for BusProvider {
    fn stream(
        &self,
        model: &ModelConfig,
        session: &str,
        prompts: Vec<Prompt>,
        tools: Vec<ToolSpec>,
    ) -> BoxStream<'static, Result<PromptDelta, Box<dyn Error + Send + Sync>>> {
        let bus = self.bus.clone();
        let target = self.target.clone();
        let provider = self.provider.clone();
        let request = BusProviderRequest {
            provider: provider.clone(),
            model: model.clone(),
            session: session.to_string(),
            prompts,
            tools,
        };
        stream::once(async move {
            let frame = match Frame::json(&provider, &request) {
                Ok(frame) => frame,
                Err(err) => {
                    return stream::once(async move {
                        Err::<PromptDelta, Box<dyn Error + Send + Sync>>(err.into())
                    })
                    .boxed();
                }
            };
            match bus.open(&target, frame).await {
                Ok(frames) => frames
                    .map(|item| {
                        let frame =
                            item.map_err(|err| -> Box<dyn Error + Send + Sync> { err.into() })?;
                        frame
                            .decode::<PromptDelta>()
                            .map_err(|err| -> Box<dyn Error + Send + Sync> { err.into() })
                    })
                    .boxed(),
                Err(err) => stream::once(async move {
                    Err::<PromptDelta, Box<dyn Error + Send + Sync>>(err.into())
                })
                .boxed(),
            }
        })
        .flatten()
        .boxed()
    }
}

struct BusTool {
    bus: Bus,
    target: String,
    spec: ToolSpec,
}

impl Tool for BusTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn call(&self, id: &str, input: Value) -> BoxFuture<'_, Answer> {
        let bus = self.bus.clone();
        let target = self.target.clone();
        let id = id.to_string();
        Box::pin(async move {
            let req = Frame::json(&id, &input)
                .map_err(|err| -> Box<dyn Error + Send + Sync> { err.into() })?;
            let resp = bus
                .call(&target, req)
                .await
                .map_err(|err| -> Box<dyn Error + Send + Sync> { err.into() })?;
            let blocks: Vec<ContentBlock> = resp
                .decode()
                .map_err(|err| -> Box<dyn Error + Send + Sync> { err.into() })?;
            Ok(blocks)
        })
    }
}

/// Bridges [`Module<M>`] lifecycle hooks onto the [`Bus`] topics `"agent.boot"`,
/// `"agent.change"`, and `"agent.event"`.
pub struct BusLifecycle<M> {
    bus: Bus,
    _meta: PhantomData<fn() -> M>,
}

impl<M> Module<M> for BusLifecycle<M>
where
    M: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
{
    fn on_boot<'a>(&'a mut self, seed: &'a mut Vec<Entry<M>>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let input = Frame::json("agent.boot", seed)?;
            let out = self.bus.publish("agent.boot", input).await?;
            if !out.body.is_empty() {
                *seed = out.decode()?;
            }
            Ok(())
        })
    }

    fn on_change<'a>(&'a mut self, change: Change<'a, M>) -> BoxFuture<'a, Result<(), String>> {
        let owned = ChangeRecord::from(change);
        Box::pin(async move {
            let input = Frame::json("agent.change", &owned)?;
            self.bus.publish("agent.change", input).await?;
            Ok(())
        })
    }

    fn on_event(&mut self, event: &Event) {
        if let Ok(input) = Frame::json("agent.event", event) {
            let _ = futures::executor::block_on(self.bus.publish("agent.event", input));
        }
    }
}

/// Wraps any existing [`Tool`] as a declarative [`BusModule`] providing
/// `tool.<name>`.
pub struct ToolBusModule {
    tool: Box<dyn Tool>,
    route: String,
    spec: ToolSpec,
}

impl ToolBusModule {
    pub fn new(tool: Box<dyn Tool>) -> Self {
        let spec = tool.spec();
        let route = format!("tool.{}", spec.name);
        Self { tool, route, spec }
    }
}

impl BusModule for ToolBusModule {
    fn manifest(&self) -> ModuleManifest {
        let mut cap = Capability::tool(&self.spec);
        cap.name = self.route.clone();
        ModuleManifest::new(self.route.clone()).with_capability(cap)
    }

    fn call(
        &self,
        _bus: &Bus,
        _target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<Frame, String>> {
        Box::pin(async move {
            let args: Value = input.decode()?;
            let blocks = self
                .tool
                .call(&input.head, args)
                .await
                .map_err(|err| err.to_string())?;
            Frame::json(&input.head, &blocks)
        })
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
        });
    }

    use bindings::ride::kernel::types as wit_types;

    fn to_wit_frame(frame: Frame) -> wit_types::Frame {
        wit_types::Frame {
            head: frame.head,
            body: frame.body,
        }
    }

    fn from_wit_frame(frame: wit_types::Frame) -> Frame {
        Frame {
            head: frame.head,
            body: frame.body,
        }
    }

    fn to_wit_capability(cap: Capability) -> wit_types::Capability {
        wit_types::Capability {
            kind: cap.kind,
            name: cap.name,
            meta: cap.meta,
        }
    }

    fn from_wit_capability(cap: wit_types::Capability) -> Capability {
        Capability {
            kind: cap.kind,
            name: cap.name,
            meta: cap.meta,
        }
    }

    fn from_wit_manifest(manifest: wit_types::ModuleManifest) -> ModuleManifest {
        let target = match manifest.target {
            wit_types::ModuleTarget::Kernel => ModuleTarget::Kernel,
            wit_types::ModuleTarget::Client => ModuleTarget::Client,
            wit_types::ModuleTarget::Ratatui => ModuleTarget::Ratatui,
            wit_types::ModuleTarget::Flutter => ModuleTarget::Flutter,
        };
        ModuleManifest {
            name: manifest.name,
            version: manifest.version,
            target,
            provides: manifest
                .provides
                .into_iter()
                .map(from_wit_capability)
                .collect(),
            subscribes: manifest.subscribes,
        }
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

    impl bindings::ride::kernel::bus::Host for HostState {}

    impl<T: 'static> bindings::ride::kernel::bus::HostWithStore<T> for HasSelf<HostState> {
        async fn catalog(accessor: &Accessor<T, Self>, kind: String) -> Vec<wit_types::Capability> {
            let bus = HostState::bus(accessor);
            bus.catalog(&kind)
                .into_iter()
                .map(to_wit_capability)
                .collect()
        }

        async fn call(
            accessor: &Accessor<T, Self>,
            target: String,
            input: wit_types::Frame,
        ) -> Result<wit_types::Frame, String> {
            let bus = HostState::bus(accessor);
            let out = bus.call(&target, from_wit_frame(input)).await?;
            Ok(to_wit_frame(out))
        }

        async fn open(
            accessor: &Accessor<T, Self>,
            target: String,
            input: wit_types::Frame,
        ) -> Result<StreamReader<wit_types::Frame>, String> {
            let bus = HostState::bus(accessor);
            let stream = bus.open(&target, from_wit_frame(input)).await?;
            accessor
                .with(|mut access| StreamReader::new(&mut access, FrameProducer { stream }))
                .map_err(|err| err.to_string())
        }

        async fn publish(
            accessor: &Accessor<T, Self>,
            topic: String,
            event: wit_types::Frame,
        ) -> Result<wit_types::Frame, String> {
            let bus = HostState::bus(accessor);
            let out = bus.publish(&topic, from_wit_frame(event)).await?;
            Ok(to_wit_frame(out))
        }
    }

    struct FrameProducer {
        stream: BoxStream<'static, Result<Frame, String>>,
    }

    impl<D> StreamProducer<D> for FrameProducer {
        type Item = wit_types::Frame;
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
                    dst.set_buffer(Some(to_wit_frame(frame)));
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
        type Item = wit_types::Frame;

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
                if self.tx.send(Ok(from_wit_frame(item))).is_err() {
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

        /// Compiles a `.wasm` or `.wat` component implementing
        /// `ride:kernel/module@0.1.0` for `ModuleTarget::Kernel`.
        pub fn load_module(&self, bytes: impl AsRef<[u8]>) -> Result<WasmModule, String> {
            self.load_module_for(ModuleTarget::Kernel, bytes)
        }

        /// Compiles a `.wasm` or `.wat` component implementing
        /// `ride:kernel/module@0.1.0` and verifies that its declarative
        /// [`ModuleManifest::target`] matches `expected`.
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
                        let encoded = if wasmparser::Parser::is_core_wasm(raw) {
                            let mut encoder = wit_component::ComponentEncoder::default();
                            encoder
                                .validate(true)
                                .module(raw)
                                .map_err(|err| err.to_string())?;
                            if imports_wasip1(raw) {
                                encoder
                                    .adapter(
                                        wasi_preview1_component_adapter_provider::WASI_SNAPSHOT_PREVIEW1_ADAPTER_NAME,
                                        wasi_preview1_component_adapter_provider::WASI_SNAPSHOT_PREVIEW1_REACTOR_ADAPTER,
                                    )
                                    .map_err(|err| err.to_string())?;
                            }
                            Some(encoder.encode().map_err(|err| err.to_string())?)
                        } else {
                            None
                        };
                        let component_bytes = encoded.as_deref().unwrap_or(raw);
                        let comp = Component::new(&self.engine, component_bytes)
                            .map_err(|err| err.to_string())?;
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
            let wit_manifest = futures::executor::block_on(async {
                let (mut store, instance) = self.instantiate(&component, dummy_orch.bus()).await?;
                instance
                    .call_manifest(&mut store)
                    .await
                    .map_err(|err| err.to_string())
            })?;
            let manifest = from_wit_manifest(wit_manifest);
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

        /// Loads the kernel-targeted modules of a distributable [`Bundle`] from `dir`.
        pub async fn load_bundle_dir(&self, dir: &Path) -> Result<Bundle, String> {
            self.load_bundle_dir_for(ModuleTarget::Kernel, dir).await
        }

        /// Loads the modules matching `target` (`Kernel` or `Client`) from a
        /// distributable [`Bundle`] directory `dir`, strictly ignoring modules
        /// belonging to other host subjects.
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
            bindings::Module::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                .map_err(|err| err.to_string())?;
            let mut store = Store::new(&self.engine, HostState::new(bus));
            let instance = bindings::Module::instantiate_async(&mut store, component, &linker)
                .await
                .map_err(|err| err.to_string())?;
            Ok((store, instance))
        }
    }

    fn imports_wasip1(raw: &[u8]) -> bool {
        for payload in wasmparser::Parser::new(0).parse_all(raw).flatten() {
            if let wasmparser::Payload::ImportSection(reader) = payload {
                for import in reader.into_imports().flatten() {
                    if import.module == "wasi_snapshot_preview1" {
                        return true;
                    }
                }
            }
        }
        false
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
            let abort = tokio::spawn(async move {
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
                                    .call_call(
                                        acc,
                                        "__ride_pump".into(),
                                        to_wit_frame(Frame::empty()),
                                    )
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
                                            .call_call(acc, target, to_wit_frame(input))
                                            .await
                                            .map_err(|err| err.to_string())
                                            .and_then(|inner| inner)
                                            .map(from_wit_frame);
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
                                            .call_open(acc, target, to_wit_frame(input))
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
                                            .call_on_event(acc, topic, to_wit_frame(event))
                                            .await
                                            .map_err(|err| err.to_string())
                                            .and_then(|inner| inner)
                                            .map(from_wit_frame);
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

pub use host::{WasmModule, WasmRuntime, bindings};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Body;
    use crate::event::Status;
    use crate::types::Role;
    use schemars::r#gen::SchemaSettings;
    use schemars::schema::Schema;
    use serde_json::json;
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
        boot_entry: Entry<()>,
    }

    impl BusModule for DeclarativeAllInOne {
        fn manifest(&self) -> ModuleManifest {
            let schema = SchemaSettings::draft07()
                .into_generator()
                .into_root_schema_for::<Value>();
            let spec = ToolSpec {
                name: "echo_tool".into(),
                description: "Declarative tool".into(),
                input_schema: Schema::Object(schema.schema),
            };
            ModuleManifest::new("all-in-one")
                .with_capability(Capability::provider("ai.stream"))
                .with_capability(Capability::tool(&spec))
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
                        let blocks = vec![ContentBlock::Text {
                            text: format!("tool:{args}"),
                        }];
                        Frame::json(&input.head, &blocks)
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
                let delta = PromptDelta::Text(format!("reply from {target}"));
                let frame = Frame::json("delta", &delta)?;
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
            let boot_entry = self.boot_entry.clone();
            Box::pin(async move {
                if topic == "agent.boot" {
                    Frame::json("agent.boot", &vec![boot_entry])
                } else {
                    Ok(event)
                }
            })
        }
    }

    #[tokio::test]
    async fn orchestrator_routes_provider_tool_http_and_lifecycle_from_declarative_bundle() {
        let boot_entry = Entry::<()>::new(
            Body::Provider(Prompt::new(
                Role::User,
                vec![ContentBlock::Text {
                    text: "declarative boot".into(),
                }],
            )),
            None,
        );
        let events_seen = Arc::new(Mutex::new(Vec::new()));
        let bundle = Bundle::new("core-bundle", "0.1.0").with_module(DeclarativeAllInOne {
            events_seen: events_seen.clone(),
            boot_entry: boot_entry.clone(),
        });

        let orchestrator = Orchestrator::new().with_bundle(bundle);
        let bus = orchestrator.bus();

        // 1. Catalog discovery
        assert_eq!(bus.catalog("provider").len(), 1);
        assert_eq!(bus.catalog("tool").len(), 1);
        assert_eq!(bus.catalog("http").len(), 1);

        // 2. Lifecycle pub/sub over bus
        let mut lifecycle = bus.lifecycle::<()>();
        let mut seed = Vec::new();
        lifecycle.on_boot(&mut seed).await.unwrap();
        assert_eq!(seed, vec![boot_entry.clone()]);
        lifecycle
            .on_change(Change::Appended {
                entry: &boot_entry,
                after: None,
            })
            .await
            .unwrap();
        lifecycle.on_event(&Event::Status(Status::Idle));
        assert_eq!(
            events_seen.lock().unwrap().as_slice(),
            &["agent.boot", "agent.change", "agent.event"]
        );

        // 3. Provider streaming over bus
        let provider = bus.provider("ai.stream");
        let deltas: Vec<_> = provider
            .stream(
                &ModelConfig {
                    id: "m".into(),
                    max_output_tokens: 16,
                    effort: None,
                },
                "s",
                vec![],
                vec![],
            )
            .map(Result::unwrap)
            .collect()
            .await;
        assert_eq!(
            deltas,
            vec![PromptDelta::Text("reply from ai.stream".into())]
        );

        // 4. Tool execution over bus
        let tools = bus.tools();
        assert_eq!(tools.len(), 1);
        let out = tools[0].call("c1", json!({"k": "v"})).await.unwrap();
        assert_eq!(
            out,
            vec![ContentBlock::Text {
                text: r#"tool:{"k":"v"}"#.into()
            }]
        );

        // 5. Daemon HTTP route over the exact same bus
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

        let (daemon_tx, mut daemon_rx) = mpsc::unbounded_channel();
        let (client_tx, mut client_rx) = mpsc::unbounded_channel();
        daemon_orch.attach_link(daemon_tx);
        client_orch.attach_link(client_tx);

        // 1. Daemon link opens -> DaemonSyncModule sends "daemon.snapshot"
        daemon_orch.bus().link_open(Frame::empty()).await.unwrap();
        let to_client = daemon_rx.recv().await.unwrap();
        assert_eq!(to_client.head, "daemon.snapshot");

        // 2. Client receives "daemon.snapshot" -> ClientSyncModule sends "client.delta"
        client_orch.bus().link_receive(to_client).await.unwrap();
        let to_daemon = client_rx.recv().await.unwrap();
        assert_eq!(to_daemon.head, "client.delta");

        // 3. Daemon receives "client.delta" -> DaemonSyncModule sends "daemon.ack"
        daemon_orch.bus().link_receive(to_daemon).await.unwrap();
        let ack_to_client = daemon_rx.recv().await.unwrap();
        assert_eq!(ack_to_client.head, "daemon.ack");

        // 4. Client receives "daemon.ack"
        client_orch.bus().link_receive(ack_to_client).await.unwrap();

        assert_eq!(
            log.lock().unwrap().as_slice(),
            &[
                "link.frame:daemon.snapshot=v1",
                "link.frame:daemon.ack=ack:op2"
            ]
        );
    }
}
