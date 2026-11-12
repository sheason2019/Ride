//! Declarative WASIp3 protocol `ride:kernel@0.1.0`: WIT-generated
//! [`CallContext`], [`BusError`], and [`Frame`], together with
//! the host-side `bundle.json` model ([`BundleManifest`], [`ModuleManifest`],
//! [`ModuleTarget`], [`ModulePhase`], [`DangerousPermission`]), [`Bus`],
//! [`BusModule`], [`Bundle`], [`Orchestrator`], and the Wasmtime 50 Component
//! Model runtime ([`WasmRuntime`]). UI view records live in `ui.wit` and are
//! re-exported from [`ui_bindings`].

use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock, Weak};
use tokio::sync::mpsc::{self, UnboundedSender};
use uuid::Uuid;

pub use host::bindings::ride::kernel::types::{BusError, CallContext, Frame};
pub use host::ui_bindings::ride::kernel::ui::{
    AgentView, AskAnswerView, AskOptionView, AskQuestionView, AttachmentInput, ChatImage, ChatPart,
    ChatRow, InboxLine, MenuAnswer, MenuItem, MenuKind, ModelView, ResourceSnapshot, RowSlot,
    SenderView, WithdrawnView,
};
pub(crate) use host::wasm_executor;
pub use host::{WasmModule, WasmRuntime, bindings, ui_bindings};

/// The WIT protocol version of `ride:kernel`.
pub const PROTOCOL_VERSION: &str = "0.1.0";

/// The context key that asks the bus to refuse an unhandled message.
pub const REQUIRE_HANDLED_KEY: &str = "bus.require_handled";

/// The canonical WIT type key shared by independently generated bindings.
pub fn wit_type_key<T: 'static>() -> String {
    let raw = std::any::type_name::<T>();
    let raw = raw.split('<').next().unwrap_or(raw);
    let segments: Vec<&str> = raw.split("::").collect();
    if segments.len() >= 4 {
        let [ns, pkg, iface, ty] = segments[segments.len() - 4..] else {
            unreachable!()
        };
        format!("{ns}:{pkg}/{iface}.{ty}")
    } else {
        segments.last().copied().unwrap_or(raw).to_string()
    }
}

/// The raw WIT source defining `ride:kernel@0.1.0` (WASIp3).
pub const WIT_DEFINITION: &str = include_str!("../wit/ride.wit");

fn default_protocol() -> String {
    PROTOCOL_VERSION.to_string()
}

/// The four strictly isolated host subjects that load and consume modules.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleTarget {
    #[default]
    Kernel,
    Client,
    Ratatui,
    Flutter,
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

/// A declarative selector matching chat rows or parts a UI module renders.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewSelector {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub part_kind: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
}

impl ViewSelector {
    pub fn for_role(role: impl Into<String>) -> Self {
        Self {
            role: Some(role.into()),
            part_kind: None,
            tool_name: None,
        }
    }

    pub fn for_part(kind: impl Into<String>) -> Self {
        Self {
            role: None,
            part_kind: Some(kind.into()),
            tool_name: None,
        }
    }

    pub fn for_tool(name: impl Into<String>) -> Self {
        Self {
            role: None,
            part_kind: Some("tool".into()),
            tool_name: Some(name.into()),
        }
    }

    pub fn matches_row(&self, row: &ChatRow) -> bool {
        self.part_kind.is_none()
            && self.tool_name.is_none()
            && self.role.as_deref() == Some(row.role.as_str())
    }

    pub fn matches_part(&self, part: &ChatPart) -> bool {
        if self.role.is_some() {
            return false;
        }
        if let Some(kind) = &self.part_kind
            && kind != &part.kind
        {
            return false;
        }
        if let Some(tool) = &self.tool_name
            && part.name.as_deref() != Some(tool.as_str())
        {
            return false;
        }
        self.part_kind.is_some() || self.tool_name.is_some()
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
    /// Matching rules for `ratatui` / `flutter` view modules.
    #[serde(default)]
    pub selectors: Vec<ViewSelector>,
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
            selectors: Vec::new(),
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

    pub fn with_selector(mut self, selector: ViewSelector) -> Self {
        self.selectors.push(selector);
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
    for pattern in &module.emits {
        if pattern.is_empty() || pattern == "*" || pattern == ".*" || pattern == ":*" {
            return Err(format!(
                "module `{}` has an invalid outbound emit `{pattern}`: emits need a concrete target or namespace prefix",
                module.name
            ));
        }
    }
    if module.accepts.iter().any(String::is_empty) {
        return Err(format!(
            "module `{}` has an empty inbound accept pattern",
            module.name
        ));
    }
    Ok(())
}

/// Where a bundle's modules run and what they may reach.
#[derive(Debug, Clone)]
pub struct BundleContext {
    pub bundle_name: String,
    pub sandbox_dir: std::path::PathBuf,
    pub permissions: BundlePermissions,
    pub client_auth: Option<crate::auth::ClientCredential>,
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
        }
    }

    pub fn with_client_auth(mut self, credential: crate::auth::ClientCredential) -> Self {
        self.client_auth = Some(credential);
        self
    }

    pub fn allows(&self, permission: DangerousPermission) -> bool {
        self.permissions.allows(permission)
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

impl Default for CallContext {
    fn default() -> Self {
        Self {
            trace_id: String::new(),
            caller: String::new(),
            chain_id: 0,
            chain_step: 0,
            bag: Vec::new(),
        }
    }
}

impl CallContext {
    pub fn get_bytes(&self, key: &str) -> Option<&[u8]> {
        self.bag
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_slice())
    }

    pub fn set_bytes(&mut self, key: impl Into<String>, bytes: impl Into<Vec<u8>>) {
        let key = key.into();
        let bytes = bytes.into();
        if let Some(entry) = self.bag.iter_mut().find(|(k, _)| *k == key) {
            entry.1 = bytes;
        } else {
            self.bag.push((key, bytes));
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        std::str::from_utf8(self.get_bytes(key)?).ok()
    }

    pub fn set(&mut self, key: impl Into<String>, val: impl Into<String>) {
        self.set_bytes(key, val.into().into_bytes());
    }

    pub fn with(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.set(key, val);
        self
    }

    pub fn provide<T: Serialize + 'static>(mut self, value: &T) -> Result<Self, BusError> {
        self.insert_typed(value)?;
        Ok(self)
    }

    pub fn insert_typed<T: Serialize + 'static>(&mut self, value: &T) -> Result<(), BusError> {
        let body = serde_json::to_vec(value).map_err(|err| BusError::internal(err.to_string()))?;
        self.set_bytes(wit_type_key::<T>(), body);
        Ok(())
    }

