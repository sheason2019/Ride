//! Declarative WASIp3 protocol `ride:kernel@0.1.0`: WIT-generated typed
//! records, together with the host-side `bundle.json` model ([`BundleManifest`], [`ModuleManifest`],
//! [`ModuleTarget`], [`ModulePhase`], [`DangerousPermission`]), [`Bus`],
//! [`BusModule`], [`Bundle`], [`Orchestrator`], and the Wasmtime 50 Component
//! Model runtime ([`WasmRuntime`]). Business UI/std contracts live in
//! `crates/ride-std/wit` and are bound by [`crate::std_bindings`].

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc::UnboundedSender;
pub use wasmtime::component::Val;
use wasmtime::component::{ComponentExportIndex, Resource};

pub use bindings::ride::kernel::{process, sys};
pub(crate) use host::ChannelConsumer;
pub use host::HostState;
pub use host::bindings::ride::kernel::types::BusError;

/// One strongly-typed call executed inside a module's concurrent store.
pub type InstanceTask = Box<
    dyn for<'a> FnOnce(
            &'a wasmtime::component::Accessor<HostState>,
            &'a wasmtime::component::Instance,
        ) -> BoxFuture<'a, Result<Box<dyn std::any::Any + Send>, BusError>>
        + Send,
>;
pub use host::run_command_component;
pub(crate) use host::wasm_executor;
pub use host::{WasmModule, WasmRuntime, bindings};

/// The WIT protocol version of `ride:kernel`.
pub const PROTOCOL_VERSION: &str = "0.1.0";

/// The raw WIT source defining `ride:kernel@0.1.0` (WASIp3).
pub const WIT_DEFINITION: &str = include_str!("../wit/kernel.wit");

fn default_protocol() -> String {
    PROTOCOL_VERSION.to_string()
}

/// The two strictly isolated host subjects that load and consume modules.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleTarget {
    #[default]
    Kernel,
    Client,
}

/// Deterministic onion execution phase: `intercept` -> `extension` -> `core`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModulePhase {
    Intercept,
    #[default]
    Extension,
    Core,
}

/// A host capability a bundle may explicitly ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DangerousPermission {
    /// Read and write the host filesystem through the `/host` mount.
    HostFs,
    /// Run host processes (`sys.bash` / `sys.stdio`).
    HostExec,
    /// Read host environment variables (never `PWD`).
    HostEnv,
    /// Reach the network through `wasi:http`.
    HostNet,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundlePermissions {
    #[serde(default)]
    pub dangerous: Vec<DangerousPermission>,
}

impl BundlePermissions {
    pub fn allows(&self, permission: DangerousPermission) -> bool {
        self.dangerous.contains(&permission)
    }
}

/// Declarative manifest of one module, loaded from `bundle.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleManifest {
    pub name: String,
    #[serde(default = "default_protocol")]
    pub version: String,
    #[serde(default)]
    pub target: ModuleTarget,
    #[serde(default)]
    pub phase: ModulePhase,
    /// Relative `.wasm` / `.wat` path inside the bundle; `None` for native modules.
    #[serde(default)]
    pub wasm: Option<String>,
    /// Outbound targets this module is allowed to emit (`call` / `open`) onto
    /// the bus.
    #[serde(default)]
    pub emits: Vec<String>,
    /// Inbound targets (exact names, `prefix.*` / `prefix:*`, or `*` for
    /// interceptors) routed to this module.
    #[serde(default)]
    pub accepts: Vec<String>,
    /// Connection channels this module may `listen` on.
    #[serde(default)]
    pub listens: Vec<String>,
}

impl ModuleManifest {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: PROTOCOL_VERSION.to_string(),
            target: ModuleTarget::Kernel,
            phase: ModulePhase::Extension,
            wasm: None,
            emits: Vec::new(),
            accepts: Vec::new(),
            listens: Vec::new(),
        }
    }

    pub fn client(name: impl Into<String>) -> Self {
        Self::new(name).with_target(ModuleTarget::Client)
    }

    pub fn with_target(mut self, target: ModuleTarget) -> Self {
        self.target = target;
        self
    }

    pub fn with_phase(mut self, phase: ModulePhase) -> Self {
        self.phase = phase;
        self
    }

    pub fn with_emit(mut self, pattern: impl Into<String>) -> Self {
        self.emits.push(pattern.into());
        self
    }

    pub fn with_emits<I, S>(mut self, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.emits.extend(patterns.into_iter().map(Into::into));
        self
    }

    pub fn with_accept(mut self, pattern: impl Into<String>) -> Self {
        self.accepts.push(pattern.into());
        self
    }

    pub fn with_accepts<I, S>(mut self, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.accepts.extend(patterns.into_iter().map(Into::into));
        self
    }

    /// Declare one network channel this module listens on.
    pub fn with_listen(mut self, channel: impl Into<String>) -> Self {
        self.listens.push(channel.into());
        self
    }
}

/// A distributable bundle manifest, loaded from `bundle.json` (never WIT).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub name: String,
    pub version: String,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    #[serde(default)]
    pub permissions: BundlePermissions,
    #[serde(default)]
    pub modules: Vec<ModuleManifest>,
}

impl BundleManifest {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            protocol: PROTOCOL_VERSION.to_string(),
            permissions: BundlePermissions::default(),
            modules: Vec::new(),
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let manifest: Self = serde_json::from_str(raw).map_err(|err| err.to_string())?;
        if manifest.protocol != PROTOCOL_VERSION {
            return Err(format!(
                "bundle `{}` targets kernel protocol `{}`, expected `{PROTOCOL_VERSION}`",
                manifest.name, manifest.protocol
            ));
        }
        for module in &manifest.modules {
            validate_module_patterns(module)?;
        }
        Ok(manifest)
    }
}

fn validate_module_patterns(module: &ModuleManifest) -> Result<(), String> {
    for iface in module.emits.iter().chain(&module.accepts) {
        if !valid_wit_interface(iface) {
            return Err(format!(
                "module `{}` has an invalid WIT interface `{iface}`",
                module.name
            ));
        }
    }
    Ok(())
}

fn valid_wit_interface(iface: &str) -> bool {
    if iface.is_empty() || iface.contains('*') {
        return false;
    }
    let Some((package, interface)) = iface.split_once('/') else {
        return false;
    };
    if package.is_empty() || interface.is_empty() || interface.contains('/') {
        return false;
    }
    let Some((namespace, name)) = package.split_once(':') else {
        return false;
    };
    if namespace.is_empty() || name.is_empty() || name.contains(':') {
        return false;
    }
    match interface.split_once('@') {
        Some((base, version)) => !base.is_empty() && !version.is_empty(),
        None => true,
    }
}

/// Whether two WIT interface names are Semver-compatible.
pub fn wit_interface_matches(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let Some((base_a, version_a)) = a.split_once('@') else {
        return false;
    };
    let Some((base_b, version_b)) = b.split_once('@') else {
        return false;
    };
    if base_a != base_b {
        return false;
    }
    let Some((major_a, minor_a, _)) = parse_wit_version(version_a) else {
        return false;
    };
    let Some((major_b, minor_b, _)) = parse_wit_version(version_b) else {
        return false;
    };
    if major_a == 0 || major_b == 0 {
        major_a == 0 && major_b == 0 && minor_a == minor_b
    } else {
        major_a == major_b
    }
}

fn parse_wit_version(version: &str) -> Option<(u64, u64, u64)> {
    let version = version
        .split_once('-')
        .map(|(version, _)| version)
        .unwrap_or(version);
    let version = version
        .split_once('+')
        .map(|(version, _)| version)
        .unwrap_or(version);
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Where a bundle's modules run and what they may reach.
#[derive(Debug, Clone)]
pub struct BundleContext {
    pub bundle_name: String,
    pub sandbox_dir: std::path::PathBuf,
    pub permissions: BundlePermissions,
    pub client_auth: Option<crate::auth::ClientCredential>,
    pub auth: Option<crate::auth::AuthGate>,
    pub paths: crate::host::RidePaths,
    pub allow_embedded_takeover: bool,
    pub remote_url: Option<String>,
    /// Which engine's bytes this instance was compiled from, when the bundle
    /// is the daemon's own. Carried per instance rather than looked up again at
    /// answer time: a swap puts a different engine on the table while the old
    /// one is still draining, and a fresh disk read would tell both of them the
    /// same thing. Empty for every other bundle.
    pub engine: Option<EngineIdentity>,
}

/// Which engine an instance is, as the host knows it when it prepares one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineIdentity {
    /// `installed`, `embedded`, or `override`.
    pub source: String,
    /// The file the bytes were read from, empty for the embedded copy.
    pub path: String,
}

impl BundleContext {
    pub fn new(
        bundle_name: impl Into<String>,
        sandbox_dir: impl Into<std::path::PathBuf>,
        permissions: BundlePermissions,
    ) -> Self {
        Self {
            bundle_name: bundle_name.into(),
            sandbox_dir: sandbox_dir.into(),
            permissions,
            client_auth: None,
            auth: None,
            paths: crate::host::RidePaths::default(),
            allow_embedded_takeover: false,
            remote_url: None,
            engine: None,
        }
    }

    pub fn with_engine(mut self, engine: EngineIdentity) -> Self {
        self.engine = Some(engine);
        self
    }

    pub fn with_auth(mut self, auth: crate::auth::AuthGate) -> Self {
        self.auth = Some(auth);
        self
    }

    pub fn with_paths(mut self, paths: crate::host::RidePaths) -> Self {
        self.paths = paths;
        self
    }

    pub fn with_client_auth(mut self, credential: crate::auth::ClientCredential) -> Self {
        self.client_auth = Some(credential);
        self
    }

    pub fn with_embedded_takeover(mut self, allow: bool) -> Self {
        self.allow_embedded_takeover = allow;
        self
    }

    pub fn with_remote_url(mut self, url: impl Into<String>) -> Self {
        self.remote_url = Some(url.into());
        self
    }

    pub fn allows(&self, permission: DangerousPermission) -> bool {
        self.permissions.allows(permission)
    }
}

impl BusError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: None,
            detail: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_request", message).with_status(400)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new("unauthorized", message).with_status(401)
    }

    pub fn not_found(target: impl AsRef<str>) -> Self {
        Self::new(
            "not_found",
            format!("no module handles `{}`", target.as_ref()),
        )
        .with_status(404)
    }

    pub fn trapped(module_name: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new("module_trapped", message)
            .with_status(500)
            .with_detail(module_name)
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

    pub fn is_unreachable(&self) -> bool {
        self.code == "daemon_unreachable"
    }
}

impl From<String> for BusError {
    fn from(message: String) -> Self {
        Self::internal(message)
    }
}

impl From<&str> for BusError {
    fn from(message: &str) -> Self {
        Self::internal(message)
    }
}

