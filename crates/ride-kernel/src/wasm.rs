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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc::{self, UnboundedSender};
pub use wasmtime::component::Val;
use wasmtime::component::types::{ComponentInstance, ComponentItem};
use wasmtime::component::{Component, ComponentExportIndex, Resource, ResourceAny, Type};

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

fn contains_handle_type(ty: &Type) -> bool {
    match ty {
        Type::Own(_) | Type::Borrow(_) | Type::Future(_) | Type::Stream(_) | Type::ErrorContext => {
            true
        }
        Type::List(list) => contains_handle_type(&list.ty()),
        Type::Map(map) => contains_handle_type(&map.key()) || contains_handle_type(&map.value()),
        Type::Record(record) => record.fields().any(|field| contains_handle_type(&field.ty)),
        Type::Tuple(tuple) => tuple.types().any(|ty| contains_handle_type(&ty)),
        Type::Variant(variant) => variant
            .cases()
            .any(|case| case.ty.is_some_and(|ty| contains_handle_type(&ty))),
        Type::Option(option) => contains_handle_type(&option.ty()),
        Type::Result(result) => {
            result.ok().is_some_and(|ty| contains_handle_type(&ty))
                || result.err().is_some_and(|ty| contains_handle_type(&ty))
        }
        Type::FixedLengthList(list) => contains_handle_type(&list.ty()),
        _ => false,
    }
}

fn onion_interface(
    component: &Component,
    engine: &wasmtime::Engine,
    name: &str,
    instance: &ComponentInstance,
    imports_same_iface: bool,
    with_export_indices: bool,
) -> Result<OnionInterface, String> {
    let interface_index = if with_export_indices {
        component.get_export_index(None, name)
    } else {
        None
    };
    let mut functions = Vec::new();
    for (func_name, export) in instance.exports(engine) {
        let ComponentItem::ComponentFunc(func) = export.ty else {
            continue;
        };
        let export_index = if with_export_indices {
            component
                .get_export_index(interface_index.as_ref(), func_name)
                .ok_or_else(|| format!("onion `{name}/{func_name}` is not a component export"))?
                .into()
        } else {
            None
        };
        functions.push(OnionFunction {
            name: func_name.to_string(),
            params: func.params().map(|(_, ty)| ty).collect(),
            results: func.results().collect(),
            is_async: func.async_(),
            imports_same_iface,
            export_index,
        });
    }
    Ok(OnionInterface {
        name: name.to_string(),
        functions,
    })
}

fn host_import(iface: &str) -> bool {
    iface.starts_with("ride:kernel/")
}

fn interface_has_handle(engine: &wasmtime::Engine, instance: &ComponentInstance) -> bool {
    instance.exports(engine).any(|(_, export)| {
        let ComponentItem::ComponentFunc(func) = export.ty else {
            return false;
        };
        func.params().any(|(_, ty)| contains_handle_type(&ty))
            || func.results().any(|ty| contains_handle_type(&ty))
    })
}

fn onion_schema(
    component: &Component,
    engine: &wasmtime::Engine,
    manifest: &ModuleManifest,
) -> Result<OnionSchema, String> {
    let comp_ty = component.component_type();
    let mut schema = OnionSchema::default();
    for (name, item) in comp_ty.imports(engine) {
        if name.starts_with("wasi:") {
            continue;
        }
        let ComponentItem::ComponentInstance(instance) = item.ty else {
            continue;
        };
        let is_types_only = instance
            .exports(engine)
            .all(|(_, export)| matches!(export.ty, ComponentItem::Type(_)));
        if is_types_only {
            schema.type_imports.push(name.to_string());
            continue;
        }
        let declared = manifest
            .emits
            .iter()
            .any(|event| wit_interface_matches(event, name));
        if !declared {
            return Err(format!(
                "module `{}` imports WIT interface `{name}` without declaring it in `emits`",
                manifest.name
            ));
        }
        if host_import(name) {
            continue;
        }
        let also_exported = comp_ty.exports(engine).any(|(export_name, export)| {
            wit_interface_matches(export_name, name)
                && matches!(export.ty, ComponentItem::ComponentInstance(_))
        });
        schema.imports.push(onion_interface(
            component,
            engine,
            name,
            &instance,
            also_exported,
            false,
        )?);
    }
    for declared in &manifest.accepts {
        let found = comp_ty
            .exports(engine)
            .find(|(name, item)| {
                wit_interface_matches(declared, name)
                    && matches!(item.ty, ComponentItem::ComponentInstance(_))
            })
            .map(|(name, item)| (name.to_string(), item.ty));
        let Some((export_name, ComponentItem::ComponentInstance(instance))) = found else {
            return Err(format!(
                "module `{}` declares WIT interface `{declared}` in `accepts` but does not export it",
                manifest.name
            ));
        };
        if interface_has_handle(engine, &instance) {
            schema.stream_exports.push(export_name);
            continue;
        }
        let imports_same_iface = schema
            .imports
            .iter()
            .any(|import| wit_interface_matches(&import.name, &export_name));
        schema.exports.push(onion_interface(
            component,
            engine,
            &export_name,
            &instance,
            imports_same_iface,
            true,
        )?);
    }
    Ok(schema)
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
        }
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

/// One function in a strongly-typed WIT event interface.
#[derive(Debug, Clone)]
pub struct OnionFunction {
    pub name: String,
    pub params: Vec<Type>,
    pub results: Vec<Type>,
    pub is_async: bool,
    pub imports_same_iface: bool,
    pub export_index: Option<ComponentExportIndex>,
}

/// One strongly-typed WIT event interface imported or exported by a module.
#[derive(Debug, Clone)]
pub struct OnionInterface {
    pub name: String,
    pub functions: Vec<OnionFunction>,
}

/// The strongly-typed event surface of one module.
#[derive(Debug, Clone, Default)]
pub struct OnionSchema {
    pub imports: Vec<OnionInterface>,
    pub exports: Vec<OnionInterface>,
    /// Pure type-definition WIT interfaces imported for nominal type sharing.
    pub type_imports: Vec<String>,
    /// Interfaces exported with stream/future/resource handles.
    pub stream_exports: Vec<String>,
}

impl OnionSchema {
    pub fn import(&self, iface: &str, func: &str) -> Option<&OnionFunction> {
        self.imports
            .iter()
            .find(|entry| wit_interface_matches(&entry.name, iface))
            .and_then(|entry| {
                entry
                    .functions
                    .iter()
                    .find(|function| function.name == func)
            })
    }

    pub fn export(&self, iface: &str, func: &str) -> Option<&OnionFunction> {
        self.exports
            .iter()
            .find(|entry| wit_interface_matches(&entry.name, iface))
            .and_then(|entry| {
                entry
                    .functions
                    .iter()
                    .find(|function| function.name == func)
            })
    }
}