    pub fn extract<T: DeserializeOwned + 'static>(&self) -> Result<Option<T>, BusError> {
        let Some(bytes) = self.get_bytes(&wit_type_key::<T>()) else {
            return Ok(None);
        };
        serde_json::from_slice(bytes)
            .map(Some)
            .map_err(|err| BusError::invalid(err.to_string()))
    }

    pub fn require<T: DeserializeOwned + 'static>(&self) -> Result<T, BusError> {
        self.extract::<T>()?.ok_or_else(|| {
            BusError::new(
                "missing_context",
                format!(
                    "required WIT context `{}` not found in CallContext",
                    wit_type_key::<T>()
                ),
            )
            .with_status(400)
        })
    }

    pub fn remove_typed<T: 'static>(&mut self) -> bool {
        let key = wit_type_key::<T>();
        if let Some(index) = self.bag.iter().position(|(k, _)| *k == key) {
            self.bag.remove(index);
            true
        } else {
            false
        }
    }

    pub fn required() -> Self {
        Self::default().require_handled()
    }

    pub fn require_handled(mut self) -> Self {
        self.set(REQUIRE_HANDLED_KEY, "true");
        self
    }

    pub fn requires_handled(&self) -> bool {
        self.get(REQUIRE_HANDLED_KEY) == Some("true")
    }
}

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

    pub fn json<T: Serialize>(head: impl Into<String>, value: &T) -> Result<Self, BusError> {
        let body = serde_json::to_vec(value).map_err(|err| BusError::internal(err.to_string()))?;
        Ok(Self {
            head: head.into(),
            body,
        })
    }

    pub fn decode<T: DeserializeOwned>(&self) -> Result<T, BusError> {
        serde_json::from_slice(&self.body).map_err(|err| BusError::internal(err.to_string()))
    }

    pub fn from_wit<T: Serialize + 'static>(value: &T) -> Result<Self, BusError> {
        let body = serde_json::to_vec(value).map_err(|err| BusError::internal(err.to_string()))?;
        Ok(Self {
            head: wit_type_key::<T>(),
            body,
        })
    }

    pub fn to_wit<T: DeserializeOwned + 'static>(&self) -> Result<T, BusError> {
        let expected = wit_type_key::<T>();
        if !self.head.is_empty() && self.head != expected {
            return Err(BusError::invalid(format!(
                "expected frame `{expected}`, got `{}`",
                self.head
            )));
        }
        serde_json::from_slice(&self.body).map_err(|err| BusError::internal(err.to_string()))
    }
}