/// The unified declarative module interface for strongly-typed WIT exports.
pub trait BusModule: Send + Sync + 'static {
    fn manifest(&self) -> ModuleManifest;

    /// Which engine this instance is, when the module is the daemon's own
    /// engine: the identity the host prepared it with, carried per instance
    /// because a swap replaces the engine while the outgoing one drains.
    /// `None` for every other module — wasm actors answer through their
    /// bundle context, plain Rust modules are not an engine at all.
    fn engine_identity(&self) -> Option<EngineIdentity> {
        None
    }

    fn permissions(&self) -> BundlePermissions {
        BundlePermissions::default()
    }

    /// Call this module's `handle(channel, ctx)` listener entry point.
    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let _ = (bus, invocation);
        Box::pin(async {
            Err(format!(
                "module `{}` does not export a network listener",
                self.manifest().name
            ))
        })
    }

    fn run_instance(
        &self,
        bus: &Bus,
        task: InstanceTask,
    ) -> BoxFuture<'_, Result<Box<dyn std::any::Any + Send>, BusError>> {
        let _ = (bus, task);
        Box::pin(async { Err(BusError::not_found("instance")) })
    }

    /// The guest's `init(m)` hook, when it exports one: run on a replacement
    /// instance before the table swaps, and doubling as the swap's health
    /// probe — an error here keeps the mounted instance serving. `None` for a
    /// module with no hook, which mounts and swaps exactly as before.
    fn init(&self, bus: &Bus) -> BoxFuture<'_, Option<Result<(), String>>> {
        let _ = bus;
        Box::pin(async { None })
    }

    /// The guest's `teardown()` hook, when it exports one: run on a retiring
    /// instance after it drained, before its store is aborted.
    fn teardown(&self) -> BoxFuture<'_, Option<Result<(), String>>> {
        Box::pin(async { None })
    }

    /// Refuse new calls and wait (bounded by [`DRAIN_TIMEOUT`]) for the calls
    /// already running to finish. A no-op for modules without an instance.
    fn drain(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// A distributable package of declarative [`BusModule`]s.
#[derive(Clone)]
pub struct Bundle {
    manifest: BundleManifest,
    context: BundleContext,
    modules: Vec<Arc<dyn BusModule>>,
}

impl Default for Bundle {
    fn default() -> Self {
        Self::new("default", PROTOCOL_VERSION)
    }
}

impl Bundle {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            context: BundleContext::new(
                name.clone(),
                std::path::PathBuf::new(),
                BundlePermissions::default(),
            ),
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
            context: BundleContext::new(
                manifest.name.clone(),
                std::path::PathBuf::new(),
                manifest.permissions.clone(),
            ),
            manifest,
            modules: Vec::new(),
        })
    }

    pub fn with_context(mut self, context: BundleContext) -> Self {
        self.context = context;
        self
    }

    pub fn context(&self) -> &BundleContext {
        &self.context
    }

    pub fn with_module(mut self, module: impl BusModule) -> Self {
        self.add_module(module);
        self
    }

    pub fn add_module(&mut self, module: impl BusModule) -> &mut Self {
        self.modules.push(Arc::new(module));
        self
    }

    pub fn add_shared(&mut self, module: Arc<dyn BusModule>) -> &mut Self {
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

#[derive(Clone)]
struct ModuleEntry {
    module: Arc<dyn BusModule>,
    manifest: ModuleManifest,
    permissions: BundlePermissions,
    order: usize,
}

/// A module name mid-`init` or mid-drain: while it is in this set the host
/// refuses another swap or unmount of it, so a hook can never race the table
/// change it belongs to (or call back into its own retirement).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    Installing,
    Draining,
}

#[derive(Default)]
pub(crate) struct RoutingTable {
    target: ModuleTarget,
    modules: Vec<ModuleEntry>,
    /// The next stable onion position. Mounts take one, swaps keep theirs,
    /// removals leave a hole: positions are never renumbered.
    next_order: usize,
    lifecycle: HashMap<String, Lifecycle>,
}

/// The WIT interface a module implements to hear a channel.
pub const NETWORK_LISTENER_IFACE: &str = "ride:kernel/ride-network-guest@0.1.0";

/// The WIT interface carrying a module's optional lifecycle hooks.
pub const MODULE_LIFECYCLE_IFACE: &str = "ride:kernel/ride-module-guest@0.1.0";

/// How long a retiring instance's running calls get to finish before its
/// store is aborted anyway.
pub const DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// How long a retiring instance's `teardown` hook gets before the abort. The
/// budget is the drain's own: what it waits for is not actor-level calls
/// (those the drain already counted) but the guest's own in-flight work — a
/// turn an agent is still answering — which only the guest can see and only
/// `teardown` can wait for, so the hook carries the full allowance.
pub const TEARDOWN_TIMEOUT: std::time::Duration = DRAIN_TIMEOUT;

/// The context keys a socket frame travels under, the one contract the WIT
/// interfaces cannot spell out because they carry bytes, not shapes:
///
/// * inbound — the host reads a frame off a socket, opens the chain its
///   `channel` names and writes `peer` (the sender's `<machine>@<connect>`)
///   and `frame` (the text) into that chain;
/// * outbound — the guest opens a chain on [`EGRESS_CHANNEL`] and writes
///   `channel`, `frame`, and `to` (one receiver, absent for every live link).
///
/// `ride-std`'s `network` module writes the same names from the guest side.
pub const CHAIN_PEER: &str = "peer";
pub const CHAIN_FRAME: &str = "frame";
pub const CHAIN_CHANNEL: &str = "channel";
pub const CHAIN_TO: &str = "to";
/// The mark an emitter writes when its frame is an event for a stream some
/// instance owns, rather than a request seeking an answer. The one traffic a
/// draining instance still takes, and the one `network_steps` asks for with
/// `callback`.
pub const CHAIN_CALLBACK: &str = "callback";
/// The mark an emitter writes when its frame is a request that may still
/// belong to a conversation an instance now draining opened.
///
/// It is a third kind of traffic, and neither of the other two covers it: a
/// callback is a fan-out that nobody answers, while these five channels —
/// `agent::history`, `agent::config`, `agent::image-resolve`,
/// `agent::image-place`, and `core::tool-execute` — are request-and-answer,
/// and the answer has to come back. Across a swap the replacement has not
/// opened the conversation yet, so the only instance that can answer is the
/// one on its way out. So this mark asks for the draining instances *and*
/// keeps the `next` chain: a request, answered wherever it lands, by the one
/// instance that still holds what it asks about.
///
/// Marking every request this way would undo the drain's isolation — a new
/// business call would keep reviving a retired instance — which is why it is
/// written only by the caller that knows its frame continues a conversation
/// rather than starting one.
pub const CHAIN_CONTINUE: &str = "continue";

/// The channel only the host's own socket transport listens on, so a guest
/// emit reaches a wire and nothing else.
pub const EGRESS_CHANNEL: &str = "egress";

/// The channel the host announces a dead link on: `peer` names who went away.
pub const LINK_GONE_CHANNEL: &str = "link-gone";

/// The channel the host's transport refuses a write on when the link dialer
/// last heard a refusal: the frame is that refusal, as `sync-frame` JSON, so
/// the guest's session fails a request as the daemon answered it.
pub const LINK_ERROR_CHANNEL: &str = "link-error";

/// The channel the client's own dialer announces a fresh link on. Nothing
/// rides the frame — the arrival itself is the news — and what waits on a
/// link re-subscribes the moment it lands, instead of at the end of a
/// backoff.
pub const LINK_UP_CHANNEL: &str = "link-up";

/// The host-side meaning of a `context` handle: one chain's keyed bytes.
///
/// The bytes live in [`NetworkHub`], not in a store's `ResourceTable`, because
/// every listener sits in its own store. A `borrow` carries only the handle's
/// representation, so this type is a marker whose `rep` is the chain id.
pub struct NetworkContext;

/// The answer a listener gets when it calls `next` after its chain returned.
const CHAIN_FINISHED: &str = "the chain this context belongs to has already finished";

struct NetworkChain {
    channel: String,
    kv: HashMap<String, Vec<u8>>,
    /// The listeners this chain visits, in visit order.
    steps: Vec<Arc<dyn BusModule>>,
    /// How far down `steps` the chain has already travelled.
    cursor: usize,
    /// Set once `emit` returns: the chain is over, so a listener still holding
    /// a borrow of it must be told so rather than silently walk nothing.
    retired: bool,
}

/// One step of a chain: the module to call and the channel it is called on.
type ChainStep = (Arc<dyn BusModule>, String);

/// Every live chain, keyed by the representation carried in its `context`
/// handle. Chains are per-emit: two concurrent chains share nothing.
#[derive(Default)]
struct NetworkHub {
    chains: std::sync::Mutex<HashMap<u64, NetworkChain>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl NetworkHub {
    fn open(&self) -> u64 {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id,
                NetworkChain {
                    channel: String::new(),
                    kv: HashMap::new(),
                    steps: Vec::new(),
                    cursor: 0,
                    retired: false,
                },
            );
        id
    }

    fn close(&self, chain: u64) {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&chain);
    }

    fn get(&self, chain: u64, key: &str) -> Option<Vec<u8>> {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&chain)
            .and_then(|chain| chain.kv.get(key).cloned())
    }

    fn set(&self, chain: u64, key: String, value: Vec<u8>) {
        if let Some(chain) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
        {
            chain.kv.insert(key, value);
        }
    }

    /// Arm `chain` for one pass over `steps`.
    fn begin(
        &self,
        chain: u64,
        channel: &str,
        steps: Vec<Arc<dyn BusModule>>,
    ) -> Result<(), BusError> {
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        let live = chains
            .get_mut(&chain)
            .ok_or_else(|| BusError::new("gone", "network context is no longer live"))?;
        live.channel = channel.to_string();
        live.steps = steps;
        live.cursor = 0;
        live.retired = false;
        Ok(())
    }

    /// The module at `index`, or `None` when the chain has run out of them.
    /// The cursor moves past `index` first, so a `next` made from inside that
    /// listener resumes where this one left off.
    fn step(&self, chain: u64, index: usize) -> Result<Option<ChainStep>, BusError> {
        let mut chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        let live = chains
            .get_mut(&chain)
            .ok_or_else(|| BusError::new("gone", "network context is no longer live"))?;
        if live.retired {
            return Err(BusError::new("gone", CHAIN_FINISHED));
        }
        let Some(module) = live.steps.get(index).cloned() else {
            return Ok(None);
        };
        live.cursor = index + 1;
        Ok(Some((module, live.channel.clone())))
    }

    /// End the chain but keep its bytes: the guest that emitted still owns the
    /// handle and reads the result out of it afterwards.
    fn retire(&self, chain: u64) {
        if let Some(live) = self
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
        {
            live.steps.clear();
            live.cursor = 0;
            live.retired = true;
        }
    }

    /// Where the chain stands now: what a `next` from a listener resumes at.
    fn cursor(&self, chain: u64) -> Result<usize, BusError> {
        let chains = self.chains.lock().unwrap_or_else(|e| e.into_inner());
        let live = chains
            .get(&chain)
            .ok_or_else(|| BusError::new("gone", "network context is no longer live"))?;
        if live.retired {
            return Err(BusError::new("gone", CHAIN_FINISHED));
        }
        Ok(live.cursor)
    }
}