/// One dynamic event call handed to a listener module.
#[derive(Clone)]
pub struct OnionInvocation {
    pub iface: String,
    pub func: String,
    pub params: Vec<Val>,
    pub chain_id: u64,
    pub next_step: usize,
}

/// The unified declarative module interface for strongly-typed WIT exports.
pub trait BusModule: Send + Sync + 'static {
    fn manifest(&self) -> ModuleManifest;

    fn permissions(&self) -> BundlePermissions {
        BundlePermissions::default()
    }

    fn onion_schema(&self) -> OnionSchema {
        OnionSchema::default()
    }

    fn invoke_onion(
        &self,
        bus: &Bus,
        invocation: OnionInvocation,
    ) -> BoxFuture<'_, Result<Vec<Val>, BusError>> {
        let _ = (bus, invocation);
        Box::pin(async { Err(BusError::internal("module does not export onion functions")) })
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
    schema: OnionSchema,
}

#[derive(Clone)]
struct OnionStep {
    module: Arc<dyn BusModule>,
    iface: String,
    func: String,
    params: Vec<Type>,
    results: Vec<Type>,
    phase: ModulePhase,
    order: usize,
}

#[derive(Clone)]
struct ActiveOnionChain {
    iface: String,
    func: String,
    results: Vec<Type>,
    steps: Arc<[OnionStep]>,
}

#[derive(Default)]
struct RoutingTable {
    target: ModuleTarget,
    modules: Vec<ModuleEntry>,
    active_onions: HashMap<u64, ActiveOnionChain>,
    next_onion_id: u64,
}

/// The WIT interface a module implements to hear a channel.
pub const NETWORK_LISTENER_IFACE: &str = "ride:kernel/ride-network-guest@0.1.0";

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

/// The channel only the host's own socket transport listens on, so a guest
/// emit reaches a wire and nothing else.
pub const EGRESS_CHANNEL: &str = "egress";

/// The channel the host announces a dead link on: `peer` names who went away.
pub const LINK_GONE_CHANNEL: &str = "link-gone";

/// The channel the host's transport refuses a write on when the link dialer
/// last heard a refusal: the frame is that refusal, as `sync-frame` JSON, so
/// the guest's session fails a request as the daemon answered it.
pub const LINK_ERROR_CHANNEL: &str = "link-error";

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
    middlewares: Arc<AtomicBool>,
    connections: Arc<std::sync::Mutex<Option<crate::host::ConnectionHub>>>,
    network: Arc<NetworkHub>,
}