/// The unified declarative module interface matching `world module` in
/// `ride:kernel@0.1.0` (WASIp3).
pub trait BusModule: Send + Sync + 'static {
    fn manifest(&self) -> ModuleManifest;

    fn permissions(&self) -> BundlePermissions {
        BundlePermissions::default()
    }

    fn call(
        &self,
        bus: &Bus,
        ctx: CallContext,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<Frame, BusError>> {
        let _ = (bus, ctx, input);
        let target = target.to_string();
        Box::pin(async move { Err(BusError::not_found(target)) })
    }

    fn open(
        &self,
        bus: &Bus,
        ctx: CallContext,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, BusError>>, BusError>> {
        let _ = (bus, ctx, input);
        let target = target.to_string();
        Box::pin(async move { Err(BusError::not_found(target)) })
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

type LinkSenders = Arc<std::sync::Mutex<Vec<UnboundedSender<Frame>>>>;

/// Whether `pattern` matches `target`: `*` matches every public target,
/// `prefix.*` and `prefix:*` match a non-empty suffix, and anything else is
/// an exact name.
fn pattern_matches(pattern: &str, target: &str) -> bool {
    match pattern {
        "*" => target != "__ride_pump",
        pattern if pattern.ends_with(".*") || pattern.ends_with(":*") => {
            let prefix = &pattern[..pattern.len() - 1];
            target.starts_with(prefix) && target.len() > prefix.len()
        }
        pattern => pattern == target,
    }
}

/// Exact names beat prefix wildcards, which beat the global `*`.
fn specificity(pattern: &str) -> u8 {
    if pattern == "*" {
        0
    } else if pattern.ends_with(".*") || pattern.ends_with(":*") {
        1
    } else {
        2
    }
}

fn check_emit_allowed(
    table: &RoutingTable,
    caller: &str,
    target: &str,
    input: &Frame,
) -> Result<(), BusError> {
    if caller.is_empty() {
        return Ok(());
    }
    let Some(entry) = table
        .modules
        .iter()
        .find(|entry| entry.manifest.name == caller)
    else {
        // A context naming no mounted module is a host/test identity.
        return Ok(());
    };
    let specific = (target == "link.send").then(|| format!("link.frame:{}", input.head));
    let raw = target.split_once("__").map(|(_, raw)| raw);
    let allowed = entry.manifest.emits.iter().any(|pattern| {
        pattern_matches(pattern, target)
            || specific
                .as_deref()
                .is_some_and(|specific| pattern_matches(pattern, specific))
            || raw.is_some_and(|raw| pattern_matches(pattern, raw))
    });
    if allowed {
        Ok(())
    } else {
        Err(BusError::new(
            "undeclared_emit",
            format!("module `{caller}` did not declare `{target}` in `emits`"),
        )
        .with_status(403))
    }
}

#[derive(Clone)]
struct ModuleEntry {
    module: Arc<dyn BusModule>,
    manifest: ModuleManifest,
    permissions: BundlePermissions,
    prefix: String,
    order: usize,
}

#[derive(Clone)]
struct ChainStep {
    module: Arc<dyn BusModule>,
    module_name: String,
    local_target: String,
    phase: ModulePhase,
    order: usize,
}

#[derive(Clone)]
struct ActiveChain {
    original_target: String,
    steps: Arc<[ChainStep]>,
}

#[derive(Default)]
struct RoutingTable {
    target: ModuleTarget,
    modules: Vec<ModuleEntry>,
    link_senders: LinkSenders,
    parent: Option<Bus>,
    children: Vec<Bus>,
    active_chains: HashMap<u64, ActiveChain>,
    next_chain_id: u64,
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
    /// The module this bus is bound to, when a module is the caller.
    bound_caller: Option<Arc<str>>,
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
        if let Err(err) = validate_module_patterns(&manifest) {
            panic!("{err}");
        }
        let mut table = self.table.write().expect("orchestrator lock");
        if manifest.target != table.target {
            return;
        }
        let order = table.modules.len();
        let permissions = module.permissions();
        let prefix = unique_prefix(&table, &manifest.name);
        table.modules.push(ModuleEntry {
            module,
            manifest,
            permissions,
            prefix,
            order,
        });
    }

    pub fn bus(&self) -> Bus {
        Bus {
            table: Arc::downgrade(&self.table),
            bound_caller: None,
        }
    }
}

fn sanitize_module_prefix(module_name: &str) -> String {
    let sanitized: String = module_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches('_');
    if trimmed.is_empty() {
        "module".to_string()
    } else {
        trimmed.to_string()
    }
}

fn unique_prefix(table: &RoutingTable, module_name: &str) -> String {
    let base = sanitize_module_prefix(module_name);
    let mut prefix = base.clone();
    let mut n = 2;
    while table.modules.iter().any(|entry| entry.prefix == prefix) {
        prefix = format!("{base}_{n}");
        n += 1;
    }
    prefix
}

fn phase_rank(phase: ModulePhase) -> u8 {
    match phase {
        ModulePhase::Intercept => 0,
        ModulePhase::Extension => 1,
        ModulePhase::Core => 2,
    }
}

fn chain_for(table: &RoutingTable, target: &str) -> Vec<ChainStep> {
    let mut steps = Vec::new();
    for entry in &table.modules {
        let direct = entry
            .manifest
            .accepts
            .iter()
            .filter(|pattern| pattern_matches(pattern, target))
            .max_by_key(|pattern| specificity(pattern));
        let local_target = if direct.is_some() {
            target.to_string()
        } else if let Some(unprefixed) = unprefixed_target(&entry.prefix, target)
            && entry
                .manifest
                .accepts
                .iter()
                .any(|pattern| pattern_matches(pattern, &unprefixed))
        {
            unprefixed
        } else {
            continue;
        };
        steps.push(ChainStep {
            module: entry.module.clone(),
            module_name: entry.manifest.name.clone(),
            local_target,
            phase: entry.manifest.phase,
            order: entry.order,
        });
    }
    steps.sort_by_key(|step| (phase_rank(step.phase), step.order));
    steps
}

fn unprefixed_target(prefix: &str, target: &str) -> Option<String> {
    let marker = format!("{prefix}__");
    if let Some(rest) = target.strip_prefix(&marker) {
        return Some(rest.to_string());
    }
    let (namespace, tail) = target.split_once('.')?;
    let rest = tail.strip_prefix(&marker)?;
    Some(format!("{namespace}.{rest}"))
}

/// Turns `(module, name)` pairs into unique tool names, prefixing collisions.
pub fn disambiguate_names(entries: &[(String, String)]) -> Vec<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (_, name) in entries {
        *counts.entry(name.as_str()).or_default() += 1;
    }
    entries
        .iter()
        .map(|(module, name)| {
            if counts[name.as_str()] >= 2 {
                format!("{}__{name}", sanitize_module_prefix(module))
            } else {
                name.clone()
            }
        })
        .collect()
}

impl Bus {
    fn upgrade(&self) -> Result<Arc<RwLock<RoutingTable>>, BusError> {
        self.table
            .upgrade()
            .ok_or_else(|| BusError::internal("kernel orchestrator is closed"))
    }

    fn parent(&self) -> Option<Bus> {
        let table = self.upgrade().ok()?;
        let table = table.read().expect("orchestrator lock");
        table.parent.clone()
    }

    pub fn target(&self) -> ModuleTarget {
        self.upgrade()
            .map(|table| table.read().expect("orchestrator lock").target)
            .unwrap_or_default()
    }

    fn for_caller(&self, caller: &str) -> Bus {
        Bus {
            table: self.table.clone(),
            bound_caller: Some(Arc::from(caller)),
        }
    }

    fn check_emit(&self, caller: &str, target: &str, input: &Frame) -> Result<(), BusError> {
        let table = self.upgrade()?;
        let table = table.read().expect("orchestrator lock");
        check_emit_allowed(&table, caller, target, input)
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

    fn chain(&self, chain_id: u64) -> Result<Option<ActiveChain>, BusError> {
        if chain_id == 0 {
            return Ok(None);
        }
        let table = self.upgrade()?;
        let table = table.read().expect("orchestrator lock");
        Ok(table.active_chains.get(&chain_id).cloned())
    }

    fn begin_chain(&self, target: &str) -> Result<Option<(u64, Arc<[ChainStep]>)>, BusError> {
        let table = self.upgrade()?;
        let mut table = table.write().expect("orchestrator lock");
        let steps = chain_for(&table, target);
        if steps.is_empty() {
            return Ok(None);
        }
        table.next_chain_id += 1;
        let chain_id = table.next_chain_id;
        let steps: Arc<[ChainStep]> = steps.into();
        table.active_chains.insert(
            chain_id,
            ActiveChain {
                original_target: target.to_string(),
                steps: steps.clone(),
            },
        );
        Ok(Some((chain_id, steps)))
    }

    pub async fn call(&self, target: &str, input: Frame) -> Result<Frame, BusError> {
        self.call_with(CallContext::default(), target, input).await
    }

    pub async fn call_with(
        &self,
        mut ctx: CallContext,
        target: &str,
        input: Frame,
    ) -> Result<Frame, BusError> {
        if let Some(caller) = &self.bound_caller {
            ctx.caller = caller.to_string();
        }
        if ctx.trace_id.is_empty() {
            ctx.trace_id = Uuid::new_v4().to_string();
        }
        self.check_emit(&ctx.caller, target, &input)?;
        if target == "link.send" {
            self.link_send(input)?;
            return Ok(Frame::empty());
        }
        let requires_handled = ctx.requires_handled();
        let Some((chain_id, steps)) = self.begin_chain(target)? else {
            if let Some(parent) = self.parent() {
                let parent_ctx = CallContext {
                    chain_id: 0,
                    chain_step: 0,
                    caller: String::new(),
                    ..ctx
                };
                return Box::pin(parent.call_with(parent_ctx, target, input)).await;
            }
            return if requires_handled {
                Err(BusError::not_found(target))
            } else {
                Ok(input)
            };
        };
        let guard = ChainGuard {
            bus: self.clone(),
            chain_id,
        };
        let step = steps[0].clone();
        let step_ctx = CallContext {
            chain_id,
            chain_step: 1,
            ..ctx
        };
        let out = step
            .module
            .call(
                &self.for_caller(&step.module_name),
                step_ctx,
                &step.local_target,
                input,
            )
            .await;
        drop(guard);
        out
    }

    pub async fn next(&self, ctx: CallContext, input: Frame) -> Result<Frame, BusError> {
        let Some(chain) = self.chain(ctx.chain_id)? else {
            return Err(BusError::internal("no active onion chain"));
        };
        let idx = ctx.chain_step as usize;
        if idx < chain.steps.len() {
            let step = chain.steps[idx].clone();
            let next_ctx = CallContext {
                chain_step: ctx.chain_step + 1,
                ..ctx
            };
            step.module
                .call(
                    &self.for_caller(&step.module_name),
                    next_ctx,
                    &step.local_target,
                    input,
                )
                .await
        } else if let Some(parent) = self.parent() {
            let parent_ctx = CallContext {
                chain_id: 0,
                chain_step: 0,
                caller: String::new(),
                ..ctx
            };
            parent
                .call_with(parent_ctx, &chain.original_target, input)
                .await
        } else if ctx.requires_handled() {
            Err(BusError::not_found(&chain.original_target))
        } else {
            Ok(input)
        }
    }

    pub async fn open(
        &self,
        target: &str,
        input: Frame,
    ) -> Result<BoxStream<'static, Result<Frame, BusError>>, BusError> {
        self.open_with(CallContext::default(), target, input).await
    }

    pub async fn open_with(
        &self,
        mut ctx: CallContext,
        target: &str,
        input: Frame,
    ) -> Result<BoxStream<'static, Result<Frame, BusError>>, BusError> {
        if let Some(caller) = &self.bound_caller {
            ctx.caller = caller.to_string();
        }
        if ctx.trace_id.is_empty() {
            ctx.trace_id = Uuid::new_v4().to_string();
        }
        self.check_emit(&ctx.caller, target, &input)?;
        let requires_handled = ctx.requires_handled();
        let Some((chain_id, steps)) = self.begin_chain(target)? else {
            if let Some(parent) = self.parent() {
                let parent_ctx = CallContext {
                    chain_id: 0,
                    chain_step: 0,
                    caller: String::new(),
                    ..ctx
                };
                return Box::pin(parent.open_with(parent_ctx, target, input)).await;
            }
            return if requires_handled {
                Err(BusError::not_found(target))
            } else {
                Ok(stream::empty().boxed())
            };
        };
        let guard = ChainGuard {
            bus: self.clone(),
            chain_id,
        };
        let step = steps[0].clone();
        let step_ctx = CallContext {
            chain_id,
            chain_step: 1,
            ..ctx
        };
        let inner = step
            .module
            .open(
                &self.for_caller(&step.module_name),
                step_ctx,
                &step.local_target,
                input,
            )
            .await?;
        Ok(Box::pin(stream::unfold(
            (inner, guard),
            |(mut inner, guard)| async move {
                match inner.next().await {
                    Some(item) => Some((item, (inner, guard))),
                    None => None,
                }
            },
        )))
    }

    pub async fn next_open(
        &self,
        ctx: CallContext,
        input: Frame,
    ) -> Result<BoxStream<'static, Result<Frame, BusError>>, BusError> {
        let Some(chain) = self.chain(ctx.chain_id)? else {
            return Err(BusError::internal("no active onion chain"));
        };
        let idx = ctx.chain_step as usize;
        if idx < chain.steps.len() {
            let step = chain.steps[idx].clone();
            let next_ctx = CallContext {
                chain_step: ctx.chain_step + 1,
                ..ctx
            };
            step.module
                .open(
                    &self.for_caller(&step.module_name),
                    next_ctx,
                    &step.local_target,
                    input,
                )
                .await
        } else if let Some(parent) = self.parent() {
            let parent_ctx = CallContext {
                chain_id: 0,
                chain_step: 0,
                caller: String::new(),
                ..ctx
            };
            parent
                .open_with(parent_ctx, &chain.original_target, input)
                .await
        } else if ctx.requires_handled() {
            Err(BusError::not_found(&chain.original_target))
        } else {
            Ok(stream::empty().boxed())
        }
    }

    pub fn link_send(&self, frame: Frame) -> Result<(), BusError> {
        if let Some(caller) = &self.bound_caller {
            self.check_emit(caller, "link.send", &frame)?;
        }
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
            Err(BusError::new(
                "link_unavailable",
                "no active websocket link attached to orchestrator",
            ))
        }
    }

    pub async fn link_receive(&self, frame: Frame) -> Result<(), BusError> {
        let target = format!("link.frame:{}", frame.head);
        let _ = self.call(&target, frame.clone()).await;
        for child in self.children() {
            let _ = Box::pin(child.link_receive(frame.clone())).await;
        }
        Ok(())
    }

    pub async fn link_open(&self, peer_meta: Frame) -> Result<(), BusError> {
        let _ = self.call("link.open", peer_meta.clone()).await;
        for child in self.children() {
            let _ = Box::pin(child.link_open(peer_meta.clone())).await;
        }
        Ok(())
    }

    pub async fn link_close(&self) -> Result<(), BusError> {
        let _ = self.call("link.close", Frame::empty()).await;
        for child in self.children() {
            let _ = Box::pin(child.link_close()).await;
        }
        Ok(())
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
}