/// One `handle(channel, ctx)` call handed to a listener module. The module
/// borrows the chain's `context` out of its own store, so this carries the
/// chain id rather than a handle.
#[derive(Clone)]
pub struct ListenerInvocation {
    pub channel: String,
    pub chain_id: u64,
}

/// The pure microkernel orchestrator.
#[derive(Clone, Default)]
pub struct Orchestrator {
    table: Arc<RwLock<RoutingTable>>,
    middlewares: Arc<AtomicUsize>,
    connections: Arc<std::sync::Mutex<Option<crate::host::ConnectionHub>>>,
    network: Arc<NetworkHub>,
    loader: Option<Arc<crate::bundle::ModuleLoader>>,
    /// Modules swapped out but still draining, shared by every [`Bus`] this
    /// orchestrator hands out (see `Bus::draining`).
    draining: Arc<std::sync::Mutex<Vec<Arc<dyn BusModule>>>>,
}

/// Handle to the [`Orchestrator`]'s message and stream bus.
#[derive(Clone)]
pub struct Bus {
    table: Arc<RwLock<RoutingTable>>,
    middlewares: Arc<AtomicUsize>,
    connections: Arc<std::sync::Mutex<Option<crate::host::ConnectionHub>>>,
    network: Arc<NetworkHub>,
    /// The install surface's driver; absent on a bus nobody may install from.
    loader: Option<Arc<crate::bundle::ModuleLoader>>,
    /// Modules swapped out but still draining. They are off the table — new
    /// business goes to the replacement — but a callback chain (one whose
    /// emitter marked it so, see `open_network`) still reaches them: the
    /// stream a turn opened before the swap is the drain's own business, and
    /// its packets name the instance that owns them. Shared with the
    /// orchestrator, so every bus clone sees the same list.
    draining: Arc<std::sync::Mutex<Vec<Arc<dyn BusModule>>>>,
}

impl Orchestrator {
    pub fn new() -> Self {
        Self::for_target(ModuleTarget::Kernel)
    }

    pub fn for_client() -> Self {
        Self::for_target(ModuleTarget::Client)
    }

    pub fn for_target(target: ModuleTarget) -> Self {
        let orchestrator = Self {
            table: Arc::new(RwLock::new(RoutingTable {
                target,
                ..RoutingTable::default()
            })),
            middlewares: Arc::default(),
            connections: Arc::default(),
            network: Arc::default(),
            loader: None,
            draining: Arc::default(),
        };
        // The host owns the sockets in either subject, so every orchestrator
        // carries the transport that writes a guest's frames to them.
        orchestrator.mount_module(Arc::new(crate::transport::SocketTransport::for_target(
            target,
        )));
        orchestrator
    }

    pub fn target(&self) -> ModuleTarget {
        self.table.read().expect("orchestrator lock").target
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
        if let Err(err) = self.try_mount_bundle(bundle) {
            panic!("{err}");
        }
    }

    pub fn try_mount_bundle(&self, bundle: Bundle) -> Result<(), String> {
        for module in bundle.modules {
            self.try_mount_module(module)?;
        }
        Ok(())
    }

    pub fn mount_module(&self, module: Arc<dyn BusModule>) {
        if let Err(err) = self.try_mount_module(module) {
            panic!("{err}");
        }
    }

    pub fn try_mount_module(&self, module: Arc<dyn BusModule>) -> Result<(), String> {
        // A module aimed at the other target is not this table's business: it
        // mounts on its own, and skipping it here is not a failure.
        let manifest = module.manifest();
        if manifest.target != self.target() {
            return Ok(());
        }
        let mut table = self.table.write().expect("orchestrator lock");
        place(
            &mut table,
            &self.middlewares,
            module,
            manifest,
            Placement::Fresh,
        )
        .map(drop)
    }

    /// Replace the mounted module `name` with `module`: run the replacement's
    /// `init` first (its failure keeps the old instance serving), swap the
    /// table entry atomically in place, then drain, `teardown`, and abort the
    /// old instance in the background.
    pub async fn swap_module(&self, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        let bus = self.bus();
        lifecycle::swap(&bus, &self.middlewares, name, module).await
    }

    /// Remove the mounted module `name` from the table at once — its routes
    /// answer not-found from here on — then drain, `teardown`, and abort the
    /// instance in the background. Its onion position stays a hole.
    pub async fn unmount_module(&self, name: &str) -> Result<(), String> {
        let bus = self.bus();
        lifecycle::unmount(&bus, &self.middlewares, name).await
    }

    pub fn bus(&self) -> Bus {
        Bus {
            table: Arc::clone(&self.table),
            middlewares: Arc::clone(&self.middlewares),
            connections: Arc::clone(&self.connections),
            network: Arc::clone(&self.network),
            loader: self.loader.clone(),
            draining: Arc::clone(&self.draining),
        }
    }

    /// The shared connection hub once the core module has instantiated.
    pub fn connections(&self) -> Option<crate::host::ConnectionHub> {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Whether a middleware is mounted around the core modules: a client
    /// with one takes the dynamic onion, and one without a typed fast path.
    /// Mounts and retirements move the count both ways.
    pub fn has_middlewares(&self) -> bool {
        self.middlewares.load(Ordering::Acquire) > 0
    }
}

fn phase_rank(phase: ModulePhase) -> u8 {
    match phase {
        ModulePhase::Intercept => 0,
        ModulePhase::Extension => 1,
        ModulePhase::Core => 2,
    }
}

impl Bus {
    fn upgrade(&self) -> Result<Arc<RwLock<RoutingTable>>, BusError> {
        Ok(Arc::clone(&self.table))
    }

    /// Run the chain one inbound socket frame opens: every listener that
    /// declared `channel` sees `peer` and the frame's text in its context.
    /// The chain's final bytes come back with the result — a host-side
    /// observer reads what the listeners wrote (a lifecycle hook's proof).
    pub async fn deliver(
        &self,
        channel: &str,
        peer: &str,
        value: String,
    ) -> Result<HashMap<String, Vec<u8>>, String> {
        let chain = self.network.open();
        self.network
            .set(chain, CHAIN_PEER.to_string(), peer.as_bytes().to_vec());
        self.network
            .set(chain, CHAIN_FRAME.to_string(), value.into_bytes());
        let out = match self.open_network(chain, channel) {
            Ok(()) => self.run_network(chain, 0).await,
            Err(err) => Err(err),
        };
        self.network.retire(chain);
        let bytes = self
            .network
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
            .map(|live| std::mem::take(&mut live.kv))
            .unwrap_or_default();
        self.network.close(chain);
        out.map(|()| bytes)
    }

    /// Call a guest slice by channel: serialize the request into the frame,
    /// deliver it, and decode the listener's `response` write-back.
    pub async fn slice_call<Req, Resp>(&self, channel: &str, req: &Req) -> Result<Resp, BusError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        let frame = serde_json::to_vec(req).map_err(|e| BusError::internal(e.to_string()))?;
        let frame = String::from_utf8(frame).map_err(|e| BusError::internal(e.to_string()))?;
        let kv = self
            .deliver(channel, "peer", frame)
            .await
            .map_err(BusError::internal)?;
        if let Some(err) = kv.get("error") {
            let decoded: BusError =
                serde_json::from_slice(err).map_err(|e| BusError::internal(e.to_string()))?;
            return Err(decoded);
        }
        let raw = kv
            .get("response")
            .ok_or_else(|| BusError::internal(format!("channel `{channel}` wrote no response")))?;
        serde_json::from_slice(raw).map_err(|e| BusError::internal(e.to_string()))
    }

    /// What a chain holds under `key`: how a native listener reads the bytes a
    /// guest wrote before entering it.
    pub fn chain_value(&self, chain: u64, key: &str) -> Option<Vec<u8>> {
        self.network.get(chain, key)
    }

    /// Write a value into a live chain. A native listener uses this to hand a
    /// (possibly rewritten) `response` back to the emitter, the same way a
    /// guest listener does through its borrowed context.
    pub fn set_chain_value(&self, chain: u64, key: &str, value: impl Into<Vec<u8>>) {
        self.network.set(chain, key.to_string(), value.into());
    }

    /// Where a live chain stands: the step a native listener's `next` resumes
    /// at, after the listener that is currently running.
    pub fn chain_cursor(&self, chain: u64) -> Result<usize, BusError> {
        self.network.cursor(chain)
    }

    /// The socket hub an upgraded connection registered on, for the transport
    /// that writes a guest's frames to it.
    pub(crate) fn connections(&self) -> Option<crate::host::ConnectionHub> {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn caller_has_permission(&self, caller: &str, permission: DangerousPermission) -> bool {
        let Ok(table) = self.upgrade() else {
            return false;
        };
        let table = table.read().expect("orchestrator lock");
        table
            .modules
            .iter()
            .any(|entry| entry.manifest.name == caller && entry.permissions.allows(permission))
    }

    /// Run one chain from `step`: the listener there runs to completion, and if
    /// it calls `ctx.next()` this recurses into the following one before that
    /// `next` returns, which is what gives each listener its post phase.
    pub async fn run_network(&self, chain_id: u64, step: usize) -> Result<(), String> {
        let Some((module, channel)) = self
            .network
            .step(chain_id, step)
            .map_err(|err| err.message)?
        else {
            return Ok(());
        };
        let invocation = ListenerInvocation { channel, chain_id };
        let bus = self.clone();
        module.invoke_listener(&bus, invocation).await
    }

    /// Arm `chain_id` to walk `channel`'s listeners from the start. A request
    /// goes to the instances mounted now; only a callback — an event for a
    /// stream an instance already owns — also reaches the ones draining.
    pub fn open_network(&self, chain_id: u64, channel: &str) -> Result<(), String> {
        self.open_network_steps(chain_id, channel, false)
    }

    fn modules(&self) -> Result<Vec<Arc<dyn BusModule>>, BusError> {
        let table = self.upgrade()?;
        let table = table.read().expect("orchestrator lock");
        Ok(table
            .modules
            .iter()
            .map(|entry| entry.module.clone())
            .collect())
    }

    pub async fn run_instance<T: Send + 'static>(
        &self,
        iface: &str,
        task: InstanceTask,
    ) -> Result<T, BusError> {
        let module = self.modules()?.into_iter().find(|module| {
            module
                .manifest()
                .accepts
                .iter()
                .any(|accept| wit_interface_matches(accept, iface))
        });
        let Some(module) = module else {
            return Err(BusError::not_found(iface));
        };
        let boxed = module.run_instance(self, task).await?;
        boxed
            .downcast::<T>()
            .map(|value| *value)
            .map_err(|_| BusError::internal("instance result type mismatch"))
    }
}

#[path = "wasm/routing.rs"]
mod routing;
pub use routing::Route;

#[path = "lifecycle.rs"]
pub(crate) mod lifecycle;

pub use bus_view::Placement;
pub(crate) use bus_view::place;

/// The install surface's view of the table (the async lifecycle operations and
/// the read-only questions a caller cannot answer for itself). An inherent
/// `impl` must name the types this file defines, so it is included here while
/// its lines count against `bundle/`'s budget.
#[path = "bundle/bus_view.rs"]
mod bus_view;