/// Handle to the [`Orchestrator`]'s message and stream bus.
#[derive(Clone)]
pub struct Bus {
    table: Arc<RwLock<RoutingTable>>,
    middlewares: Arc<AtomicBool>,
    connections: Arc<std::sync::Mutex<Option<crate::host::ConnectionHub>>>,
    network: Arc<NetworkHub>,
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
        let manifest = module.manifest();
        validate_module_patterns(&manifest)?;
        let schema = module.onion_schema();
        validate_onion_declarations(&manifest, &schema)?;
        let mut table = self.table.write().expect("orchestrator lock");
        if manifest.target != table.target {
            return Ok(());
        }
        for existing in &table.modules {
            check_onion_compatibility(&manifest.name, &schema, existing)?;
        }
        let order = table.modules.len();
        let middleware = manifest.phase != ModulePhase::Core;
        let permissions = module.permissions();
        table.modules.push(ModuleEntry {
            module,
            manifest,
            permissions,
            order,
            schema,
        });
        if middleware {
            self.middlewares.store(true, Ordering::Release);
        }
        Ok(())
    }

    pub fn bus(&self) -> Bus {
        Bus {
            table: Arc::clone(&self.table),
            middlewares: Arc::clone(&self.middlewares),
            connections: Arc::clone(&self.connections),
            network: Arc::clone(&self.network),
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
    /// A module mounted after boot flips this at once.
    pub fn has_middlewares(&self) -> bool {
        self.middlewares.load(Ordering::Acquire)
    }
}

fn validate_onion_declarations(
    manifest: &ModuleManifest,
    schema: &OnionSchema,
) -> Result<(), String> {
    for declared in &manifest.emits {
        if host_import(declared) {
            continue;
        }
        if !schema
            .imports
            .iter()
            .any(|interface| wit_interface_matches(declared, &interface.name))
        {
            return Err(format!(
                "module `{}` declares `{declared}` in `emits` but does not import it",
                manifest.name
            ));
        }
    }
    for declared in &manifest.accepts {
        let exported = schema
            .exports
            .iter()
            .any(|interface| wit_interface_matches(declared, &interface.name))
            || schema
                .stream_exports
                .iter()
                .any(|interface| wit_interface_matches(declared, interface));
        if !exported {
            return Err(format!(
                "module `{}` declares `{declared}` in `accepts` but does not export it",
                manifest.name
            ));
        }
    }
    Ok(())
}

fn check_onion_compatibility(
    module_name: &str,
    schema: &OnionSchema,
    existing: &ModuleEntry,
) -> Result<(), String> {
    for left in schema.imports.iter().chain(&schema.exports) {
        for right in existing
            .schema
            .imports
            .iter()
            .chain(&existing.schema.exports)
        {
            if !wit_interface_matches(&left.name, &right.name) {
                continue;
            }
            for left_func in &left.functions {
                let Some(right_func) = right
                    .functions
                    .iter()
                    .find(|function| function.name == left_func.name)
                else {
                    continue;
                };
                if left_func.params.is_empty() && left_func.results.is_empty() {
                    continue;
                }
                if right_func.params.is_empty() && right_func.results.is_empty() {
                    continue;
                }
                if left_func.params != right_func.params || left_func.results != right_func.results
                {
                    return Err(format!(
                        "module `{module_name}` onion `{}`/`{}` does not match module `{}`",
                        left.name, left_func.name, existing.manifest.name
                    ));
                }
            }
        }
    }
    Ok(())
}

fn phase_rank(phase: ModulePhase) -> u8 {
    match phase {
        ModulePhase::Intercept => 0,
        ModulePhase::Extension => 1,
        ModulePhase::Core => 2,
    }
}

/// Encode JSON without a WIT type, for a chain made only of native modules.
fn plain_json_to_val(value: &serde_json::Value) -> Val {
    match value {
        serde_json::Value::Null => Val::Option(None),
        serde_json::Value::Bool(value) => Val::Bool(*value),
        serde_json::Value::Number(value) => value
            .as_u64()
            .map(Val::U64)
            .or_else(|| value.as_i64().map(Val::S64))
            .unwrap_or_else(|| Val::Float64(value.as_f64().unwrap_or_default())),
        serde_json::Value::String(value) => Val::String(value.clone()),
        serde_json::Value::Array(values) => {
            Val::List(values.iter().map(plain_json_to_val).collect())
        }
        serde_json::Value::Object(fields) => Val::Record(
            fields
                .iter()
                .map(|(name, value)| (name.replace('_', "-"), plain_json_to_val(value)))
                .collect(),
        ),
    }
}

/// Encode one JSON value against the WIT type it stands for.
pub fn json_to_val(ty: &Type, value: &serde_json::Value) -> Result<Val, BusError> {
    Ok(match ty {
        Type::Bool => Val::Bool(value.as_bool().unwrap_or(false)),
        Type::S8 => Val::S8(value.as_i64().unwrap_or_default() as i8),
        Type::U8 => Val::U8(value.as_u64().unwrap_or_default() as u8),
        Type::S16 => Val::S16(value.as_i64().unwrap_or_default() as i16),
        Type::U16 => Val::U16(value.as_u64().unwrap_or_default() as u16),
        Type::S32 => Val::S32(value.as_i64().unwrap_or_default() as i32),
        Type::U32 => Val::U32(value.as_u64().unwrap_or_default() as u32),
        Type::S64 => Val::S64(value.as_i64().unwrap_or_default()),
        Type::U64 => Val::U64(value.as_u64().unwrap_or_default()),
        Type::Float32 => Val::Float32(value.as_f64().unwrap_or_default() as f32),
        Type::Float64 => Val::Float64(value.as_f64().unwrap_or_default()),
        Type::Char => Val::Char(
            value
                .as_str()
                .and_then(|text| text.chars().next())
                .unwrap_or('\0'),
        ),
        Type::String => Val::String(value.as_str().unwrap_or_default().into()),
        Type::Option(option) => match value {
            serde_json::Value::Null => Val::Option(None),
            value => Val::Option(Some(Box::new(json_to_val(&option.ty(), value)?))),
        },
        Type::List(list) => Val::List(
            value
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| json_to_val(&list.ty(), item))
                .collect::<Result<_, _>>()?,
        ),
        Type::Tuple(tuple) => {
            let values = value.as_array();
            Val::Tuple(
                tuple
                    .types()
                    .enumerate()
                    .map(
                        |(index, ty)| match values.and_then(|values| values.get(index)) {
                            Some(value) => json_to_val(&ty, value),
                            None => Ok(host::placeholder_val(&ty)),
                        },
                    )
                    .collect::<Result<_, _>>()?,
            )
        }
        Type::Record(record) => {
            let object = value.as_object();
            Val::Record(
                record
                    .fields()
                    .map(|field| {
                        let value = object.and_then(|object| {
                            object
                                .get(field.name)
                                .or_else(|| object.get(&field.name.replace('-', "_")))
                        });
                        let value = match value {
                            Some(value) => json_to_val(&field.ty, value)?,
                            None => host::placeholder_val(&field.ty),
                        };
                        Ok((field.name.to_string(), value))
                    })
                    .collect::<Result<_, BusError>>()?,
            )
        }
        Type::Enum(enumeration) => {
            let text = value.as_str().unwrap_or_default();
            let case = enumeration
                .names()
                .find(|name| *name == text || pascal(name) == text)
                .unwrap_or_default();
            Val::Enum(case.into())
        }
        Type::Variant(variant) => {
            if let Some(text) = value.as_str() {
                let case = variant
                    .cases()
                    .find(|case| case.name == text || pascal(case.name) == text)
                    .ok_or_else(|| BusError::invalid(format!("unknown variant case `{text}`")))?;
                Val::Variant(case.name.into(), None)
            } else {
                let (key, payload) = value
                    .as_object()
                    .and_then(|object| object.iter().next())
                    .ok_or_else(|| BusError::invalid("a variant needs one case"))?;
                let case = variant
                    .cases()
                    .find(|case| case.name == key || pascal(case.name) == *key)
                    .ok_or_else(|| BusError::invalid(format!("unknown variant case `{key}`")))?;
                let payload = match case.ty {
                    Some(ty) => Some(Box::new(json_to_val(&ty, payload)?)),
                    None => None,
                };
                Val::Variant(case.name.into(), payload)
            }
        }
        Type::Flags(_) => Val::Flags(
            value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|flag| flag.as_str().map(str::to_string))
                .collect(),
        ),
        Type::Map(map) => Val::Map(
            value
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, value)| {
                    Ok((
                        json_to_val(&map.key(), &serde_json::Value::String(key.clone()))?,
                        json_to_val(&map.value(), value)?,
                    ))
                })
                .collect::<Result<_, BusError>>()?,
        ),
        _ => host::placeholder_val(ty),
    })
}

/// Decode a WIT value into the Rust shape generated for the same contract.
pub fn val_into_serde<T: serde::de::DeserializeOwned>(value: Val) -> Result<T, BusError> {
    serde_json::from_value(val_to_json(value)).map_err(|err| BusError::internal(err.to_string()))
}

/// Decode a WIT value into JSON, the inverse of [`json_to_val`].
pub fn val_to_json(value: Val) -> serde_json::Value {
    match value {
        Val::Bool(value) => serde_json::Value::Bool(value),
        Val::S8(value) => value.into(),
        Val::U8(value) => value.into(),
        Val::S16(value) => value.into(),
        Val::U16(value) => value.into(),
        Val::S32(value) => value.into(),
        Val::U32(value) => value.into(),
        Val::S64(value) => value.into(),
        Val::U64(value) => value.into(),
        Val::Float32(value) => value.into(),
        Val::Float64(value) => value.into(),
        Val::Char(value) => serde_json::Value::String(value.to_string()),
        Val::String(value) => serde_json::Value::String(value),
        Val::List(values) | Val::Tuple(values) | Val::FixedLengthList(values) => {
            serde_json::Value::Array(values.into_iter().map(val_to_json).collect())
        }
        Val::Map(entries) => serde_json::Value::Object(
            entries
                .into_iter()
                .filter_map(|(key, value)| match key {
                    Val::String(key) => Some((key, val_to_json(value))),
                    _ => None,
                })
                .collect(),
        ),
        Val::Record(fields) => serde_json::Value::Object(
            fields
                .into_iter()
                .map(|(name, value)| (name.replace('-', "_"), val_to_json(value)))
                .collect(),
        ),
        Val::Variant(name, payload) => match payload {
            Some(payload) => {
                let mut object = serde_json::Map::new();
                object.insert(pascal(&name), val_to_json(*payload));
                serde_json::Value::Object(object)
            }
            None => serde_json::Value::String(pascal(&name)),
        },
        Val::Enum(name) => serde_json::Value::String(pascal(&name)),
        Val::Option(value) => value.map_or(serde_json::Value::Null, |value| val_to_json(*value)),
        Val::Result(Ok(value)) => {
            value.map_or(serde_json::Value::Null, |value| val_to_json(*value))
        }
        Val::Result(Err(_)) => serde_json::Value::Null,
        Val::Flags(names) => {
            serde_json::Value::Array(names.into_iter().map(serde_json::Value::String).collect())
        }
        Val::Resource(_) | Val::Future(_) | Val::Stream(_) | Val::ErrorContext(_) => {
            serde_json::Value::Null
        }
    }
}