struct ChainGuard {
    bus: Bus,
    chain_id: u64,
}

impl Drop for ChainGuard {
    fn drop(&mut self) {
        if let Ok(table) = self.bus.upgrade()
            && let Ok(mut table) = table.write()
        {
            table.active_chains.remove(&self.chain_id);
        }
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

    pub mod ui_bindings {
        wasmtime::component::bindgen!({
            path: "wit",
            world: "ui-contract",
            additional_derives: [
                PartialEq,
                serde::Serialize,
                serde::Deserialize,
            ],
        });
    }

    pub struct HostState {
        bus: Bus,
        /// The bus each active onion chain entered this module through, with
        /// the number of live re-entries of the same chain (nested calls).
        chain_buses: HashMap<u64, (Bus, usize)>,
        module_name: String,
        wasi: WasiCtx,
        http_ctx: wasmtime_wasi_http::WasiHttpCtx,
        http_hooks: RideHttpHooks,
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
        fn new(bus: Bus, module_name: impl Into<String>, bundle_ctx: BundleContext) -> Self {
            let http_hooks = RideHttpHooks {
                allow_net: bundle_ctx.allows(DangerousPermission::HostNet),
                client_auth: bundle_ctx.client_auth.clone(),
            };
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
                chain_buses: HashMap::new(),
                module_name: module_name.into(),
                wasi: builder.build(),
                http_ctx: wasmtime_wasi_http::WasiHttpCtx::new(),
                http_hooks,
                table: ResourceTable::new(),
            }
        }

        fn bus_for<T>(accessor: &Accessor<T, HasSelf<Self>>, chain_id: u64) -> Bus {
            accessor.with(|mut access| {
                let state = access.get();
                state
                    .chain_buses
                    .get(&chain_id)
                    .map(|(bus, _)| bus.clone())
                    .unwrap_or_else(|| state.bus.clone())
            })
        }

        fn ensure_bus(&mut self, bus: Bus) {
            if self.bus.upgrade().is_err() {
                self.bus = bus;
            }
        }

        fn register_bus(&mut self, chain_id: u64, bus: Bus) {
            self.ensure_bus(bus.clone());
            if chain_id == 0 {
                return;
            }
            if let Some((_, refs)) = self.chain_buses.get_mut(&chain_id) {
                *refs += 1;
            } else {
                self.chain_buses.insert(chain_id, (bus, 1));
            }
        }

        fn unregister_bus(&mut self, chain_id: u64) {
            if chain_id == 0 {
                return;
            }
            if let Some((_, refs)) = self.chain_buses.get_mut(&chain_id) {
                *refs = refs.saturating_sub(1);
                if *refs == 0 {
                    self.chain_buses.remove(&chain_id);
                }
            }
        }

        fn module_name<T>(accessor: &Accessor<T, HasSelf<Self>>) -> String {
            accessor.with(|mut access| access.get().module_name.clone())
        }
    }

    impl bindings::ride::kernel::types::Host for HostState {}

    impl bindings::ride::kernel::bus::Host for HostState {}

    impl<T: 'static> bindings::ride::kernel::bus::HostWithStore<T> for HasSelf<HostState> {
        async fn call(
            accessor: &Accessor<T, Self>,
            mut ctx: CallContext,
            target: String,
            input: Frame,
        ) -> Result<Frame, BusError> {
            ctx.caller = HostState::module_name(accessor);
            HostState::bus_for(accessor, ctx.chain_id)
                .call_with(ctx, &target, input)
                .await
        }

        async fn next(
            accessor: &Accessor<T, Self>,
            mut ctx: CallContext,
            input: Frame,
        ) -> Result<Frame, BusError> {
            ctx.caller = HostState::module_name(accessor);
            HostState::bus_for(accessor, ctx.chain_id)
                .next(ctx, input)
                .await
        }

        async fn open(
            accessor: &Accessor<T, Self>,
            mut ctx: CallContext,
            target: String,
            input: Frame,
        ) -> Result<StreamReader<Result<Frame, BusError>>, BusError> {
            ctx.caller = HostState::module_name(accessor);
            let stream = HostState::bus_for(accessor, ctx.chain_id)
                .open_with(ctx, &target, input)
                .await?;
            accessor
                .with(|mut access| StreamReader::new(&mut access, FrameProducer { stream }))
                .map_err(|err| BusError::internal(err.to_string()))
        }