mod host {
    use super::*;
    mod actor;
    /// The `sys` interface's host side: what the guest learns about the
    /// machine and its connection, plus the module-table resource's empty
    /// hook impl. Kept out of this file so the frozen file keeps shrinking.
    /// (`sys_env`, not `sys`: the bindgen module of that name is in scope.)
    #[path = "sys.rs"]
    mod sys_env;
    pub use actor::WasmModule;
    pub(super) use actor::placeholder_val;
    pub(crate) use actor::wasm_executor;
    use bindings::ride::kernel::types::BusError as TypedBusError;
    use bindings::ride::kernel::{process, sys};
    use std::pin::Pin;
    use std::sync::atomic::AtomicBool;
    use std::task::{Context, Poll};
    use wasmtime::component::{
        Accessor, Component, Destination, HasSelf, Instance, Linker, ResourceTable, Source,
        StreamConsumer, StreamProducer, StreamReader, StreamResult, TaskGroupHook, TaskGroupId,
    };
    use wasmtime::{Config, Engine, Store, StoreContextMut};
    use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

    pub mod bindings {
        wasmtime::component::bindgen!({
            path: "wit",
            world: "kernel-module",
            exports: { default: async },
            additional_derives: [
                PartialEq,
                serde::Serialize,
                serde::Deserialize,
            ],
            with: {
                "ride:kernel/ride-network-host.context": crate::wasm::NetworkContext,
            },
        });
    }

    pub struct HostState {
        bus: Bus,
        wasi: WasiCtx,
        http_ctx: wasmtime_wasi_http::WasiHttpCtx,
        http_hooks: RideHttpHooks,
        group_tracker: Arc<std::sync::Mutex<Option<TaskGroupId>>>,
        onion_hops: Arc<std::sync::Mutex<HashMap<TaskGroupId, ActiveOnionHop>>>,
        bundle_ctx: BundleContext,
        connections: crate::host::ConnectionHub,
        listener_index: Arc<std::sync::Mutex<Option<ComponentExportIndex>>>,
        table: ResourceTable,
    }

    /// The live network chain a task group is inside, so `ctx.next()` can
    /// resume it. Only the chain id is needed now that typed onion is gone.
    #[derive(Clone)]
    struct ActiveOnionHop {
        chain_id: u64,
    }

    struct TaskGroupTracker {
        current: Arc<std::sync::Mutex<Option<TaskGroupId>>>,
        onion_hops: Arc<std::sync::Mutex<HashMap<TaskGroupId, ActiveOnionHop>>>,
    }

    impl TaskGroupHook for TaskGroupTracker {
        fn handle_start(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
            let _ = id;
            Ok(())
        }

        fn handle_enter(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
            *self.current.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
            Ok(())
        }

        fn handle_exit(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
            let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
            if *current == Some(id) {
                *current = None;
            }
            Ok(())
        }

        fn handle_finish(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
            self.onion_hops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            Ok(())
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
            fut: Box<
                dyn std::future::Future<Output = Result<(), wasmtime_wasi_http::Error>> + Send,
            >,
        ) -> Box<
            dyn std::future::Future<
                    Output = Result<
                        (
                            http::Response<wasmtime_wasi_http::WasiBody>,
                            Box<
                                dyn std::future::Future<
                                        Output = Result<(), wasmtime_wasi_http::Error>,
                                    > + Send,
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
            // `wasmtime-wasi-http`'s p3 client handler polls this future once
            // and spawns it when pending, so the hyper connection is driven
            // even when the guest only reads the response body.
            Box::new(async move {
                use http_body_util::BodyExt;
                // Its client bounds a send only through the request options,
                // and its TLS handshake reads none of them: a connect that
                // hangs would hold the store forever. A send is over once the
                // first body byte lands, so connect and first byte bound it
                // together.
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
                                dyn std::future::Future<
                                        Output = Result<(), wasmtime_wasi_http::Error>,
                                    > + Send,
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
            listener_index: Option<ComponentExportIndex>,
            group_tracker: Arc<std::sync::Mutex<Option<TaskGroupId>>>,
            onion_hops: Arc<std::sync::Mutex<HashMap<TaskGroupId, ActiveOnionHop>>>,
        ) -> Self {
            let http_hooks = RideHttpHooks {
                allow_net: bundle_ctx.allows(DangerousPermission::HostNet),
                client_auth: bundle_ctx.client_auth.clone(),
            };
            let takeover_paths = bundle_ctx
                .allow_embedded_takeover
                .then(|| bundle_ctx.paths.clone());
            // The hub belongs to the host, not to one guest instance: a
            // replacement instantiation must keep the links already
            // registered on it (a swap replaces the module under live
            // sockets), so the first hub made is the one every instance
            // shares. Its uid is the identity the sockets were admitted
            // under; a fresh hub would strand every registered peer.
            let connections = bus
                .connections
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(|| {
                    crate::host::ConnectionHub::new(bundle_ctx.client_auth.clone(), takeover_paths)
                })
                .clone();
            let mut builder = WasiCtxBuilder::new();
            builder
                .allow_blocking_current_thread(true)
                .inherit_stdout()
                .inherit_stderr();
            if bundle_ctx.allows(DangerousPermission::HostEnv) {
                // `PWD` must not reach the guest: wasi-libc aliases the
                // preopen prefix to it, and a path exactly equal to `$PWD`
                // strips to an empty relative path, which `wasmtime-wasi`
                // refuses with ENOENT.
                for (k, v) in std::env::vars() {
                    if k != "PWD" {
                        builder.env(&k, &v);
                    }
                }
            }
            let _ = std::fs::create_dir_all(&bundle_ctx.sandbox_dir);
            let _ = builder.preopened_dir(&bundle_ctx.sandbox_dir, "/bundle", FsPerms::ReadWrite);
            builder.env("RIDE_BUNDLE_DIR", "/bundle");
            // Temp files must land under /host: the dispatch file tools read
            // host paths, so a guest-local /tmp would be invisible to them.
            // Point TMPDIR at the host's own temp dir through the /host mount.
            let host_tmp = std::env::temp_dir();
            #[cfg(windows)]
            let guest_tmp = {
                let raw = host_tmp.to_string_lossy().replace('\\', "/");
                let drive = raw.chars().next().unwrap_or('C');
                format!("/host/{}{}", drive, &raw[2..])
            };
            #[cfg(unix)]
            let guest_tmp = format!("/host{}", host_tmp.display());
            builder.env("TMPDIR", &guest_tmp);
            if bundle_ctx.allows(DangerousPermission::HostFs) {
                #[cfg(unix)]
                {
                    let _ = builder.preopened_dir("/", "/host", FsPerms::ReadWrite);
                }
                #[cfg(windows)]
                {
                    for letter in b'A'..=b'Z' {
                        let drive = char::from(letter);
                        let root = format!("{drive}:\\");
                        if Path::new(&root).is_dir() {
                            let _ = builder.preopened_dir(
                                &root,
                                format!("/host/{drive}"),
                                FsPerms::ReadWrite,
                            );
                        }
                    }
                }
            }
            let table = ResourceTable::new();
            Self {
                bus,
                wasi: builder.build(),
                http_ctx: wasmtime_wasi_http::WasiHttpCtx::new(),
                http_hooks,
                group_tracker,
                onion_hops,
                bundle_ctx,
                connections,
                listener_index: Arc::new(std::sync::Mutex::new(listener_index)),
                table,
            }
        }
    }

    impl bindings::ride::kernel::types::Host for HostState {}
    impl bindings::ride::kernel::sys::Host for HostState {}
    impl bindings::ride::kernel::process::Host for HostState {}
    impl bindings::ride::kernel::ride_network_host::Host for HostState {}

    impl bindings::ride::kernel::ride_network_host::HostContext for HostState {
        fn new(&mut self) -> Resource<NetworkContext> {
            Resource::new_own(self.bus.network.open() as u32)
        }

        fn get_value(&mut self, self_: Resource<NetworkContext>, key: String) -> Option<Vec<u8>> {
            self.bus.network.get(u64::from(self_.rep()), &key)
        }

        fn set_value(&mut self, self_: Resource<NetworkContext>, key: String, value: Vec<u8>) {
            self.bus.network.set(u64::from(self_.rep()), key, value);
        }

        fn drop(&mut self, rep: Resource<NetworkContext>) -> wasmtime::Result<()> {
            self.bus.network.close(u64::from(rep.rep()));
            Ok(())
        }
    }

    /// `next` resumes the chain where the listener running under this task
    /// group left it. Called outside a listening chain there is no hop and no
    /// channel, which is the guest's mistake, so it answers with an error.
    impl<T: 'static> bindings::ride::kernel::ride_network_host::HostContextWithStore<T>
        for HasSelf<HostState>
    {
        async fn next(
            accessor: &Accessor<T, Self>,
            self_: Resource<NetworkContext>,
        ) -> Result<(), String> {
            let (hop, bus) = accessor.with(|mut access| {
                let state = access.get();
                let hop = state
                    .group_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .and_then(|group| {
                        state
                            .onion_hops
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&group)
                            .cloned()
                    });
                (hop, state.bus.clone())
            });
            let hop =
                hop.ok_or_else(|| "`next` was called outside a listening chain".to_string())?;
            let _ = self_;
            let step = bus
                .network
                .cursor(hop.chain_id)
                .map_err(|err| err.message)?;
            bus.run_network(hop.chain_id, step).await
        }
    }

    impl<T: 'static> bindings::ride::kernel::process::HostWithStore<T> for HasSelf<HostState> {
        async fn spawn(
            accessor: &Accessor<T, Self>,
            req: process::SpawnRequest,
            stdin: Option<StreamReader<String>>,
        ) -> Result<StreamReader<process::ProcessEvent>, TypedBusError> {
            let allowed = accessor.with(|mut access| {
                access
                    .get()
                    .bundle_ctx
                    .allows(DangerousPermission::HostExec)
            });
            if !allowed {
                return Err(TypedBusError {
                    code: "forbidden".into(),
                    message: "bundle lacks dangerous permission `host_exec`".into(),
                    status: Some(403),
                    detail: None,
                });
            }
            let stdin = match stdin {
                None => None,
                Some(reader) => Some(
                    crate::std_bindings::pipe_stream(accessor, reader)
                        .map_err(|err| typed_internal(err.to_string()))?,
                ),
            };
            let stream = crate::host::spawn_process(req, stdin)
                .map_err(|err| typed_internal(err.to_string()))?;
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
                .map_err(|err| typed_internal(err.to_string()))
        }
    }