fn pascal(name: &str) -> String {
    name.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

fn bus_error_from_val(value: Val) -> BusError {
    let Val::Record(fields) = value else {
        return BusError::internal("the onion returned an invalid error");
    };
    let field = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    let string = |name: &str| match field(name) {
        Some(Val::String(text)) => text.clone(),
        _ => String::new(),
    };
    let status = match field("status") {
        Some(Val::Option(Some(value))) => match value.as_ref() {
            Val::U16(status) => Some(*status),
            _ => None,
        },
        _ => None,
    };
    let detail = match field("detail") {
        Some(Val::Option(Some(value))) => match value.as_ref() {
            Val::String(detail) => Some(detail.clone()),
            _ => None,
        },
        _ => None,
    };
    BusError {
        code: string("code"),
        message: string("message"),
        status,
        detail,
    }
}

fn unhandled_onion(chain: &ActiveOnionChain) -> Result<Vec<Val>, BusError> {
    if let [Type::Result(result)] = chain.results.as_slice()
        && result.err().is_some_and(|err| matches!(err, Type::String))
    {
        return Ok(vec![Val::Result(Err(Some(Box::new(Val::String(
            format!("no module handles `{}`/`{}`", chain.iface, chain.func),
        )))))]);
    }
    Err(BusError::not_found(format!(
        "{}/{}",
        chain.iface, chain.func
    )))
}

impl Bus {
    /// Whether a middleware is mounted: the typed fast path is only safe
    /// while none is, and a module mounted later flips this at once.
    pub fn has_middlewares(&self) -> bool {
        self.middlewares.load(Ordering::Acquire)
    }

    fn upgrade(&self) -> Result<Arc<RwLock<RoutingTable>>, BusError> {
        Ok(Arc::clone(&self.table))
    }

    /// Run the chain one inbound socket frame opens: every listener that
    /// declared `channel` sees `peer` and the frame's text in its context.
    pub async fn deliver(&self, channel: &str, peer: &str, value: String) -> Result<(), String> {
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
        self.network.close(chain);
        out
    }

    /// What a chain holds under `key`: how a native listener reads the bytes a
    /// guest wrote before entering it.
    pub(crate) fn chain_value(&self, chain: u64, key: &str) -> Option<Vec<u8>> {
        self.network.get(chain, key)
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

    fn onion_steps(&self, iface: &str, func: &str) -> Result<Vec<OnionStep>, BusError> {
        let table = self.upgrade()?;
        let table = table.read().expect("orchestrator lock");
        let mut steps = Vec::new();
        for entry in &table.modules {
            for interface in &entry.schema.exports {
                if !wit_interface_matches(&interface.name, iface) {
                    continue;
                }
                let Some(function) = interface
                    .functions
                    .iter()
                    .find(|function| function.name == func)
                else {
                    continue;
                };
                steps.push(OnionStep {
                    module: entry.module.clone(),
                    iface: interface.name.clone(),
                    func: function.name.clone(),
                    params: function.params.clone(),
                    results: function.results.clone(),
                    phase: entry.manifest.phase,
                    order: entry.order,
                });
            }
        }
        steps.sort_by_key(|step| (phase_rank(step.phase), step.order));
        Ok(steps)
    }

    /// The modules that declared `channel` in `listens`, in the onion's own
    /// phase-then-mount order.
    fn network_steps(&self, channel: &str) -> Result<Vec<Arc<dyn BusModule>>, BusError> {
        let table = self.upgrade()?;
        let table = table.read().expect("orchestrator lock");
        let mut steps: Vec<(u8, usize, Arc<dyn BusModule>)> = table
            .modules
            .iter()
            .filter(|entry| entry.manifest.listens.iter().any(|name| name == channel))
            .map(|entry| {
                (
                    phase_rank(entry.manifest.phase),
                    entry.order,
                    entry.module.clone(),
                )
            })
            .collect();
        steps.sort_by_key(|(rank, order, _)| (*rank, *order));
        Ok(steps.into_iter().map(|(_, _, module)| module).collect())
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

    /// Arm `chain_id` to walk `channel`'s listeners from the start.
    pub fn open_network(&self, chain_id: u64, channel: &str) -> Result<(), String> {
        let steps = self.network_steps(channel).map_err(|err| err.message)?;
        if steps.is_empty() {
            return Err(format!("no listener declares channel `{channel}`"));
        }
        self.network
            .begin(chain_id, channel, steps)
            .map_err(|err| err.message)
    }

    pub async fn call_onion(
        &self,
        iface: &str,
        func: &str,
        params: Vec<Val>,
    ) -> Result<Vec<Val>, BusError> {
        let steps = self.onion_steps(iface, func)?;
        if steps.is_empty() {
            return Err(BusError::not_found(format!("{iface}/{func}")));
        }
        let results = steps[0].results.clone();
        let chain_id = {
            let table = self.upgrade()?;
            let mut table = table.write().expect("orchestrator lock");
            table.next_onion_id += 1;
            let chain_id = table.next_onion_id;
            table.active_onions.insert(
                chain_id,
                ActiveOnionChain {
                    iface: iface.to_string(),
                    func: func.to_string(),
                    results,
                    steps: steps.into(),
                },
            );
            chain_id
        };
        let out = self.continue_onion(chain_id, 0, params).await;
        if let Ok(table) = self.upgrade() {
            table
                .write()
                .expect("orchestrator lock")
                .active_onions
                .remove(&chain_id);
        }
        out
    }

    pub async fn continue_onion(
        &self,
        chain_id: u64,
        start_step: usize,
        params: Vec<Val>,
    ) -> Result<Vec<Val>, BusError> {
        let chain = {
            let table = self.upgrade()?;
            let table = table.read().expect("orchestrator lock");
            table.active_onions.get(&chain_id).cloned()
        };
        let Some(chain) = chain else {
            return Err(BusError::internal("no active onion chain"));
        };
        let Some(step) = chain.steps.get(start_step).cloned() else {
            return unhandled_onion(&chain);
        };
        step.module
            .invoke_onion(
                self,
                OnionInvocation {
                    iface: step.iface,
                    func: step.func,
                    params,
                    chain_id,
                    next_step: start_step + 1,
                },
            )
            .await
    }

    /// Call one `handle(ctx)` slice, encoding and decoding the whole context.
    pub async fn call_slice<Ctx>(&self, iface: &str, ctx: &Ctx) -> Result<Ctx, BusError>
    where
        Ctx: serde::Serialize + serde::de::DeserializeOwned,
    {
        let steps = self.onion_steps(iface, "handle")?;
        let json = serde_json::to_value(ctx).map_err(|err| BusError::internal(err.to_string()))?;
        let value = match steps.iter().find_map(|step| step.params.first()) {
            Some(ty) => json_to_val(ty, &json)?,
            None => plain_json_to_val(&json),
        };
        let out = self.call_onion(iface, "handle", vec![value]).await?;
        match out.into_iter().next() {
            Some(Val::Result(Ok(Some(context)))) => serde_json::from_value(val_to_json(*context))
                .map_err(|err| BusError::internal(err.to_string())),
            Some(Val::Result(Err(Some(error)))) => Err(bus_error_from_val(*error)),
            Some(Val::Result(Err(None))) => Err(BusError::internal("no error was named")),
            _ => Err(BusError::internal("the onion returned no context")),
        }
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

mod host {
    use super::*;
    use bindings::ride::kernel::types::BusError as TypedBusError;
    use bindings::ride::kernel::{process, sys};
    use std::pin::Pin;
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

    impl HostState {
        /// Who answers an import called from inside task group `group`: the
        /// onion hop that group is in the middle of, when it is in one, and
        /// the bus the call goes out on.
        fn onion_target(&self, group: Option<TaskGroupId>) -> (Option<ActiveOnionHop>, Bus) {
            let hop = group.and_then(|group| {
                self.onion_hops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&group)
                    .cloned()
            });
            let bus = hop
                .as_ref()
                .map_or_else(|| self.bus.clone(), |hop| hop.bus.clone());
            (hop, bus)
        }
    }

    #[derive(Clone)]
    struct ActiveOnionHop {
        chain_id: u64,
        next_step: usize,
        iface: String,
        func: String,
        bus: Bus,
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

    fn write_onion_results(slots: &mut [Val], values: Vec<Val>) -> wasmtime::Result<()> {
        if slots.len() != values.len() {
            return Err(wasmtime::Error::msg("onion result arity mismatch"));
        }
        for (slot, value) in slots.iter_mut().zip(values) {
            *slot = value;
        }
        Ok(())
    }

    async fn dispatch_onion(
        bus: Bus,
        iface: String,
        func: String,
        params: Vec<Val>,
        hop: Option<ActiveOnionHop>,
    ) -> Result<Vec<Val>, BusError> {
        if let Some(hop) =
            hop.filter(|hop| wit_interface_matches(&hop.iface, &iface) && hop.func == func)
        {
            bus.continue_onion(hop.chain_id, hop.next_step, params)
                .await
        } else {
            bus.call_onion(&iface, &func, params).await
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
                let (response, io) =
                    wasmtime_wasi_http::default_send_request(request, options).await?;
                Ok((
                    response.map(BodyExt::boxed_unsync),
                    Box::new(io)
                        as Box<
                            dyn std::future::Future<Output = Result<(), wasmtime_wasi_http::Error>>
                                + Send,
                        >,
                ))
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
            let connections =
                crate::host::ConnectionHub::new(bundle_ctx.client_auth.clone(), takeover_paths);
            *bus.connections.lock().unwrap_or_else(|e| e.into_inner()) = Some(connections.clone());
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
                table: ResourceTable::new(),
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

    impl<T: 'static> bindings::ride::kernel::sys::HostWithStore<T> for HasSelf<HostState> {
        async fn env(accessor: &Accessor<T, Self>) -> sys::SysEnv {
            let (host_env, connect_id) = accessor.with(|mut access| {
                let state = access.get();
                (
                    state.bundle_ctx.allows(DangerousPermission::HostEnv),
                    state.connections.connect_id().to_string(),
                )
            });
            let cwd = if host_env {
                std::env::current_dir()
                    .map(|dir| dir.display().to_string())
                    .unwrap_or_default()
            } else {
                "/bundle".into()
            };
            sys::SysEnv {
                cwd,
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                machine_code: if host_env {
                    crate::host::host_machine_code()
                } else {
                    String::new()
                },
                connect_id,
            }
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
            bus.open_network(chain_id, &channel)?;
            let out = bus.run_network(chain_id, 0).await;
            bus.network.retire(chain_id);
            out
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
            let schema = onion_schema(&component, &self.engine, &manifest)?;
            let listener_index = component
                .get_export_index(None, NETWORK_LISTENER_IFACE)
                .and_then(|iface| component.get_export_index(Some(&iface), "handle"));
            Ok(WasmModule {
                runtime: self.clone(),
                component,
                manifest,
                bundle_ctx,
                onion_schema: Arc::new(schema),
                listener_index,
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
            schema: &OnionSchema,
            listener_index: Option<ComponentExportIndex>,
        ) -> Result<(Store<HostState>, Instance), String> {
            let mut linker = Linker::<HostState>::new(&self.engine);
            wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(|err| err.to_string())?;
            wasmtime_wasi::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
            wasmtime_wasi_http::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
            bindings::KernelModule::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                .map_err(|err| err.to_string())?;
            for type_iface in &schema.type_imports {
                let _ = linker.instance(type_iface).map_err(|err| err.to_string())?;
            }
            for interface in &schema.imports {
                let mut instance = linker
                    .instance(&interface.name)
                    .map_err(|err| err.to_string())?;
                for function in &interface.functions {
                    let iface = interface.name.clone();
                    let func_name = function.name.clone();
                    if function.is_async {
                        instance
                            .func_new_concurrent(
                                &function.name,
                                move |accessor, func_ty, params, results| {
                                    let _ = func_ty;
                                    let iface = iface.clone();
                                    let func_name = func_name.clone();
                                    let params = params.to_vec();
                                    let (hop, bus) = accessor.with(|mut access| {
                                        let state = access.get();
                                        let group = *state
                                            .group_tracker
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        state.onion_target(group)
                                    });
                                    Box::pin(async move {
                                        let out =
                                            dispatch_onion(bus, iface, func_name, params, hop)
                                                .await
                                                .map_err(|err| wasmtime::Error::msg(err.message))?;
                                        write_onion_results(results, out)
                                    })
                                },
                            )
                            .map_err(|err| err.to_string())?;
                    } else {
                        instance
                            .func_new_async(
                                &function.name,
                                move |store, func_ty, params, results| {
                                    let _ = func_ty;
                                    let iface = iface.clone();
                                    let func_name = func_name.clone();
                                    let params = params.to_vec();
                                    let group = *store
                                        .data()
                                        .group_tracker
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    let (hop, bus) = store.data().onion_target(group);
                                    Box::new(async move {
                                        let out =
                                            dispatch_onion(bus, iface, func_name, params, hop)
                                                .await
                                                .map_err(|err| wasmtime::Error::msg(err.message))?;
                                        write_onion_results(results, out)
                                    })
                                },
                            )
                            .map_err(|err| err.to_string())?;
                    }
                }
            }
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
        onion_schema: &'a OnionSchema,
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
            .instantiate(
                probe.component,
                probe.bus.clone(),
                probe.bundle_ctx,
                probe.onion_schema,
                None,
            )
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
        let onion_schema = module.onion_schema.clone();
        // Register the harness module so its onion imports (tool-catalog, ...)
        // route back to its own exports, exactly as the production host does.
        let bus = Orchestrator::new().with_module(module).bus();
        let probe = TestProbe {
            runtime: &runtime,
            component: &component,
            bundle_ctx: &bundle_ctx,
            onion_schema: &onion_schema,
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

    enum WasmCommand {
        InvokeEvent {
            bus: Bus,
            invocation: OnionInvocation,
            reply: tokio::sync::oneshot::Sender<Result<Vec<Val>, BusError>>,
        },
        InvokeListener {
            invocation: ListenerInvocation,
            reply: tokio::sync::oneshot::Sender<Result<(), String>>,
        },
        WithInstance {
            task: InstanceTask,
            reply: tokio::sync::oneshot::Sender<Result<Box<dyn std::any::Any + Send>, BusError>>,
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
        bundle_ctx: BundleContext,
        onion_schema: Arc<OnionSchema>,
        listener_index: Option<ComponentExportIndex>,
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
            let module_name = self.manifest.name.clone();
            let bundle_ctx = self.bundle_ctx.clone();
            let schema = self.onion_schema.clone();
            let listener_index = self.listener_index;
            let phase = self.manifest.phase;
            let abort = wasm_executor()
                .spawn(async move {
                    let (mut store, instance) = match runtime
                        .instantiate(&component, init_bus, &bundle_ctx, &schema, listener_index)
                        .await
                    {
                        Ok(value) => value,
                        Err(err) => {
                            while let Some(cmd) = rx.recv().await {
                                match cmd {
                                    WasmCommand::WithInstance { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::InvokeEvent { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::InvokeListener { reply, .. } => {
                                        let _ = reply.send(Err(err.clone()));
                                    }
                                }
                            }
                            return;
                        }
                    };
                    if let Some(url) = bundle_ctx.remote_url.clone() {
                        let bus = store.data().bus.clone();
                        store.data().connections.spawn_remote(bus, url);
                    }
                    let instance = Arc::new(instance);
                    let _ = store
                        .run_concurrent(async move |accessor| {
                            while let Some(cmd) = rx.recv().await {
                                match cmd {
                                    WasmCommand::WithInstance { task, reply } => {
                                        let instance = instance.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let out = task(acc, &instance).await;
                                            let _ = reply.send(out);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::InvokeListener { invocation, reply } => {
                                        let instance = instance.clone();
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let out = invoke_exported_listener(
                                                acc,
                                                &instance,
                                                &module_name,
                                                invocation,
                                            )
                                            .await;
                                            let _ = reply.send(out);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::InvokeEvent {
                                        bus,
                                        invocation,
                                        reply,
                                    } => {
                                        let instance = instance.clone();
                                        let schema = schema.clone();
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = invoke_exported_onion(
                                                acc,
                                                &instance,
                                                &schema,
                                                &module_name,
                                                phase,
                                                bus,
                                                invocation,
                                            )
                                            .await;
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

    pub(super) fn placeholder_val(ty: &Type) -> Val {
        match ty {
            Type::S8 => Val::S8(0),
            Type::U8 => Val::U8(0),
            Type::S16 => Val::S16(0),
            Type::U16 => Val::U16(0),
            Type::S32 => Val::S32(0),
            Type::U32 => Val::U32(0),
            Type::S64 => Val::S64(0),
            Type::U64 => Val::U64(0),
            Type::Float32 => Val::Float32(0.0),
            Type::Float64 => Val::Float64(0.0),
            Type::Char => Val::Char('\0'),
            Type::String => Val::String(String::new()),
            Type::List(_) => Val::List(Vec::new()),
            Type::Map(_) => Val::Map(Vec::new()),
            Type::Record(record) => Val::Record(
                record
                    .fields()
                    .map(|field| (field.name.to_string(), placeholder_val(&field.ty)))
                    .collect(),
            ),
            Type::Tuple(tuple) => {
                Val::Tuple(tuple.types().map(|ty| placeholder_val(&ty)).collect())
            }
            Type::Variant(variant) => variant
                .cases()
                .next()
                .map(|case| {
                    Val::Variant(
                        case.name.to_string(),
                        case.ty.map(|ty| Box::new(placeholder_val(&ty))),
                    )
                })
                .unwrap_or_else(|| Val::Variant(String::new(), None)),
            Type::Enum(enumeration) => {
                Val::Enum(enumeration.names().next().unwrap_or_default().to_string())
            }
            Type::Option(_) => Val::Option(None),
            Type::Result(result) => {
                Val::Result(Ok(result.ok().map(|ty| Box::new(placeholder_val(&ty)))))
            }
            Type::Flags(_) => Val::Flags(Vec::new()),
            Type::FixedLengthList(list) => Val::FixedLengthList(
                (0..list.len())
                    .map(|_| placeholder_val(&list.ty()))
                    .collect(),
            ),
            _ => Val::Bool(false),
        }
    }

    /// Call one module's `handle(channel, ctx)`. The `ctx` borrow is rebuilt
    /// inside this store from the chain id, so the same chain's bytes are seen
    /// by every listener regardless of which store they run in.
    async fn invoke_exported_listener(
        accessor: &Accessor<HostState>,
        instance: &Instance,
        module_name: &str,
        invocation: ListenerInvocation,
    ) -> Result<(), String> {
        let index = accessor.with(|mut store| {
            *store
                .get()
                .listener_index
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        });
        let index = index.ok_or_else(|| {
            format!("module `{module_name}` does not export `{NETWORK_LISTENER_IFACE}`")
        })?;
        let func = accessor
            .with(|mut store| instance.get_func(&mut store, index))
            .ok_or_else(|| format!("module `{module_name}` listener is not callable"))?;
        // A synthetic borrow carries its chain id as the representation and
        // needs no table entry, which is what lets the same chain be borrowed
        // by a listener living in a different store.
        let ctx: Resource<NetworkContext> = Resource::new_borrow(invocation.chain_id as u32);
        let ctx = accessor
            .with(|mut store| ResourceAny::try_from_resource(ctx, &mut store))
            .map_err(|err| err.to_string())?;
        let params = vec![Val::String(invocation.channel), Val::Resource(ctx)];
        let mut results = vec![Val::Result(Ok(None))];
        let call = accessor
            .with(|mut store| func.start_call_concurrent(&mut store, &params, &mut results))
            .map_err(|err| BusError::trapped(module_name, err.to_string()).message)?;
        let group = call.group();
        let (hops, bus) = accessor.with(|mut access| {
            let state = access.get();
            (state.onion_hops.clone(), state.bus.clone())
        });
        hops.lock().unwrap_or_else(|e| e.into_inner()).insert(
            group,
            ActiveOnionHop {
                chain_id: invocation.chain_id,
                next_step: 0,
                iface: NETWORK_LISTENER_IFACE.to_string(),
                func: "handle".to_string(),
                bus,
            },
        );
        let finished = func.finish_call_concurrent(accessor, call).await;
        hops.lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&group);
        finished.map_err(|err| BusError::trapped(module_name, err.to_string()).message)?;
        match results.into_iter().next() {
            Some(Val::Result(Ok(_))) => Ok(()),
            Some(Val::Result(Err(Some(err)))) => match *err {
                Val::String(message) => Err(message),
                other => Err(format!("listener returned a non-string error: {other:?}")),
            },
            Some(Val::Result(Err(None))) => Err("listener failed without a message".into()),
            _ => Err(format!(
                "module `{module_name}` listener returned no result"
            )),
        }
    }

    async fn invoke_exported_onion(
        accessor: &Accessor<HostState>,
        instance: &Instance,
        schema: &OnionSchema,
        module_name: &str,
        phase: ModulePhase,
        bus: Bus,
        invocation: OnionInvocation,
    ) -> Result<Vec<Val>, BusError> {
        let function = schema
            .export(&invocation.iface, &invocation.func)
            .ok_or_else(|| {
                BusError::internal(format!(
                    "module `{module_name}` does not export onion `{}`/`{}`",
                    invocation.iface, invocation.func
                ))
            })?;
        let index = function.export_index.ok_or_else(|| {
            BusError::internal(format!(
                "module `{module_name}` onion `{}`/`{}` has no export index",
                invocation.iface, invocation.func
            ))
        })?;
        let func = accessor
            .with(|mut store| instance.get_func(&mut store, index))
            .ok_or_else(|| {
                BusError::internal(format!(
                    "module `{module_name}` onion `{}`/`{}` is not callable",
                    invocation.iface, invocation.func
                ))
            })?;
        let mut results: Vec<Val> = function.results.iter().map(placeholder_val).collect();
        let call = accessor
            .with(|mut store| {
                func.start_call_concurrent(&mut store, &invocation.params, &mut results)
            })
            .map_err(|err| BusError::trapped(module_name, err.to_string()))?;
        let group = call.group();
        let wraps_next = function.imports_same_iface && phase != ModulePhase::Core;
        if wraps_next {
            accessor.with(|mut access| {
                access
                    .get()
                    .onion_hops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        group,
                        ActiveOnionHop {
                            chain_id: invocation.chain_id,
                            next_step: invocation.next_step,
                            iface: invocation.iface.clone(),
                            func: invocation.func.clone(),
                            bus,
                        },
                    );
            });
        }
        let finished = func.finish_call_concurrent(accessor, call).await;
        if wraps_next {
            accessor.with(|mut access| {
                access
                    .get()
                    .onion_hops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&group);
            });
        }
        finished.map_err(|err| BusError::trapped(module_name, err.to_string()))?;
        Ok(results)
    }

    impl BusModule for WasmModule {
        fn manifest(&self) -> ModuleManifest {
            self.manifest.clone()
        }

        fn permissions(&self) -> BundlePermissions {
            self.bundle_ctx.permissions.clone()
        }

        fn onion_schema(&self) -> OnionSchema {
            (*self.onion_schema).clone()
        }

        fn invoke_onion(
            &self,
            bus: &Bus,
            invocation: OnionInvocation,
        ) -> BoxFuture<'_, Result<Vec<Val>, BusError>> {
            let sender = self.sender(bus);
            let bus = bus.clone();
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::InvokeEvent {
                        bus,
                        invocation,
                        reply,
                    })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module onion call cancelled")
                })?
            })
        }

        fn invoke_listener(
            &self,
            bus: &Bus,
            invocation: ListenerInvocation,
        ) -> BoxFuture<'_, Result<(), String>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::InvokeListener { invocation, reply })
                    .map_err(|_| "wasm module actor stopped".to_string())?;
                rx.await
                    .map_err(|_| "wasm module listener call cancelled".to_string())?
            })
        }

        fn run_instance(
            &self,
            bus: &Bus,
            task: InstanceTask,
        ) -> BoxFuture<'_, Result<Box<dyn std::any::Any + Send>, BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::WithInstance { task, reply })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module instance call cancelled")
                })?
            })
        }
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

    const TEST_IFACE: &str = "test:onion/calc@0.1.0";

    #[derive(Clone)]
    enum TestBehavior {
        Echo,
        AddThenNext(u64, u64),
        ShortCircuit(Val),
        Reenter,
        Rpc,
    }

    struct TestOnionModule {
        name: &'static str,
        phase: ModulePhase,
        imports_same_iface: bool,
        behavior: TestBehavior,
        calls: Arc<Mutex<Vec<String>>>,
        schema_override: Option<OnionSchema>,
    }

    fn test_onion_schema(
        imports_same_iface: bool,
        params: Vec<Type>,
        results: Vec<Type>,
    ) -> OnionSchema {
        let function = OnionFunction {
            name: "compute".into(),
            params,
            results,
            is_async: false,
            imports_same_iface,
            export_index: None,
        };
        let interface = OnionInterface {
            name: TEST_IFACE.into(),
            functions: vec![function],
        };
        OnionSchema {
            imports: imports_same_iface
                .then(|| interface.clone())
                .into_iter()
                .collect(),
            exports: vec![interface],
            ..OnionSchema::default()
        }
    }

    impl BusModule for TestOnionModule {
        fn manifest(&self) -> ModuleManifest {
            let mut manifest = ModuleManifest::new(self.name)
                .with_phase(self.phase)
                .with_accept(TEST_IFACE);
            if self.imports_same_iface {
                manifest = manifest.with_emit(TEST_IFACE);
            }
            manifest
        }

        fn onion_schema(&self) -> OnionSchema {
            self.schema_override.clone().unwrap_or_else(|| {
                test_onion_schema(self.imports_same_iface, vec![Type::String], vec![Type::U64])
            })
        }

        fn invoke_onion(
            &self,
            bus: &Bus,
            invocation: OnionInvocation,
        ) -> BoxFuture<'_, Result<Vec<Val>, BusError>> {
            self.calls.lock().unwrap().push(self.name.to_string());
            let behavior = self.behavior.clone();
            let bus = bus.clone();
            Box::pin(async move {
                match behavior {
                    TestBehavior::Echo => Ok(invocation.params),
                    TestBehavior::AddThenNext(add, mul) => {
                        let mut params = invocation.params;
                        if let Some(Val::U64(n)) = params.first_mut() {
                            *n += add;
                        }
                        let mut out = bus
                            .continue_onion(invocation.chain_id, invocation.next_step, params)
                            .await?;
                        if let Some(Val::U64(n)) = out.first_mut() {
                            *n *= mul;
                        }
                        Ok(out)
                    }
                    TestBehavior::ShortCircuit(value) => Ok(vec![value]),
                    TestBehavior::Reenter => {
                        if matches!(invocation.params.first(), Some(Val::U64(0))) {
                            return bus
                                .call_onion(&invocation.iface, &invocation.func, vec![Val::U64(1)])
                                .await;
                        }
                        Ok(invocation.params)
                    }
                    TestBehavior::Rpc => Ok(vec![Val::Bool(true)]),
                }
            })
        }
    }

    fn test_module(
        name: &'static str,
        phase: ModulePhase,
        imports_same_iface: bool,
        behavior: TestBehavior,
        calls: Arc<Mutex<Vec<String>>>,
    ) -> TestOnionModule {
        TestOnionModule {
            name,
            phase,
            imports_same_iface,
            behavior,
            calls,
            schema_override: None,
        }
    }

    #[tokio::test]
    async fn koa_around_orders_intercept_extension_core() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "intercept",
                ModulePhase::Intercept,
                true,
                TestBehavior::AddThenNext(10, 2),
                calls.clone(),
            ))
            .with_module(test_module(
                "extension",
                ModulePhase::Extension,
                true,
                TestBehavior::AddThenNext(5, 1),
                calls.clone(),
            ))
            .with_module(test_module(
                "core",
                ModulePhase::Core,
                false,
                TestBehavior::Echo,
                calls.clone(),
            ))
            .bus();
        let out = bus
            .call_onion(TEST_IFACE, "compute", vec![Val::U64(0)])
            .await
            .unwrap();
        assert_eq!(out, vec![Val::U64(30)]);
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[
                "intercept".to_string(),
                "extension".to_string(),
                "core".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn a_core_module_reenters_the_whole_onion() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "intercept",
                ModulePhase::Intercept,
                true,
                TestBehavior::AddThenNext(0, 1),
                calls.clone(),
            ))
            .with_module(test_module(
                "core",
                ModulePhase::Core,
                true,
                TestBehavior::Reenter,
                calls.clone(),
            ))
            .bus();
        let out = bus
            .call_onion(TEST_IFACE, "compute", vec![Val::U64(0)])
            .await
            .unwrap();
        assert_eq!(out, vec![Val::U64(1)]);
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[
                "intercept".to_string(),
                "core".to_string(),
                "intercept".to_string(),
                "core".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn a_short_circuit_never_reaches_the_core() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "intercept",
                ModulePhase::Intercept,
                true,
                TestBehavior::ShortCircuit(Val::U64(7)),
                calls.clone(),
            ))
            .with_module(test_module(
                "core",
                ModulePhase::Core,
                false,
                TestBehavior::Echo,
                calls.clone(),
            ))
            .bus();
        let out = bus
            .call_onion(TEST_IFACE, "compute", vec![Val::U64(0)])
            .await
            .unwrap();
        assert_eq!(out, vec![Val::U64(7)]);
        assert_eq!(calls.lock().unwrap().as_slice(), &["intercept".to_string()]);
    }

    #[tokio::test]
    async fn arbitrary_function_results_cross_the_onion() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "core",
                ModulePhase::Core,
                false,
                TestBehavior::Rpc,
                calls,
            ))
            .bus();
        let out = bus
            .call_onion(TEST_IFACE, "compute", vec![Val::String("request".into())])
            .await
            .unwrap();
        assert_eq!(out, vec![Val::Bool(true)]);
    }

    #[tokio::test]
    async fn an_unhandled_onion_function_is_not_found() {
        let err = Orchestrator::new()
            .bus()
            .call_onion(TEST_IFACE, "compute", vec![Val::U64(0)])
            .await
            .unwrap_err();
        assert_eq!(err.code, "not_found");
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

    #[test]
    fn mounting_rejects_onion_contract_mismatches() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let first = test_module(
            "first",
            ModulePhase::Extension,
            false,
            TestBehavior::Echo,
            calls.clone(),
        );
        let orchestrator = Orchestrator::new().with_module(first);
        let mismatch = TestOnionModule {
            name: "mismatch",
            phase: ModulePhase::Core,
            imports_same_iface: false,
            behavior: TestBehavior::Echo,
            calls,
            schema_override: None,
        };
        let mut schema = mismatch.onion_schema();
        schema.exports[0].functions[0].params = vec![Type::Bool];
        let mismatch = TestOnionModule {
            schema_override: Some(schema),
            ..mismatch
        };
        assert!(orchestrator.try_mount_module(Arc::new(mismatch)).is_err());
    }

    /// A listener stand-in that records its visits and can call `next`, short
    /// circuit, fail, or emit a chain of its own.
    #[derive(Clone)]
    enum NetworkBehavior {
        WriteThenNext(&'static str, &'static str),
        WriteOnly(&'static str, &'static str),
        Fail(&'static str),
        CatchThenNext(&'static str),
        EmitThenNext(&'static str),
        /// Write before `next`, write again after it returns: the post phase.
        WrapWrite(&'static str, &'static str, &'static str),
        /// Write this chain's own id, so concurrent chains stay distinguishable.
        WriteChainId(&'static str),
        /// Emit an inner chain, finish it, then continue the outer one.
        NestedThenContinue,
    }

    struct TestListenerModule {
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

    fn listener(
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

    fn network_bus(modules: Vec<TestListenerModule>) -> (Bus, Arc<NetworkHub>) {
        let mut orchestrator = Orchestrator::new();
        for module in modules {
            orchestrator = orchestrator.with_module(module);
        }
        let bus = orchestrator.bus();
        let network = Arc::clone(&bus.network);
        (bus, network)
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
}