        async fn next_open(
            accessor: &Accessor<T, Self>,
            mut ctx: CallContext,
            input: Frame,
        ) -> Result<StreamReader<Result<Frame, BusError>>, BusError> {
            ctx.caller = HostState::module_name(accessor);
            let stream = HostState::bus_for(accessor, ctx.chain_id)
                .next_open(ctx, input)
                .await?;
            accessor
                .with(|mut access| StreamReader::new(&mut access, FrameProducer { stream }))
                .map_err(|err| BusError::internal(err.to_string()))
        }
    }

    struct FrameProducer {
        stream: BoxStream<'static, Result<Frame, BusError>>,
    }

    impl<D> StreamProducer<D> for FrameProducer {
        type Item = Result<Frame, BusError>;
        type Buffer = Option<Self::Item>;

        fn poll_produce<'a>(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            _store: StoreContextMut<'a, D>,
            mut dst: Destination<'a, Self::Item, Self::Buffer>,
            finish: bool,
        ) -> Poll<wasmtime::Result<StreamResult>> {
            match self.stream.as_mut().poll_next(cx) {
                Poll::Ready(Some(item)) => {
                    dst.set_buffer(Some(item));
                    Poll::Ready(Ok(StreamResult::Completed))
                }
                Poll::Ready(None) => Poll::Ready(Ok(StreamResult::Dropped)),
                Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => Poll::Pending,
            }
        }
    }

    struct FrameConsumer {
        tx: UnboundedSender<Result<Frame, BusError>>,
        _done: tokio::sync::oneshot::Sender<()>,
    }

    impl StreamConsumer<HostState> for FrameConsumer {
        type Item = Result<Frame, BusError>;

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
            Ok(WasmModule {
                runtime: self.clone(),
                component,
                manifest,
                bundle_ctx,
                actor: std::sync::Mutex::new(None),
            })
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

        async fn instantiate(
            &self,
            component: &Component,
            bus: Bus,
            module_name: &str,
            bundle_ctx: &BundleContext,
        ) -> Result<(Store<HostState>, bindings::Module), String> {
            let mut linker = Linker::new(&self.engine);
            wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(|err| err.to_string())?;
            wasmtime_wasi::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
            wasmtime_wasi_http::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
            bindings::Module::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                .map_err(|err| err.to_string())?;
            let mut store = Store::new(
                &self.engine,
                HostState::new(bus, module_name, bundle_ctx.clone()),
            );
            let instance = bindings::Module::instantiate_async(&mut store, component, &linker)
                .await
                .map_err(|err| err.to_string())?;
            Ok((store, instance))
        }
    }
    enum WasmCommand {
        Call {
            bus: Bus,
            ctx: CallContext,
            target: String,
            input: Frame,
            reply: tokio::sync::oneshot::Sender<Result<Frame, BusError>>,
        },
        Open {
            bus: Bus,
            ctx: CallContext,
            target: String,
            input: Frame,
            tx: UnboundedSender<Result<Frame, BusError>>,
            ready: tokio::sync::oneshot::Sender<Result<(), BusError>>,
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
            let has_pump = self
                .manifest
                .accepts
                .iter()
                .any(|route| route == "__ride_pump");
            let abort = wasm_executor()
                .spawn(async move {
                    let Ok((mut store, instance)) = runtime
                        .instantiate(&component, init_bus, &module_name, &bundle_ctx)
                        .await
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
                                            CallContext::default(),
                                            "__ride_pump".into(),
                                            Frame::empty(),
                                        )
                                        .await;
                                    Ok(())
                                });
                            }
                            while let Some(cmd) = rx.recv().await {
                                match cmd {
                                    WasmCommand::Call {
                                        bus,
                                        ctx,
                                        target,
                                        input,
                                        reply,
                                    } => {
                                        let chain_id = ctx.chain_id;
                                        accessor.with(|mut access| {
                                            access.get().register_bus(chain_id, bus)
                                        });
                                        let inst = instance.clone();
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = inst
                                                .call_call(acc, ctx, target, input)
                                                .await
                                                .map_err(|err| {
                                                    BusError::trapped(&module_name, err.to_string())
                                                })
                                                .and_then(|inner| inner);
                                            acc.with(|mut access| {
                                                access.get().unregister_bus(chain_id)
                                            });
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::Open {
                                        bus,
                                        ctx,
                                        target,
                                        input,
                                        tx,
                                        ready,
                                    } => {
                                        let chain_id = ctx.chain_id;
                                        accessor.with(|mut access| {
                                            access.get().register_bus(chain_id, bus)
                                        });
                                        let inst = instance.clone();
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let opened = inst
                                                .call_open(acc, ctx, target, input)
                                                .await
                                                .map_err(|err| {
                                                    BusError::trapped(&module_name, err.to_string())
                                                })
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
                                                        .map_err(|err| {
                                                            BusError::internal(err.to_string())
                                                        });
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
                                            acc.with(|mut access| {
                                                access.get().unregister_bus(chain_id)
                                            });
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

        fn permissions(&self) -> BundlePermissions {
            self.bundle_ctx.permissions.clone()
        }

        fn call(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let sender = self.sender(bus);
            let bus = bus.clone();
            let target = target.to_string();
            Box::pin(async move {
                let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::Call {
                        bus,
                        ctx,
                        target,
                        input,
                        reply: reply_tx,
                    })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                reply_rx
                    .await
                    .map_err(|_| BusError::new("module_cancelled", "wasm module call cancelled"))?
            })
        }

        fn open(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, BusError>>, BusError>> {
            let sender = self.sender(bus);
            let bus = bus.clone();
            let target = target.to_string();
            Box::pin(async move {
                let (tx, rx) = mpsc::unbounded_channel();
                let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::Open {
                        bus,
                        ctx,
                        target,
                        input,
                        tx,
                        ready: ready_tx,
                    })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                ready_rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module open cancelled")
                })??;
                Ok(stream::unfold(rx, |mut rx| async move {
                    let item = rx.recv().await?;
                    Some((item, rx))
                })
                .boxed())
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn wit_protocol_is_purely_declarative_over_bus() {
        assert_eq!(PROTOCOL_VERSION, "0.1.0");
        assert!(WIT_DEFINITION.contains("package ride:kernel@0.1.0;"));
        assert!(WIT_DEFINITION.contains("interface bus"));
        assert!(WIT_DEFINITION.contains("next: async func"));
        assert!(!WIT_DEFINITION.contains("export manifest"));
        assert!(!WIT_DEFINITION.contains("capability"));
        assert!(!WIT_DEFINITION.contains("catalog"));
        assert!(WIT_DEFINITION.contains("bag: list<tuple<string, list<u8>>>"));
        assert!(!WIT_DEFINITION.contains("register-provider"));
        assert!(!WIT_DEFINITION.contains("register-tool"));
        assert!(!WIT_DEFINITION.contains("chat-row"));
        let ui = include_str!("../wit/ui.wit");
        assert!(ui.contains("world ui-contract"));
        assert!(ui.contains("record chat-row"));
        assert!(!ui.contains("package ride:kernel"));
    }

    // ---- Koa onion middleware ----

    struct Intercept {
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl BusModule for Intercept {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("intercept")
                .with_phase(ModulePhase::Intercept)
                .with_accept("*")
        }

        fn call(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let bus = bus.clone();
            let target = target.to_string();
            let calls = self.calls.clone();
            Box::pin(async move {
                calls.lock().unwrap().push(format!("intercept:{target}"));
                assert_eq!(ctx.caller, "tester");
                match bus.next(ctx.with("intercepted", "yes"), input).await {
                    Ok(frame) => Ok(frame),
                    Err(err) => Ok(Frame::new(
                        "recovered",
                        format!("{}:{}", err.code, err.message).into_bytes(),
                    )),
                }
            })
        }
    }

    struct Extension {
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl BusModule for Extension {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("extension")
                .with_phase(ModulePhase::Extension)
                .with_accept("app.*")
        }

        fn call(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let bus = bus.clone();
            let target = target.to_string();
            let calls = self.calls.clone();
            Box::pin(async move {
                calls.lock().unwrap().push(format!(
                    "extension:{target}:{}",
                    ctx.get("intercepted").unwrap_or("")
                ));
                match bus.next(ctx.clone(), input.clone()).await {
                    Ok(frame) => Ok(frame),
                    Err(_) => bus.next(ctx, input).await,
                }
            })
        }
    }

    struct Core {
        calls: Arc<Mutex<Vec<String>>>,
        runs: Arc<Mutex<usize>>,
    }

    impl BusModule for Core {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("core")
                .with_phase(ModulePhase::Core)
                .with_accept("app.*")
        }

        fn call(
            &self,
            _bus: &Bus,
            ctx: CallContext,
            target: &str,
            _input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let target = target.to_string();
            let calls = self.calls.clone();
            let runs = self.runs.clone();
            Box::pin(async move {
                calls
                    .lock()
                    .unwrap()
                    .push(format!("core:{target}:step={}", ctx.chain_step));
                assert_eq!(ctx.get("intercepted"), Some("yes"));
                assert!(!ctx.trace_id.is_empty());
                let n = {
                    let mut runs = runs.lock().unwrap();
                    *runs += 1;
                    *runs
                };
                if target == "app.run" && n == 1 {
                    return Err(BusError::new("core_down", "first attempt").with_status(503));
                }
                if target == "app.fail" {
                    return Err(BusError::new("core_down", "always down").with_status(503));
                }
                Ok(Frame::new("core_ok", b"done".to_vec()))
            })
        }
    }

    #[tokio::test]
    async fn koa_onion_middleware_propagates_context_awaits_next_and_catches_downstream_errors() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let runs = Arc::new(Mutex::new(0));
        let bus = Orchestrator::new()
            .with_module(Intercept {
                calls: calls.clone(),
            })
            .with_module(Extension {
                calls: calls.clone(),
            })
            .with_module(Core {
                calls: calls.clone(),
                runs,
            })
            .bus();

        let ctx = CallContext {
            caller: "tester".into(),
            ..CallContext::default()
        };
        let out = bus
            .call_with(ctx.clone(), "app.run", Frame::empty())
            .await
            .unwrap();
        assert_eq!(out.head, "core_ok");

        let recovered = bus
            .call_with(ctx, "app.fail", Frame::empty())
            .await
            .unwrap();
        assert_eq!(recovered.head, "recovered");
        assert!(
            recovered.decode::<String>().unwrap().contains("core_down"),
            "the intercept caught the downstream error"
        );

        let log = calls.lock().unwrap();
        assert!(log.iter().any(|line| line == "intercept:app.run"));
        assert!(log.iter().any(|line| line == "extension:app.run:yes"));
        assert!(log.iter().any(|line| line == "core:app.run:step=3"));
        assert_eq!(
            log.iter()
                .filter(|line| line.starts_with("core:app.run"))
                .count(),
            2,
            "the extension retried the same context and re-entered the core"
        );
        assert_eq!(
            log.iter()
                .filter(|line| line.starts_with("core:app.fail"))
                .count(),
            2,
            "the failing target was retried once before the intercept recovered"
        );
    }

    // ---- Fallible streams ----

    struct FallibleStream;

    impl BusModule for FallibleStream {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("fallible")
                .with_phase(ModulePhase::Core)
                .with_accept("test.stream")
        }

        fn open(
            &self,
            _bus: &Bus,
            _ctx: CallContext,
            _target: &str,
            _input: Frame,
        ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, BusError>>, BusError>> {
            Box::pin(async move {
                let items = vec![
                    Ok(Frame::new("one", b"1".to_vec())),
                    Ok(Frame::new("two", b"2".to_vec())),
                    Err(BusError::new("mid_stream", "boom").with_status(500)),
                ];
                Ok(stream::iter(items).boxed())
            })
        }
    }

    #[tokio::test]
    async fn fallible_stream_propagates_mid_stream_bus_error_without_trapping_caller() {
        let bus = Orchestrator::new().with_module(FallibleStream).bus();
        let mut stream = bus.open("test.stream", Frame::empty()).await.unwrap();
        assert_eq!(stream.next().await.unwrap().unwrap().head, "one");
        assert_eq!(stream.next().await.unwrap().unwrap().head, "two");
        let err = stream.next().await.unwrap().unwrap_err();
        assert_eq!(err.code, "mid_stream");
        assert_eq!(err.status(), Some(500));
        assert!(stream.next().await.is_none());
    }

    // ---- Onion tool collection ----

    struct ToolPlugin {
        name: &'static str,
        seen: Arc<Mutex<Vec<String>>>,
        collected: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl BusModule for ToolPlugin {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new(self.name)
                .with_phase(ModulePhase::Extension)
                .with_accepts(["tools.collect", "tool.search"])
        }

        fn call(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let name = self.name;
            let target = target.to_string();
            let seen = self.seen.clone();
            let collected = self.collected.clone();
            let bus = bus.clone();
            Box::pin(async move {
                seen.lock().unwrap().push(target.clone());
                match target.as_str() {
                    "tools.collect" => {
                        collected
                            .lock()
                            .unwrap()
                            .push((name.to_string(), "search".to_string()));
                        bus.next(ctx, input).await
                    }
                    "tool.search" => {
                        Ok(Frame::new("tool", format!("{name}:{target}").into_bytes()))
                    }
                    _ => bus.next(ctx, input).await,
                }
            })
        }
    }

    struct ToolCollector {
        collected: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl BusModule for ToolCollector {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("tool-collector")
                .with_phase(ModulePhase::Core)
                .with_accept("tools.collect")
        }

        fn call(
            &self,
            _bus: &Bus,
            _ctx: CallContext,
            _target: &str,
            _input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let entries = std::mem::take(&mut *self.collected.lock().unwrap());
            Box::pin(async move {
                let names = disambiguate_names(&entries);
                let body = serde_json::to_vec(&names)
                    .map_err(|err| BusError::internal(err.to_string()))?;
                Ok(Frame::new("tools", body))
            })
        }
    }

    #[tokio::test]
    async fn onion_collection_discovers_tools_dynamically_and_disambiguates_collisions() {
        let alpha_seen = Arc::new(Mutex::new(Vec::new()));
        let beta_seen = Arc::new(Mutex::new(Vec::new()));
        let collected = Arc::new(Mutex::new(Vec::new()));
        let orchestrator = Orchestrator::new()
            .with_module(ToolPlugin {
                name: "alpha-plugin",
                seen: alpha_seen.clone(),
                collected: collected.clone(),
            })
            .with_module(ToolCollector {
                collected: collected.clone(),
            });
        let bus = orchestrator.bus();

        let solo = bus.call("tools.collect", Frame::empty()).await.unwrap();
        assert_eq!(solo.decode::<Vec<String>>().unwrap(), vec!["search"]);

        let solo_out = bus.call("tool.search", Frame::empty()).await.unwrap();
        assert_eq!(
            solo_out.decode::<String>().unwrap(),
            "alpha-plugin:tool.search"
        );

        orchestrator.mount_module(Arc::new(ToolPlugin {
            name: "beta-plugin",
            seen: beta_seen.clone(),
            collected: collected.clone(),
        }));
        let mut names = bus
            .call("tools.collect", Frame::empty())
            .await
            .unwrap()
            .decode::<Vec<String>>()
            .unwrap();
        names.sort();
        assert_eq!(names, vec!["alpha_plugin__search", "beta_plugin__search"]);

        let alpha = bus
            .call("tool.alpha_plugin__search", Frame::empty())
            .await
            .unwrap();
        assert_eq!(
            alpha.decode::<String>().unwrap(),
            "alpha-plugin:tool.search"
        );
        let beta = bus
            .call("tool.beta_plugin__search", Frame::empty())
            .await
            .unwrap();
        assert_eq!(beta.decode::<String>().unwrap(), "beta-plugin:tool.search");
        let bare = bus.call("tool.search", Frame::empty()).await.unwrap();
        assert_eq!(bare.decode::<String>().unwrap(), "alpha-plugin:tool.search");

        assert_eq!(
            alpha_seen.lock().unwrap().as_slice(),
            &[
                "tools.collect",
                "tool.search",
                "tools.collect",
                "tool.search",
                "tool.search"
            ]
        );
        assert_eq!(
            beta_seen.lock().unwrap().as_slice(),
            &["tools.collect", "tool.search"]
        );
    }

    // ---- Target scoping and the duplex link ----

    #[tokio::test]
    async fn kernel_orchestrator_ignores_client_ratatui_and_flutter_targeted_modules() {
        struct TargetModule(ModuleTarget);

        impl BusModule for TargetModule {
            fn manifest(&self) -> ModuleManifest {
                ModuleManifest::new("scoped")
                    .with_target(self.0)
                    .with_phase(ModulePhase::Core)
                    .with_accept("scoped.op")
            }

            fn call(
                &self,
                _bus: &Bus,
                _ctx: CallContext,
                _target: &str,
                _input: Frame,
            ) -> BoxFuture<'_, Result<Frame, BusError>> {
                Box::pin(async move { Ok(Frame::empty()) })
            }
        }

        let kernel_orch = Orchestrator::new()
            .with_module(TargetModule(ModuleTarget::Client))
            .with_module(TargetModule(ModuleTarget::Ratatui))
            .with_module(TargetModule(ModuleTarget::Flutter));
        assert!(
            kernel_orch
                .bus()
                .call("scoped.op", Frame::empty())
                .await
                .is_ok()
        );
        assert_eq!(
            kernel_orch
                .bus()
                .call_with(CallContext::required(), "scoped.op", Frame::empty())
                .await
                .unwrap_err()
                .status(),
            Some(404)
        );

        let client_orch = Orchestrator::for_client()
            .with_module(TargetModule(ModuleTarget::Kernel))
            .with_module(TargetModule(ModuleTarget::Client))
            .with_module(TargetModule(ModuleTarget::Ratatui));
        assert!(
            client_orch
                .bus()
                .call("scoped.op", Frame::empty())
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn kernel_and_client_modules_sync_over_shared_duplex_link() {
        struct DaemonSyncModule;

        impl BusModule for DaemonSyncModule {
            fn manifest(&self) -> ModuleManifest {
                ModuleManifest::new("daemon-sync")
                    .with_phase(ModulePhase::Core)
                    .with_accept("sync.state")
                    .with_accepts(["link.open", "link.frame:client.delta"])
                    .with_emits(["link.frame:daemon.snapshot", "link.frame:daemon.ack"])
            }

            fn call(
                &self,
                bus: &Bus,
                ctx: CallContext,
                target: &str,
                input: Frame,
            ) -> BoxFuture<'_, Result<Frame, BusError>> {
                let bus = bus.clone();
                let target = target.to_string();
                Box::pin(async move {
                    if target == "link.open" {
                        let _ = bus.link_send(Frame::new("daemon.snapshot", b"v1".to_vec()));
                    } else if target == "link.frame:client.delta" {
                        let mut ack = b"ack:".to_vec();
                        ack.extend_from_slice(&input.body);
                        let _ = bus.link_send(Frame::new("daemon.ack", ack));
                    }
                    bus.next(ctx, input).await
                })
            }
        }

        struct ClientSyncModule {
            log: Arc<Mutex<Vec<String>>>,
        }

        impl BusModule for ClientSyncModule {
            fn manifest(&self) -> ModuleManifest {
                ModuleManifest::client("client-sync")
                    .with_phase(ModulePhase::Core)
                    .with_accept("sync.state")
                    .with_accepts(["link.frame:daemon.snapshot", "link.frame:daemon.ack"])
                    .with_emit("link.frame:client.delta")
            }

            fn call(
                &self,
                bus: &Bus,
                ctx: CallContext,
                target: &str,
                input: Frame,
            ) -> BoxFuture<'_, Result<Frame, BusError>> {
                let bus = bus.clone();
                let target = target.to_string();
                let log = self.log.clone();
                Box::pin(async move {
                    let text = String::from_utf8_lossy(&input.body).into_owned();
                    log.lock().unwrap().push(format!("{target}={text}"));
                    if target == "link.frame:daemon.snapshot" {
                        let _ = bus
                            .call("link.send", Frame::new("client.delta", b"op2".to_vec()))
                            .await;
                    }
                    bus.next(ctx, input).await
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

    // ---- Explicit emits / accepts ACL ----

    struct HookEmitter {
        log: Arc<Mutex<Vec<String>>>,
    }

    impl BusModule for HookEmitter {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("hook-emitter")
                .with_phase(ModulePhase::Core)
                .with_accept("a.emit")
                .with_emits(["ride-std.hook.*", "ride-std.ghost.*"])
        }

        fn call(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let bus = bus.clone();
            let log = self.log.clone();
            let target = target.to_string();
            Box::pin(async move {
                if target != "a.emit" {
                    return bus.next(ctx, input).await;
                }
                let ok = bus
                    .call(
                        "ride-std.hook.turn_end",
                        Frame::new("turn_end", b"x".to_vec()),
                    )
                    .await;
                log.lock().unwrap().push(format!("turn_end={}", ok.is_ok()));
                let nobody = bus
                    .call("ride-std.ghost.nobody", Frame::new("nobody", Vec::new()))
                    .await;
                log.lock()
                    .unwrap()
                    .push(format!("nobody={}", nobody.is_ok()));
                let required = bus
                    .call_with(
                        CallContext::required(),
                        "ride-std.ghost.nobody",
                        Frame::new("nobody", Vec::new()),
                    )
                    .await;
                log.lock().unwrap().push(format!(
                    "required={}",
                    required
                        .as_ref()
                        .err()
                        .map(|err| err.code.as_str())
                        .unwrap_or("ok")
                ));
                let denied = bus
                    .call("other.topic", Frame::new("other", Vec::new()))
                    .await;
                log.lock().unwrap().push(format!(
                    "denied={}",
                    denied
                        .as_ref()
                        .err()
                        .map(|err| err.code.as_str())
                        .unwrap_or("ok")
                ));
                let denied_open = bus.open("other.topic", Frame::empty()).await;
                log.lock().unwrap().push(format!(
                    "denied_open={}",
                    denied_open
                        .as_ref()
                        .err()
                        .map(|err| err.code.as_str())
                        .unwrap_or("ok")
                ));
                Ok(Frame::empty())
            })
        }
    }

    struct HookObserver {
        name: &'static str,
        pattern: &'static str,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl BusModule for HookObserver {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new(self.name)
                .with_phase(ModulePhase::Extension)
                .with_accept(self.pattern)
        }

        fn call(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let bus = bus.clone();
            let name = self.name;
            let log = self.log.clone();
            let target = target.to_string();
            Box::pin(async move {
                log.lock().unwrap().push(format!("{name}:{target}"));
                bus.next(ctx, input).await
            })
        }
    }

    struct Bystander {
        log: Arc<Mutex<Vec<String>>>,
    }

    impl BusModule for Bystander {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("bystander")
                .with_phase(ModulePhase::Extension)
                .with_accept("other.topic")
        }

        fn call(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let bus = bus.clone();
            let log = self.log.clone();
            let target = target.to_string();
            Box::pin(async move {
                log.lock().unwrap().push(format!("bystander:{target}"));
                bus.next(ctx, input).await
            })
        }
    }

    #[tokio::test]
    async fn undeclared_emits_are_rejected_and_only_matching_accepts_receive_frames() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(HookEmitter { log: log.clone() })
            .with_module(HookObserver {
                name: "b1",
                pattern: "ride-std.hook.*",
                log: log.clone(),
            })
            .with_module(HookObserver {
                name: "b2",
                pattern: "ride-std.hook.turn_end",
                log: log.clone(),
            })
            .with_module(Bystander { log: log.clone() })
            .bus();

        bus.call("a.emit", Frame::empty()).await.unwrap();
        let held = log.lock().unwrap().clone();
        assert_eq!(
            held,
            vec![
                "b1:ride-std.hook.turn_end".to_string(),
                "b2:ride-std.hook.turn_end".to_string(),
                "turn_end=true".to_string(),
                "nobody=true".to_string(),
                "required=not_found".to_string(),
                "denied=undeclared_emit".to_string(),
                "denied_open=undeclared_emit".to_string(),
            ]
        );
        assert!(!held.iter().any(|line| line.starts_with("bystander:")));
    }

    #[test]
    fn bare_wildcard_in_emits_is_rejected_at_manifest_parse() {
        let bundle = |emits: &str| {
            format!(
                r#"{{"name":"acl","version":"0.1.0","protocol":"0.1.0","modules":[{{"name":"m","emits":[{emits}],"accepts":["*"]}}]}}"#
            )
        };
        assert!(BundleManifest::parse(&bundle(r#""*""#)).is_err());
        assert!(BundleManifest::parse(&bundle(r#""""#)).is_err());
        assert!(BundleManifest::parse(&bundle(r#"".*""#)).is_err());
        assert!(BundleManifest::parse(&bundle(r#"":*""#)).is_err());
        assert!(BundleManifest::parse(&bundle(r#""ride-std.*""#)).is_ok());
    }

    // ---- WIT-typed binary context DI ----

    mod bundle_a_sdk {
        wasmtime::component::bindgen!({
            path: "wit",
            world: "ui-contract",
            additional_derives: [
                PartialEq,
                serde::Serialize,
                serde::Deserialize,
            ],
        });
    }

    mod patch_b_sdk {
        wasmtime::component::bindgen!({
            path: "wit",
            world: "ui-contract",
            additional_derives: [
                PartialEq,
                serde::Serialize,
                serde::Deserialize,
            ],
        });
    }

    struct DiProducer;

    impl BusModule for DiProducer {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("di-producer")
                .with_phase(ModulePhase::Core)
                .with_accept("di.start")
                .with_emit("di.patch")
        }

        fn call(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let bus = bus.clone();
            let target = target.to_string();
            Box::pin(async move {
                if target != "di.start" {
                    return bus.next(ctx, input).await;
                }
                let view = bundle_a_sdk::ride::kernel::ui::ModelView {
                    name: "m".into(),
                    provider: "original".into(),
                    default_model: true,
                    context_length: Some(4096),
                };
                let ctx = ctx.provide(&view)?;
                bus.call_with(ctx, "di.patch", Frame::empty()).await
            })
        }
    }

    struct DiPatch {
        seen: Arc<Mutex<Option<String>>>,
    }

    impl BusModule for DiPatch {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("di-patch")
                .with_phase(ModulePhase::Extension)
                .with_accept("di.patch")
        }

        fn call(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let bus = bus.clone();
            let seen = self.seen.clone();
            let target = target.to_string();
            Box::pin(async move {
                if target != "di.patch" {
                    return bus.next(ctx, input).await;
                }
                let mut view = ctx.require::<patch_b_sdk::ride::kernel::ui::ModelView>()?;
                *seen.lock().unwrap() = Some(view.provider.clone());
                view.provider = "patched".into();
                let ctx = ctx.provide(&view)?;
                bus.next(ctx, input).await
            })
        }
    }

    struct DiConsumer {
        seen: Arc<Mutex<Option<String>>>,
    }

    impl BusModule for DiConsumer {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("di-consumer")
                .with_phase(ModulePhase::Core)
                .with_accept("di.patch")
        }

        fn call(
            &self,
            _bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, BusError>> {
            let seen = self.seen.clone();
            let target = target.to_string();
            Box::pin(async move {
                if target != "di.patch" {
                    return Ok(input);
                }
                let view = ctx.require::<bundle_a_sdk::ride::kernel::ui::ModelView>()?;
                *seen.lock().unwrap() = Some(view.provider);
                Ok(Frame::new("done", Vec::new()))
            })
        }
    }

    #[tokio::test]
    async fn wit_typed_context_di_injects_and_patches_across_separate_wit_bindings() {
        let patched = Arc::new(Mutex::new(None));
        let consumed = Arc::new(Mutex::new(None));
        let bus = Orchestrator::new()
            .with_module(DiProducer)
            .with_module(DiPatch {
                seen: patched.clone(),
            })
            .with_module(DiConsumer {
                seen: consumed.clone(),
            })
            .bus();

        let out = bus.call("di.start", Frame::empty()).await.unwrap();
        assert_eq!(out.head, "done");
        assert_eq!(*patched.lock().unwrap(), Some("original".to_string()));
        assert_eq!(*consumed.lock().unwrap(), Some("patched".to_string()));

        let err = CallContext::default()
            .require::<bundle_a_sdk::ride::kernel::ui::ModelView>()
            .unwrap_err();
        assert_eq!(err.code, "missing_context");
        assert_eq!(err.status(), Some(400));

        let view = bundle_a_sdk::ride::kernel::ui::ModelView {
            name: "m".into(),
            provider: "patched".into(),
            default_model: true,
            context_length: Some(4096),
        };
        let frame = Frame::from_wit(&view).unwrap();
        assert_eq!(
            frame.head,
            wit_type_key::<bundle_a_sdk::ride::kernel::ui::ModelView>()
        );
        let decoded: patch_b_sdk::ride::kernel::ui::ModelView = frame.to_wit().unwrap();
        assert_eq!(decoded.provider, "patched");
        assert!(
            Frame::new("other", Vec::new())
                .to_wit::<patch_b_sdk::ride::kernel::ui::ModelView>()
                .is_err()
        );
    }

    #[test]
    fn json_menu_kind_round_trips() {
        let item = MenuItem {
            name: "help".into(),
            usage: "/help".into(),
            description: "Help".into(),
            kind: MenuKind::Help,
        };
        let value = serde_json::to_value(&item).unwrap();
        let decoded: MenuItem = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.kind, MenuKind::Help);
    }
}