    impl<T: 'static + Send> bindings::ride::kernel::ride_network_host::HostWithStore<T>
        for HasSelf<HostState>
    {
        async fn emit(
            accessor: &Accessor<T, Self>,
            channel: String,
            ctx: Resource<NetworkContext>,
        ) -> Result<(), String> {
            let bus = accessor.with(|mut access| access.get().bus.clone());
            let chain_id = u64::from(ctx.rep());
            // The context is the chain, so a marker the emitter wrote is a
            // value on it. One rule reads them, and both this and a test go
            // through it.
            let route = bus.route_of(chain_id);
            match route {
                Route::Callback => {
                    // An event, not a request: every listener that declared
                    // the channel sees it — the mounted ones and the ones still
                    // draining, each of which may own streams the event
                    // belongs to. Nobody owns the chain, so there is no `next`
                    // to walk; the delivery is done when the last listener has
                    // seen it.
                    let steps = match bus.network_steps(&channel, true) {
                        Ok(steps) => steps,
                        Err(err) => return Err(err.message),
                    };
                    for module in steps {
                        let invocation = ListenerInvocation {
                            channel: channel.clone(),
                            chain_id,
                        };
                        let _ = module.invoke_listener(&bus, invocation).await;
                    }
                    bus.network.retire(chain_id);
                    Ok(())
                }
                Route::Continue | Route::Request => {
                    // A request walks the chain. `continue` only decides
                    // whether the instances still draining are among the
                    // steps, so the answer can come back from the one that
                    // still holds the conversation.
                    bus.open_network_steps(chain_id, &channel, route.reaches_draining())?;
                    let out = bus.run_network(chain_id, 0).await;
                    bus.network.retire(chain_id);
                    out
                }
            }
        }
    }

    fn typed_internal(message: impl Into<String>) -> TypedBusError {
        TypedBusError {
            code: "internal".into(),
            message: message.into(),
            status: None,
            detail: None,
        }
    }

    struct TypedProducer<T> {
        stream: BoxStream<'static, Result<T, BusError>>,
        on_error: Option<T>,
    }

    impl<D, T: Send + Sync + Unpin + 'static> StreamProducer<D> for TypedProducer<T> {
        type Item = T;
        type Buffer = Option<T>;

        fn poll_produce<'a>(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            _store: StoreContextMut<'a, D>,
            mut dst: Destination<'a, Self::Item, Self::Buffer>,
            finish: bool,
        ) -> Poll<wasmtime::Result<StreamResult>> {
            let this = self.get_mut();
            match this.stream.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(item))) => {
                    dst.set_buffer(Some(item));
                    Poll::Ready(Ok(StreamResult::Completed))
                }
                Poll::Ready(Some(Err(_))) => match this.on_error.take() {
                    Some(item) => {
                        dst.set_buffer(Some(item));
                        Poll::Ready(Ok(StreamResult::Completed))
                    }
                    None => Poll::Ready(Ok(StreamResult::Dropped)),
                },
                Poll::Ready(None) => Poll::Ready(Ok(StreamResult::Dropped)),
                Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => Poll::Pending,
            }
        }
    }

    pub(crate) struct ChannelConsumer<T> {
        pub(crate) tx: UnboundedSender<T>,
    }

    impl<T: wasmtime::component::Lift + Send + Sync + 'static, S> StreamConsumer<S>
        for ChannelConsumer<T>
    {
        type Item = T;

        fn poll_consume(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            mut store: StoreContextMut<S>,
            mut source: Source<'_, Self::Item>,
            _finish: bool,
        ) -> Poll<wasmtime::Result<StreamResult>> {
            let count = source.remaining(&mut store).max(1);
            let mut batch = Vec::with_capacity(count);
            source.read(&mut store, &mut batch)?;
            for item in batch {
                if self.tx.send(item).is_err() {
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

        /// Compiles (or reuses) a component and remembers the manifest and
        /// bundle context it will be instantiated with. No Wasm is run here:
        /// the single real instantiation happens on the first request.
        pub fn prepare_module(
            &self,
            manifest: ModuleManifest,
            bundle_ctx: BundleContext,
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
                match cache.get(&hash).cloned() {
                    Some(comp) => comp,
                    None => {
                        let comp = self.compile_component(raw, hash)?;
                        cache.insert(hash, comp.clone());
                        comp
                    }
                }
            };
            let listener_index = component
                .get_export_index(None, NETWORK_LISTENER_IFACE)
                .and_then(|iface| component.get_export_index(Some(&iface), "handle"));
            let hooks = component.get_export_index(None, MODULE_LIFECYCLE_IFACE);
            let hook_index = |name: &str| {
                hooks
                    .as_ref()
                    .and_then(|iface| component.get_export_index(Some(iface), name))
            };
            let init_index = hook_index("init");
            let teardown_index = hook_index("teardown");
            Ok(WasmModule {
                runtime: self.clone(),
                component,
                manifest,
                bundle_ctx,
                listener_index,
                init_index,
                teardown_index,
                draining: Arc::new(AtomicBool::new(false)),
                active: Arc::new(AtomicUsize::new(0)),
                retired: Arc::new(tokio::sync::Notify::new()),
                finished: Arc::new(AtomicBool::new(false)),
                actor: std::sync::Mutex::new(None),
            })
        }

        /// Compiles `raw`, reusing the on-disk cwasm cache for anything big
        /// enough that compiling it again would be felt. A cache file that no
        /// longer loads is ignored, not trusted: `deserialize_file` fails on a
        /// cwasm this engine cannot run.
        fn compile_component(&self, raw: &[u8], hash: u64) -> Result<Component, String> {
            let big = raw.len() > 256 * 1024;
            let cwasm_path = std::env::temp_dir().join(format!("ride-wasm-v50-{hash:016x}.cwasm"));
            // SAFETY: the file is this crate's own compile cache, named by the
            // hash of the bytes it was made from.
            let cached = (big && cwasm_path.is_file())
                .then(|| unsafe { Component::deserialize_file(&self.engine, &cwasm_path) })
                .and_then(Result::ok);
            if let Some(comp) = cached {
                return Ok(comp);
            }
            let comp = Component::new(&self.engine, raw).map_err(|err| err.to_string())?;
            if big && let Ok(serialized) = comp.serialize() {
                let tmp = cwasm_path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
                if std::fs::write(&tmp, serialized).is_ok() {
                    let _ = std::fs::rename(&tmp, &cwasm_path);
                }
            }
            Ok(comp)
        }

        pub async fn load_bundle_dir(
            &self,
            dir: &Path,
            sandbox_dir: &Path,
        ) -> Result<Bundle, String> {
            self.load_bundle_dir_for(ModuleTarget::Kernel, dir, sandbox_dir)
                .await
        }

        pub async fn load_bundle_dir_for(
            &self,
            target: ModuleTarget,
            dir: &Path,
            sandbox_dir: &Path,
        ) -> Result<Bundle, String> {
            let raw = tokio::fs::read_to_string(dir.join("bundle.json"))
                .await
                .map_err(|err| format!("{}: {err}", dir.join("bundle.json").display()))?;
            let manifest = BundleManifest::parse(&raw)?;
            let context = BundleContext::new(
                manifest.name.clone(),
                sandbox_dir.to_path_buf(),
                manifest.permissions.clone(),
            );
            let mut bundle = Bundle::from_manifest(manifest.clone())?.with_context(context.clone());
            for module in manifest
                .modules
                .into_iter()
                .filter(|module| module.target == target)
            {
                let Some(wasm) = module.wasm.as_deref() else {
                    continue;
                };
                let path = dir.join(wasm);
                let bytes = tokio::fs::read(&path)
                    .await
                    .map_err(|err| format!("{}: {err}", path.display()))?;
                let prepared = self.prepare_module(module, context.clone(), &bytes)?;
                bundle.add_module(prepared);
            }
            Ok(bundle)
        }

        pub fn load_bundle_dir_for_sync(
            &self,
            target: ModuleTarget,
            dir: &Path,
            sandbox_dir: &Path,
            client_auth: Option<crate::auth::ClientCredential>,
        ) -> Result<Bundle, String> {
            let raw = std::fs::read_to_string(dir.join("bundle.json"))
                .map_err(|err| format!("{}: {err}", dir.join("bundle.json").display()))?;
            let manifest = BundleManifest::parse(&raw)?;
            let mut context = BundleContext::new(
                manifest.name.clone(),
                sandbox_dir.to_path_buf(),
                manifest.permissions.clone(),
            );
            if let Some(credential) = client_auth {
                context = context.with_client_auth(credential);
            }
            let mut bundle = Bundle::from_manifest(manifest.clone())?.with_context(context.clone());
            for module in manifest
                .modules
                .into_iter()
                .filter(|module| module.target == target)
            {
                let Some(wasm) = module.wasm.as_deref() else {
                    continue;
                };
                let path = dir.join(wasm);
                let bytes =
                    std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
                let prepared = self.prepare_module(module, context.clone(), &bytes)?;
                bundle.add_module(prepared);
            }
            Ok(bundle)
        }

        async fn instantiate(
            &self,
            component: &Component,
            bus: Bus,
            bundle_ctx: &BundleContext,
            listener_index: Option<ComponentExportIndex>,
        ) -> Result<(Store<HostState>, Instance), String> {
            let mut linker = Linker::<HostState>::new(&self.engine);
            wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(|err| err.to_string())?;
            wasmtime_wasi::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
            wasmtime_wasi_http::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
            bindings::KernelModule::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                .map_err(|err| err.to_string())?;
            let tracker = Arc::new(std::sync::Mutex::new(None));
            let onion_hops = Arc::new(std::sync::Mutex::new(HashMap::new()));
            let mut store = Store::new(
                &self.engine,
                HostState::new(
                    bus,
                    bundle_ctx.clone(),
                    listener_index,
                    tracker.clone(),
                    onion_hops.clone(),
                ),
            );
            store.task_group_hook(TaskGroupTracker {
                current: tracker,
                onion_hops,
            });
            let instance = linker
                .instantiate_async(&mut store, component)
                .await
                .map_err(|err| err.to_string())?;
            Ok((store, instance))
        }
    }

    /// The parts every test-probe call instantiates from: one per harness
    /// run, so each call names the probe rather than six borrowed pieces.
    struct TestProbe<'a> {
        runtime: &'a WasmRuntime,
        component: &'a Component,
        bundle_ctx: &'a BundleContext,
        bus: &'a Bus,
    }

    /// Instantiate a fresh instance and call one test-probe export. A fresh
    /// instance per test is what isolates failures: the guest is panic=abort,
    /// so a failing assertion kills only its own instance, not the suite.
    async fn invoke_test_export(
        probe: &TestProbe<'_>,
        iface: &ComponentExportIndex,
        export: &str,
        params: Vec<Val>,
    ) -> Result<Vec<Val>, String> {
        let func_idx = probe
            .component
            .get_export_index(Some(iface), export)
            .ok_or_else(|| format!("test-probe exports no {export}"))?;
        let (mut store, instance) = probe
            .runtime
            .instantiate(probe.component, probe.bus.clone(), probe.bundle_ctx, None)
            .await?;
        let instance = Arc::new(instance);
        let outcome = store
            .run_concurrent(async move |accessor| {
                let func = accessor
                    .with(|mut store| instance.get_func(&mut store, func_idx))
                    .ok_or_else(|| wasmtime::Error::msg("export is not callable"))?;
                let mut results: Vec<Val> = accessor.with(|store| {
                    func.ty(store)
                        .results()
                        .map(|ty| placeholder_val(&ty))
                        .collect()
                });
                let call = accessor.with(|mut store| {
                    func.start_call_concurrent(&mut store, &params, &mut results)
                })?;
                func.finish_call_concurrent(&accessor, call).await?;
                Ok::<_, wasmtime::Error>(results)
            })
            .await;
        match outcome {
            Ok(Ok(results)) => Ok(results),
            Ok(Err(err)) | Err(err) => Err(err.to_string()),
        }
    }

    /// Host the ride-std test harness on the production wasmtime host and run
    /// every registered test, each in its own instance. Returns the number of
    /// failures (0 = all passed). Test-only path.
    pub async fn run_command_component(
        wasm_bytes: &[u8],
        sandbox_dir: &Path,
    ) -> Result<i32, String> {
        let runtime = WasmRuntime::new()?;
        let mut manifest = ModuleManifest::new("ride-std-tests");
        manifest.emits = vec![
            "ride:kernel/sys@0.1.0".into(),
            "ride:kernel/process@0.1.0".into(),
            "ride:kernel/ride-network-host@0.1.0".into(),
            "ride:std/prompt-ingest@0.1.0".into(),
            "ride:std/turn-prepare@0.1.0".into(),
            "ride:std/provider-request@0.1.0".into(),
            "ride:std/tool-catalog@0.1.0".into(),
            "ride:std/tool-execute@0.1.0".into(),
            "ride:std/slash@0.1.0".into(),
            "ride:std/chat@0.1.0".into(),
            "ride:std/agents@0.1.0".into(),
        ];
        manifest.accepts = vec![
            "ride:std/workspace-open@0.1.0".into(),
            "ride:std/prompt-ingest@0.1.0".into(),
            "ride:std/turn-prepare@0.1.0".into(),
            "ride:std/provider-request@0.1.0".into(),
            "ride:std/tool-catalog@0.1.0".into(),
            "ride:std/tool-execute@0.1.0".into(),
            "ride:kernel/ride-network-guest@0.1.0".into(),
        ];
        manifest.listens = vec![
            "models".into(),
            "agents".into(),
            "dispatch".into(),
            "agent-events".into(),
            "rpc".into(),
            LINK_GONE_CHANNEL.into(),
            LINK_ERROR_CHANNEL.into(),
        ];
        let permissions = BundlePermissions {
            dangerous: vec![
                DangerousPermission::HostFs,
                DangerousPermission::HostExec,
                DangerousPermission::HostEnv,
                DangerousPermission::HostNet,
            ],
        };
        let ctx = BundleContext::new("ride-std-tests", sandbox_dir.to_path_buf(), permissions);
        let module = runtime.prepare_module(manifest, ctx, wasm_bytes)?;
        let iface_name = module
            .component
            .component_type()
            .exports(&runtime.engine)
            .map(|(name, _)| name.to_string())
            .find(|name| name.starts_with("ride:std/test-probe"))
            .ok_or_else(|| "harness exports no test-probe".to_string())?;
        let iface = module
            .component
            .get_export_index(None, &iface_name)
            .ok_or_else(|| "harness exports no test-probe".to_string())?;

        let component = module.component.clone();
        let bundle_ctx = module.bundle_ctx.clone();
        // Register the harness module so its network channels route back to its
        // own listeners, exactly as the production host does.
        let bus = Orchestrator::new().with_module(module).bus();
        let probe = TestProbe {
            runtime: &runtime,
            component: &component,
            bundle_ctx: &bundle_ctx,
            bus: &bus,
        };
        let counted = invoke_test_export(&probe, &iface, "count", vec![]).await?;
        let count = match counted.first() {
            Some(Val::U32(n)) => *n,
            _ => return Err("test-probe count did not answer".into()),
        };

        let mut failures = 0i32;
        for i in 0..count {
            let outcome = invoke_test_export(&probe, &iface, "run-one", vec![Val::U32(i)]).await;
            let passed = matches!(
                outcome.as_deref().map(|r| r.first()),
                Ok(Some(Val::Result(Ok(_))))
            );
            if passed {
                if let Ok(results) = &outcome
                    && let Some(Val::Result(Ok(name))) = results.first()
                {
                    println!("ok   {name:?}");
                }
            } else {
                failures += 1;
                let name = invoke_test_export(&probe, &iface, "name", vec![Val::U32(i)])
                    .await
                    .ok()
                    .and_then(|r| r.first().cloned())
                    .map(|v| format!("{v:?}"))
                    .unwrap_or_else(|| format!("test #{i}"));
                let why = outcome.err().unwrap_or_else(|| "assertion failed".into());
                println!("FAIL {name}: {why}");
            }
        }
        println!("{} passed, {failures} failed", count as i32 - failures);
        Ok(failures)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::std_bindings::ride::std::view::{CommandScope, SlashCommand};
    use std::sync::Mutex;

    #[test]
    fn wit_protocol_is_purely_typed_without_bus_frames() {
        assert_eq!(PROTOCOL_VERSION, "0.1.0");
        assert!(WIT_DEFINITION.contains("package ride:kernel@0.1.0;"));
        assert!(!WIT_DEFINITION.contains("interface bus"));
        assert!(!WIT_DEFINITION.contains("record frame"));
        assert!(!WIT_DEFINITION.contains("call-context"));
        assert!(!WIT_DEFINITION.contains("export manifest"));
        assert!(!WIT_DEFINITION.contains("capability"));
        assert!(!WIT_DEFINITION.contains("catalog"));
        assert!(!WIT_DEFINITION.contains("register-provider"));
        assert!(!WIT_DEFINITION.contains("register-tool"));
        assert!(!WIT_DEFINITION.contains("chat-row"));
        assert!(!WIT_DEFINITION.contains("interface ui"));
        assert!(!WIT_DEFINITION.contains("interface client"));
        assert!(!WIT_DEFINITION.contains("interface workspace"));
        assert_eq!(
            WIT_DEFINITION,
            include_str!("../../ride-std/wit/deps/kernel.wit")
        );
        let ui = include_str!("../../ride-std/wit/view.wit");
        assert!(ui.contains("record prompt-view"));
        assert!(!ui.contains("package ride:kernel"));
    }

    #[test]
    fn wit_interface_names_match_with_semver_rules() {
        assert!(wit_interface_matches(
            "test:onion/limit@0.1.0",
            "test:onion/limit@0.1.9"
        ));
        assert!(wit_interface_matches(
            "test:onion/limit@1.0.0",
            "test:onion/limit@1.4.2"
        ));
        assert!(!wit_interface_matches(
            "test:onion/limit@0.1.0",
            "test:onion/limit@0.2.0"
        ));
        assert!(!wit_interface_matches(
            "test:onion/limit@1.0.0",
            "test:onion/limit@2.0.0"
        ));
        assert!(!wit_interface_matches(
            "test:onion/limit",
            "test:onion/limit@0.1.0"
        ));
    }

    /// A listener stand-in that records its visits and can call `next`, short
    /// circuit, fail, or emit a chain of its own.
    #[derive(Clone)]
    pub(super) enum NetworkBehavior {
        WriteThenNext(&'static str, &'static str),
        WriteOnly(&'static str, &'static str),
        Fail(&'static str),
        CatchThenNext(&'static str),
        EmitThenNext(&'static str),
        /// Write before `next`, write again after it returns: the post phase.
        WrapWrite(&'static str, &'static str, &'static str),
        /// Write this chain's own id, so concurrent chains stay distinguishable.
        WriteChainId(&'static str),
        /// Read the request frame, reverse its bytes, and write them back as
        /// `response` — a native stand-in for a guest slice's echo.
        ReverseFrame,
        /// Emit an inner chain, finish it, then continue the outer one.
        NestedThenContinue,
    }

    pub(super) struct TestListenerModule {
        name: &'static str,
        phase: ModulePhase,
        listens: Vec<String>,
        behavior: NetworkBehavior,
        visits: Arc<Mutex<Vec<String>>>,
    }

    impl BusModule for TestListenerModule {
        fn manifest(&self) -> ModuleManifest {
            let mut manifest = ModuleManifest::new(self.name).with_phase(self.phase);
            for channel in &self.listens {
                manifest = manifest.with_listen(channel);
            }
            manifest
        }

        fn invoke_listener(
            &self,
            bus: &Bus,
            invocation: ListenerInvocation,
        ) -> BoxFuture<'_, Result<(), String>> {
            self.visits
                .lock()
                .unwrap()
                .push(format!("{}:{}", self.name, invocation.channel));
            let behavior = self.behavior.clone();
            let bus = bus.clone();
            Box::pin(async move {
                let chain = invocation.chain_id;
                match behavior {
                    NetworkBehavior::WriteThenNext(key, value) => {
                        bus.network
                            .set(chain, key.to_string(), value.as_bytes().to_vec());
                        let step = bus.network.cursor(chain).map_err(|err| err.message)?;
                        bus.run_network(chain, step).await?;
                        Ok(())
                    }
                    NetworkBehavior::WriteOnly(key, value) => {
                        bus.network
                            .set(chain, key.to_string(), value.as_bytes().to_vec());
                        Ok(())
                    }
                    NetworkBehavior::Fail(message) => Err(message.to_string()),
                    NetworkBehavior::CatchThenNext(key) => {
                        let step = bus.network.cursor(chain).map_err(|err| err.message)?;
                        let caught = bus.run_network(chain, step).await.err();
                        bus.network.set(
                            chain,
                            key.to_string(),
                            caught.unwrap_or_default().into_bytes(),
                        );
                        Ok(())
                    }
                    NetworkBehavior::WrapWrite(key, before, after) => {
                        bus.network
                            .set(chain, key.to_string(), before.as_bytes().to_vec());
                        let step = bus.network.cursor(chain).map_err(|err| err.message)?;
                        bus.run_network(chain, step).await?;
                        bus.network
                            .set(chain, key.to_string(), after.as_bytes().to_vec());
                        Ok(())
                    }
                    NetworkBehavior::WriteChainId(key) => {
                        bus.network
                            .set(chain, key.to_string(), chain.to_le_bytes().to_vec());
                        Ok(())
                    }
                    NetworkBehavior::ReverseFrame => {
                        let frame = bus
                            .chain_value(chain, CHAIN_FRAME)
                            .ok_or("slice_call delivered no frame")?;
                        let reversed: Vec<u8> = frame.into_iter().rev().collect();
                        bus.network.set(chain, "response".to_string(), reversed);
                        Ok(())
                    }
                    NetworkBehavior::EmitThenNext(key) => {
                        let inner = bus.network.open();
                        bus.open_network(inner, "inner")?;
                        let wrote = bus.run_network(inner, 0).await;
                        bus.network.retire(inner);
                        bus.network.close(inner);
                        bus.network
                            .set(chain, key.to_string(), format!("{wrote:?}").into_bytes());
                        let step = bus.network.cursor(chain).map_err(|err| err.message)?;
                        bus.run_network(chain, step).await
                    }
                    NetworkBehavior::NestedThenContinue => {
                        let inner = bus.network.open();
                        bus.open_network(inner, "inner")?;
                        bus.run_network(inner, 0).await?;
                        bus.network.retire(inner);
                        bus.network.close(inner);
                        // Back on the outer chain: this must still advance the
                        // outer cursor, not whatever the inner chain left behind.
                        let step = bus.network.cursor(chain).map_err(|err| err.message)?;
                        bus.run_network(chain, step).await
                    }
                }
            })
        }
    }

    pub(super) fn listener(
        name: &'static str,
        phase: ModulePhase,
        listens: &[&str],
        behavior: NetworkBehavior,
        visits: Arc<Mutex<Vec<String>>>,
    ) -> TestListenerModule {
        TestListenerModule {
            name,
            phase,
            listens: listens.iter().map(|name| name.to_string()).collect(),
            behavior,
            visits,
        }
    }

    pub(super) fn network_bus(modules: Vec<TestListenerModule>) -> (Bus, Arc<NetworkHub>) {
        let mut orchestrator = Orchestrator::new();
        for module in modules {
            orchestrator = orchestrator.with_module(module);
        }
        let bus = orchestrator.bus();
        let network = Arc::clone(&bus.network);
        (bus, network)
    }

    #[tokio::test]
    async fn slice_call_returns_the_listeners_response() {
        let visits = Arc::new(Mutex::new(Vec::new()));
        let (bus, _) = network_bus(vec![listener(
            "echo-slice",
            ModulePhase::Core,
            &["echo-slice"],
            NetworkBehavior::ReverseFrame,
            visits,
        )]);
        // The request is JSON `"abc"` (quotes included); reversing those bytes
        // yields JSON `"cba"`, which slice_call decodes back into a String.
        let reply = bus
            .slice_call::<_, String>("echo-slice", &"abc".to_string())
            .await
            .expect("the native listener wrote a response");
        assert_eq!(reply, "cba");
    }

    #[tokio::test]
    async fn a_listener_chain_runs_in_phase_then_mount_order() {
        let visits = Arc::new(Mutex::new(Vec::new()));
        let (bus, network) = network_bus(vec![
            listener(
                "core",
                ModulePhase::Core,
                &["dispatch"],
                NetworkBehavior::WriteOnly("core", "1"),
                visits.clone(),
            ),
            listener(
                "intercept",
                ModulePhase::Intercept,
                &["dispatch"],
                NetworkBehavior::WriteThenNext("intercept", "1"),
                visits.clone(),
            ),
        ]);
        let chain = network.open();
        bus.open_network(chain, "dispatch").unwrap();
        bus.run_network(chain, 0).await.unwrap();
        assert_eq!(
            visits.lock().unwrap().as_slice(),
            &[
                "intercept:dispatch".to_string(),
                "core:dispatch".to_string()
            ]
        );
    }

    /// A local frame the host itself hands over — a dropped remote link is the
    /// one it announces — reaches a listener that declared that channel, and
    /// carries the peer it names: what tells a client to reopen its readers.
    #[tokio::test]
    async fn a_delivered_frame_reaches_its_listener_with_the_peer() {
        let visits = Arc::new(Mutex::new(Vec::new()));
        let (bus, _network) = network_bus(vec![listener(
            "client",
            ModulePhase::Core,
            &[LINK_GONE_CHANNEL],
            NetworkBehavior::WriteOnly("heard", "1"),
            visits.clone(),
        )]);
        bus.deliver(LINK_GONE_CHANNEL, "machine@abc", String::new())
            .await
            .unwrap();
        assert_eq!(
            visits.lock().unwrap().as_slice(),
            &[format!("client:{LINK_GONE_CHANNEL}")]
        );
    }

    #[tokio::test]
    async fn a_listener_keeps_working_after_next_returns() {
        let visits = Arc::new(Mutex::new(Vec::new()));
        let (bus, network) = network_bus(vec![
            listener(
                "outer",
                ModulePhase::Intercept,
                &["rpc"],
                NetworkBehavior::CatchThenNext("after"),
                visits,
            ),
            listener(
                "inner",
                ModulePhase::Core,
                &["rpc"],
                NetworkBehavior::WriteOnly("inner", "seen"),
                Arc::new(Mutex::new(Vec::new())),
            ),
        ]);
        let chain = network.open();
        bus.open_network(chain, "rpc").unwrap();
        bus.run_network(chain, 0).await.unwrap();
        assert_eq!(network.get(chain, "inner").as_deref(), Some(&b"seen"[..]));
        assert_eq!(network.get(chain, "after").as_deref(), Some(&b""[..]));
    }

    #[tokio::test]
    async fn a_listener_that_does_not_call_next_ends_the_chain() {
        let visits = Arc::new(Mutex::new(Vec::new()));
        let (bus, network) = network_bus(vec![
            listener(
                "first",
                ModulePhase::Intercept,
                &["agents"],
                NetworkBehavior::WriteOnly("stop", "here"),
                visits.clone(),
            ),
            listener(
                "second",
                ModulePhase::Core,
                &["agents"],
                NetworkBehavior::WriteOnly("unreachable", "no"),
                visits.clone(),
            ),
        ]);
        let chain = network.open();
        bus.open_network(chain, "agents").unwrap();
        bus.run_network(chain, 0).await.unwrap();
        assert_eq!(visits.lock().unwrap().len(), 1);
        assert!(network.get(chain, "unreachable").is_none());
    }

    #[tokio::test]
    async fn a_failing_listener_fails_the_chain_and_an_outer_one_can_catch_it() {
        let visits = Arc::new(Mutex::new(Vec::new()));
        let (bus, network) = network_bus(vec![
            listener(
                "outer",
                ModulePhase::Intercept,
                &["models"],
                NetworkBehavior::CatchThenNext("caught"),
                visits,
            ),
            listener(
                "broken",
                ModulePhase::Core,
                &["models"],
                NetworkBehavior::Fail("nope"),
                Arc::new(Mutex::new(Vec::new())),
            ),
        ]);
        let chain = network.open();
        bus.open_network(chain, "models").unwrap();
        bus.run_network(chain, 0).await.unwrap();
        assert_eq!(network.get(chain, "caught").as_deref(), Some(&b"nope"[..]));
    }

    #[tokio::test]
    async fn an_uncaught_failure_reaches_the_emitter() {
        let (bus, network) = network_bus(vec![listener(
            "broken",
            ModulePhase::Core,
            &["models"],
            NetworkBehavior::Fail("kaboom"),
            Arc::new(Mutex::new(Vec::new())),
        )]);
        let chain = network.open();
        bus.open_network(chain, "models").unwrap();
        assert_eq!(
            bus.run_network(chain, 0).await.unwrap_err(),
            "kaboom".to_string()
        );
    }

    #[tokio::test]
    async fn a_listener_can_emit_a_chain_of_its_own() {
        let (bus, network) = network_bus(vec![
            listener(
                "outer",
                ModulePhase::Core,
                &["agent-events"],
                NetworkBehavior::EmitThenNext("inner-outcome"),
                Arc::new(Mutex::new(Vec::new())),
            ),
            listener(
                "inner",
                ModulePhase::Core,
                &["inner"],
                NetworkBehavior::WriteOnly("inner-wrote", "yes"),
                Arc::new(Mutex::new(Vec::new())),
            ),
        ]);
        let chain = network.open();
        bus.open_network(chain, "agent-events").unwrap();
        bus.run_network(chain, 0).await.unwrap();
        assert_eq!(
            network.get(chain, "inner-outcome").as_deref(),
            Some(&b"Ok(())"[..])
        );
    }

    #[tokio::test]
    async fn two_chains_never_share_bytes() {
        let visits = Arc::new(Mutex::new(Vec::new()));
        let (bus, network) = network_bus(vec![listener(
            "writer",
            ModulePhase::Core,
            &["rpc"],
            NetworkBehavior::WriteOnly("k", "v"),
            visits,
        )]);
        let first = network.open();
        let second = network.open();
        bus.open_network(first, "rpc").unwrap();
        bus.open_network(second, "rpc").unwrap();
        let (left, right) =
            futures::future::join(bus.run_network(first, 0), bus.run_network(second, 0)).await;
        left.unwrap();
        right.unwrap();
        assert_eq!(network.get(first, "k").as_deref(), Some(&b"v"[..]));
        assert_eq!(network.get(second, "k").as_deref(), Some(&b"v"[..]));
        assert_ne!(first, second);
        network.close(first);
        assert!(network.get(first, "k").is_none());
        assert!(network.get(second, "k").is_some());
    }

    #[tokio::test]
    async fn a_channel_nobody_declares_is_refused() {
        let (bus, network) = network_bus(vec![listener(
            "only",
            ModulePhase::Core,
            &["models"],
            NetworkBehavior::WriteOnly("k", "v"),
            Arc::new(Mutex::new(Vec::new())),
        )]);
        let chain = network.open();
        assert_eq!(
            bus.open_network(chain, "nobody").unwrap_err(),
            "no listener declares channel `nobody`".to_string()
        );
    }

    #[tokio::test]
    async fn a_retired_chain_keeps_its_bytes_for_the_emitter() {
        let (bus, network) = network_bus(vec![listener(
            "writer",
            ModulePhase::Core,
            &["models"],
            NetworkBehavior::WriteOnly("kept", "value"),
            Arc::new(Mutex::new(Vec::new())),
        )]);
        let chain = network.open();
        bus.open_network(chain, "models").unwrap();
        bus.run_network(chain, 0).await.unwrap();
        network.retire(chain);
        assert_eq!(network.get(chain, "kept").as_deref(), Some(&b"value"[..]));
    }

    #[tokio::test]
    async fn a_borrow_outliving_its_chain_is_told_so() {
        let (bus, network) = network_bus(vec![listener(
            "writer",
            ModulePhase::Core,
            &["models"],
            NetworkBehavior::WriteOnly("k", "v"),
            Arc::new(Mutex::new(Vec::new())),
        )]);
        let chain = network.open();
        bus.open_network(chain, "models").unwrap();
        bus.run_network(chain, 0).await.unwrap();
        network.retire(chain);
        // The emitter still owns the handle and reads its bytes.
        assert_eq!(network.get(chain, "k").as_deref(), Some(&b"v"[..]));
        // A listener's borrow is gone with the chain, and says so.
        assert_eq!(bus.run_network(chain, 0).await.unwrap_err(), CHAIN_FINISHED);
        assert_eq!(
            network.cursor(chain).unwrap_err().message,
            CHAIN_FINISHED.to_string()
        );
    }

    #[tokio::test]
    async fn a_nested_emit_walks_its_own_chain_and_returns_to_the_outer_one() {
        // `outer` emits a chain of its own mid-flight, then keeps going: the
        // inner chain's next must move the inner cursor, never the outer one.
        let (bus, network) = network_bus(vec![
            listener(
                "outer",
                ModulePhase::Intercept,
                &["rpc"],
                NetworkBehavior::NestedThenContinue,
                Arc::new(Mutex::new(Vec::new())),
            ),
            listener(
                "tail",
                ModulePhase::Core,
                &["rpc"],
                NetworkBehavior::WriteOnly("outer-tail", "ran"),
                Arc::new(Mutex::new(Vec::new())),
            ),
            listener(
                "inner-hop",
                ModulePhase::Intercept,
                &["inner"],
                NetworkBehavior::WrapWrite("inner-key", "inner-before", "inner-after"),
                Arc::new(Mutex::new(Vec::new())),
            ),
            listener(
                "inner-tail",
                ModulePhase::Core,
                &["inner"],
                NetworkBehavior::WriteOnly("inner-tail", "ran"),
                Arc::new(Mutex::new(Vec::new())),
            ),
        ]);
        let chain = network.open();
        bus.open_network(chain, "rpc").unwrap();
        bus.run_network(chain, 0).await.unwrap();
        assert_eq!(
            network.get(chain, "outer-tail").as_deref(),
            Some(&b"ran"[..])
        );
    }

    #[tokio::test]
    async fn a_wrapped_listener_writes_before_and_after_next() {
        let (bus, network) = network_bus(vec![
            listener(
                "wrapper",
                ModulePhase::Intercept,
                &["agent-events"],
                NetworkBehavior::WrapWrite("key", "before", "after"),
                Arc::new(Mutex::new(Vec::new())),
            ),
            listener(
                "middle",
                ModulePhase::Core,
                &["agent-events"],
                // Sees the pre value, and does not call next.
                NetworkBehavior::WriteOnly("middle-saw", "ran"),
                Arc::new(Mutex::new(Vec::new())),
            ),
        ]);
        let chain = network.open();
        bus.open_network(chain, "agent-events").unwrap();
        bus.run_network(chain, 0).await.unwrap();
        assert_eq!(network.get(chain, "key").as_deref(), Some(&b"after"[..]));
        assert_eq!(
            network.get(chain, "middle-saw").as_deref(),
            Some(&b"ran"[..])
        );
    }

    #[tokio::test]
    async fn concurrent_chains_on_one_channel_keep_their_own_bytes() {
        let (bus, network) = network_bus(vec![listener(
            "writer",
            ModulePhase::Core,
            &["dispatch"],
            NetworkBehavior::WriteChainId("who"),
            Arc::new(Mutex::new(Vec::new())),
        )]);
        let first = network.open();
        let second = network.open();
        bus.open_network(first, "dispatch").unwrap();
        bus.open_network(second, "dispatch").unwrap();
        let (left, right) =
            futures::future::join(bus.run_network(first, 0), bus.run_network(second, 0)).await;
        left.unwrap();
        right.unwrap();
        assert_eq!(
            network.get(first, "who"),
            Some(first.to_le_bytes().to_vec())
        );
        assert_eq!(
            network.get(second, "who"),
            Some(second.to_le_bytes().to_vec())
        );
    }

    #[tokio::test]
    async fn dropping_a_context_closes_its_chain() {
        let (bus, network) = network_bus(vec![listener(
            "writer",
            ModulePhase::Core,
            &["models"],
            NetworkBehavior::WriteOnly("k", "v"),
            Arc::new(Mutex::new(Vec::new())),
        )]);
        let chain = network.open();
        bus.open_network(chain, "models").unwrap();
        bus.run_network(chain, 0).await.unwrap();
        assert!(network.get(chain, "k").is_some());
        network.close(chain);
        assert!(network.get(chain, "k").is_none());
        assert_eq!(
            network.cursor(chain).unwrap_err().message,
            "network context is no longer live".to_string()
        );
    }

    #[tokio::test]
    async fn a_closed_chain_reports_rather_than_panics() {
        let (bus, network) = network_bus(vec![listener(
            "writer",
            ModulePhase::Core,
            &["models"],
            NetworkBehavior::WriteOnly("k", "v"),
            Arc::new(Mutex::new(Vec::new())),
        )]);
        let chain = network.open();
        bus.open_network(chain, "models").unwrap();
        network.close(chain);
        assert_eq!(
            bus.run_network(chain, 0).await.unwrap_err(),
            "network context is no longer live".to_string()
        );
    }

    #[tokio::test]
    async fn bytes_survive_a_round_trip_that_is_not_utf8() {
        let (_, network) = network_bus(vec![]);
        let chain = network.open();
        let payload = vec![0xff, 0x00, 0xfe, 0x80];
        network.set(chain, "blob".into(), payload.clone());
        assert_eq!(network.get(chain, "blob"), Some(payload));
    }

    /// The real WASIp3 listener this suite drives lives in
    /// `crates/ride-kernel/tests/fixtures/network-listener`. It reads the
    /// chain's `seed` through the borrowed `context`, writes it back, and (on
    /// the `onion` channel) continues the chain with `next` before writing a
    /// post-phase key.
    ///
    /// It is built here rather than committed: a `.wasm` in the tree would be
    /// an artifact nobody can review, and the source beside it says the same
    /// thing in a form a reader can check. The build happens at most once per
    /// test process, is skipped when the artifact is already newer than its
    /// sources, and answers `None` — with the reason printed — when the wasm
    /// toolchain is absent, so a checkout without it still passes.
    fn listener_wasm() -> Option<&'static [u8]> {
        static WASM: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
        WASM.get_or_init(build_listener_wasm).as_deref()
    }

    /// Say why the two cross-store tests will not run. This writes to the real
    /// stderr rather than `eprintln!`: libtest captures the print macros, which
    /// would leave a skipped test looking like an ordinary pass. A skip here
    /// means the borrow path went unexercised, and that must be visible.
    fn announce_skip(reason: String) {
        use std::io::Write;
        let _ = writeln!(
            std::io::stderr(),
            "\nSKIPPED a_real_component_listener_*: {reason}\n\
             the cross-store borrow<context> path was NOT exercised by this run\n"
        );
    }

    fn fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/network-listener")
    }

    /// Build the fixture when its output is missing or older than any source
    /// it is built from. A failure is reported once, by reason, and the tests
    /// that need it skip.
    fn build_listener_wasm() -> Option<Vec<u8>> {
        let dir = fixture_dir();
        let artifact = dir.join("target/wasm32-wasip2/release/network_listener.wasm");
        let sources = [
            dir.join("src/lib.rs"),
            dir.join("wit/kernel.wit"),
            dir.join("Cargo.toml"),
        ];
        let stale = match std::fs::metadata(&artifact) {
            Ok(meta) => {
                let built = meta.modified().ok()?;
                sources.iter().any(|source| {
                    std::fs::metadata(source)
                        .and_then(|meta| meta.modified())
                        .is_ok_and(|edited| edited > built)
                })
            }
            Err(_) => true,
        };
        if stale {
            let output = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .args(["build", "--release", "--target", "wasm32-wasip2"])
                .output();
            match output {
                Ok(output) if output.status.success() => {}
                Ok(output) => {
                    announce_skip(format!(
                        "building {} failed\n{}",
                        dir.display(),
                        String::from_utf8_lossy(&output.stderr)
                    ));
                    return None;
                }
                Err(err) => {
                    announce_skip(format!("could not run cargo for {}: {err}", dir.display()));
                    return None;
                }
            }
        }
        match std::fs::read(&artifact) {
            Ok(bytes) => Some(bytes),
            Err(err) => {
                announce_skip(format!("{} is unreadable: {err}", artifact.display()));
                None
            }
        }
    }

    fn listener_module(
        runtime: &WasmRuntime,
        name: &str,
        phase: ModulePhase,
        channel: &str,
    ) -> WasmModule {
        runtime
            .prepare_module(
                ModuleManifest::new(name)
                    .with_phase(phase)
                    .with_emit("ride:kernel/ride-network-host@0.1.0")
                    .with_listen(channel),
                crate::wasm::BundleContext::new(
                    "network-listener",
                    std::env::temp_dir(),
                    BundlePermissions::default(),
                ),
                listener_wasm().expect("the listener fixture built"),
            )
            .expect("the listener component prepares")
    }

    #[tokio::test]
    async fn a_real_component_listener_reads_and_writes_the_chain() {
        let Some(_) = listener_wasm() else { return };
        let runtime = WasmRuntime::new().unwrap();
        let bus = Orchestrator::new()
            .with_module(listener_module(
                &runtime,
                "listener",
                ModulePhase::Core,
                "probe",
            ))
            .bus();
        let chain = bus.network.open();
        bus.network.set(chain, "seed".into(), b"from-host".to_vec());
        bus.open_network(chain, "probe").unwrap();
        bus.run_network(chain, 0)
            .await
            .expect("the real guest listener ran");
        assert_eq!(
            bus.network.get(chain, "seen").as_deref(),
            Some(&b"from-host"[..])
        );
        assert_eq!(
            bus.network.get(chain, "raw").as_deref(),
            Some(&[0xff, 0x00, 0x80][..])
        );
    }

    #[tokio::test]
    async fn a_listener_can_reenter_itself_on_one_chain() {
        let Some(_) = listener_wasm() else { return };
        let runtime = WasmRuntime::new().unwrap();
        let bus = Orchestrator::new()
            .with_module(listener_module(
                &runtime,
                "solo",
                ModulePhase::Core,
                "selfemit",
            ))
            .bus();
        let chain = bus.network.open();
        bus.open_network(chain, "selfemit").unwrap();
        // A listener that emits its own channel re-enters this same instance
        // while it is suspended: the two passes must both complete, and the
        // nested one must see what the outer one wrote before entering.
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            bus.run_network(chain, 0),
        )
        .await
        .expect("the reentrant emit completes instead of hanging");
        out.expect("the reentrant emit succeeded");
        assert_eq!(
            bus.network.get(chain, "inner-saw").as_deref(),
            Some(&b"outer"[..])
        );
        assert_eq!(
            bus.network.get(chain, "after").as_deref(),
            Some(&b"outer-continued"[..])
        );
    }

    #[tokio::test]
    async fn a_real_component_listener_continues_the_chain_and_writes_after_next() {
        let Some(_) = listener_wasm() else { return };
        let runtime = WasmRuntime::new().unwrap();
        // Two instances on one channel: the first calls `next`, which must
        // reach the second, and then writes its post phase.
        let bus = Orchestrator::new()
            .with_module(listener_module(
                &runtime,
                "outer",
                ModulePhase::Intercept,
                "onion",
            ))
            .with_module(listener_module(
                &runtime,
                "inner",
                ModulePhase::Core,
                "onion",
            ))
            .bus();
        let chain = bus.network.open();
        bus.network.set(chain, "seed".into(), b"from-host".to_vec());
        bus.open_network(chain, "onion").unwrap();
        bus.run_network(chain, 0)
            .await
            .expect("both real guest listeners ran");
        // Both instances read the same chain bytes across their own stores.
        assert_eq!(
            bus.network.get(chain, "seen").as_deref(),
            Some(&b"from-host"[..])
        );
        // The outer one kept going after its `next` returned.
        assert_eq!(
            bus.network.get(chain, "post").as_deref(),
            Some(&b"after-next"[..])
        );
    }

    #[test]
    fn json_slash_command_round_trips() {
        let command = SlashCommand {
            name: "help".into(),
            usage: "/help".into(),
            description: "Help".into(),
            scope: CommandScope::Local,
        };
        let value = serde_json::to_value(&command).unwrap();
        let decoded: SlashCommand = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.scope, CommandScope::Local);
    }

    #[path = "drain_test.rs"]
    mod drain_test;
}
