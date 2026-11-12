//! Declarative WASIp3 protocol `ride:kernel@0.1.0`: WIT-generated typed
//! records, together with the host-side `bundle.json` model ([`BundleManifest`], [`ModuleManifest`],
//! [`ModuleTarget`], [`ModulePhase`], [`DangerousPermission`]), [`Bus`],
//! [`BusModule`], [`Bundle`], [`Orchestrator`], and the Wasmtime 50 Component
//! Model runtime ([`WasmRuntime`]). UI view records live in `ui.wit` and are
//! re-exported from [`ui_bindings`].

use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock, Weak};
use tokio::sync::mpsc::{self, UnboundedSender};
pub use wasmtime::component::Val;
use wasmtime::component::types::{ComponentFunc, ComponentInstance, ComponentItem};
use wasmtime::component::{Component, ComponentExportIndex, Type};

pub use bindings::exports::ride::kernel::{client, http_gateway, task, workspace, ws_gateway};
pub use bindings::ride::kernel::{process, ws};
pub use host::bindings::ride::kernel::types::BusError;
pub use host::bindings::ride::kernel::ui::{
    AgentView, AskAnswerView, AskOptionView, AskQuestionView, AttachmentInput, ChatImage, ChatPart,
    ChatRow, InboxLine, MenuAnswer, MenuItem, MenuKind, ModelView, ResourceSnapshot, RowSlot,
    SenderView, WithdrawnView,
};
pub(crate) use host::wasm_executor;
pub use host::{WasmModule, WasmRuntime, bindings};

/// The WIT protocol version of `ride:kernel`.
pub const PROTOCOL_VERSION: &str = "0.1.0";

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

fn classify_event_shape(func: &ComponentFunc) -> Result<EventShape, String> {
    let params: Vec<Type> = func.params().map(|(_, ty)| ty).collect();
    let results: Vec<Type> = func.results().collect();
    if params.iter().any(contains_handle_type) || results.iter().any(contains_handle_type) {
        return Err("event functions cannot pass resources, futures, or streams".into());
    }
    if results.is_empty() {
        return Ok(EventShape::Unit);
    }
    if results.len() == 1 {
        match &results[0] {
            Type::Result(result) => {
                return match result.ok() {
                    Some(ok) if !params.is_empty() && ok == params[0] => {
                        Ok(EventShape::PatchResult)
                    }
                    Some(_) => Err(
                        "a result event must return `result<context, error>` with the first parameter as its ok type"
                            .into(),
                    ),
                    None => Ok(EventShape::GateResult),
                };
            }
            Type::Option(_) => return Ok(EventShape::ResolveOption),
            result if !params.is_empty() && result == &params[0] => {
                return Ok(EventShape::PatchInfallible);
            }
            _ => {}
        }
    }
    Err("event functions must be unit, context-patch, result-patch, gate, or option-shaped".into())
}

fn event_interface(
    component: &Component,
    engine: &wasmtime::Engine,
    name: &str,
    instance: &ComponentInstance,
    imports_same_iface: bool,
    with_export_indices: bool,
) -> Result<EventInterface, String> {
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
        let shape = classify_event_shape(&func)
            .map_err(|err| format!("event `{name}/{func_name}`: {err}"))?;
        let export_index = if with_export_indices {
            component
                .get_export_index(interface_index.as_ref(), func_name)
                .ok_or_else(|| format!("event `{name}/{func_name}` is not a component export"))?
                .into()
        } else {
            None
        };
        functions.push(EventFunction {
            name: func_name.to_string(),
            shape,
            params: func.params().map(|(_, ty)| ty).collect(),
            results: func.results().collect(),
            is_async: func.async_(),
            imports_same_iface,
            export_index,
        });
    }
    Ok(EventInterface {
        name: name.to_string(),
        functions,
    })
}

const HOST_EXPORTS: &[&str] = &[
    "ride:kernel/task@0.1.0",
    "ride:kernel/workspace@0.1.0",
    "ride:kernel/http-gateway@0.1.0",
    "ride:kernel/ws-gateway@0.1.0",
    "ride:kernel/client@0.1.0",
];

fn host_export(iface: &str) -> bool {
    HOST_EXPORTS
        .iter()
        .any(|export| wit_interface_matches(export, iface))
}

fn host_import(iface: &str) -> bool {
    iface.starts_with("ride:kernel/") && !host_export(iface)
}

fn event_schema(
    component: &Component,
    engine: &wasmtime::Engine,
    manifest: &ModuleManifest,
) -> Result<EventSchema, String> {
    let comp_ty = component.component_type();
    let mut schema = EventSchema::default();
    for (name, item) in comp_ty.imports(engine) {
        if name.starts_with("wasi:") || name.starts_with("ride:kernel/") {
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
        let also_exported = comp_ty.exports(engine).any(|(export_name, export)| {
            wit_interface_matches(export_name, name)
                && matches!(export.ty, ComponentItem::ComponentInstance(_))
        });
        let declared = manifest
            .emits
            .iter()
            .any(|event| wit_interface_matches(event, name))
            || (also_exported
                && manifest
                    .accepts
                    .iter()
                    .any(|accept| wit_interface_matches(accept, name)));
        if !declared {
            return Err(format!(
                "module `{}` imports WIT interface `{name}` without declaring it in `emits`",
                manifest.name
            ));
        }
        schema.imports.push(event_interface(
            component,
            engine,
            name,
            &instance,
            also_exported,
            false,
        )?);
    }
    for declared in &manifest.accepts {
        if host_export(declared) {
            continue;
        }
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
        let imports_same_iface = schema
            .imports
            .iter()
            .any(|import| wit_interface_matches(&import.name, &export_name));
        schema.exports.push(event_interface(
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

/// The five supported strongly-typed WIT event function shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventShape {
    /// `(..) -> ()`
    Unit,
    /// `(ctx: T, ..) -> T`
    PatchInfallible,
    /// `(ctx: T, ..) -> result<T, E>`
    PatchResult,
    /// `(..) -> result<_, E>`
    GateResult,
    /// `(..) -> option<T>`
    ResolveOption,
}

impl EventShape {
    /// The value returned when no listener is mounted or the chain falls through.
    pub fn default_output(&self, params: &[Val]) -> Vec<Val> {
        match self {
            Self::Unit => Vec::new(),
            Self::PatchInfallible => params.first().cloned().into_iter().collect(),
            Self::PatchResult => params
                .first()
                .cloned()
                .map(|value| vec![Val::Result(Ok(Some(Box::new(value))))])
                .unwrap_or_default(),
            Self::GateResult => vec![Val::Result(Ok(None))],
            Self::ResolveOption => vec![Val::Option(None)],
        }
    }
}

/// One function in a strongly-typed WIT event interface.
#[derive(Debug, Clone)]
pub struct EventFunction {
    pub name: String,
    pub shape: EventShape,
    pub params: Vec<Type>,
    pub results: Vec<Type>,
    pub is_async: bool,
    pub imports_same_iface: bool,
    pub export_index: Option<ComponentExportIndex>,
}

/// One strongly-typed WIT event interface imported or exported by a module.
#[derive(Debug, Clone)]
pub struct EventInterface {
    pub name: String,
    pub functions: Vec<EventFunction>,
}

/// The strongly-typed event surface of one module.
#[derive(Debug, Clone, Default)]
pub struct EventSchema {
    pub imports: Vec<EventInterface>,
    pub exports: Vec<EventInterface>,
    /// Pure type-definition WIT interfaces imported for nominal type sharing.
    pub type_imports: Vec<String>,
}

impl EventSchema {
    pub fn import(&self, iface: &str, func: &str) -> Option<&EventFunction> {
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

    pub fn export(&self, iface: &str, func: &str) -> Option<&EventFunction> {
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

/// One strongly-typed client call routed to the `client` export.
#[derive(Clone)]
pub enum ClientCall {
    Meta,
    MenuMatching(String),
    ResolveSlash(String, u64),
    ConfigIssues(String),
    IsSafeRelative(String),
    TokenCount(u64),
    ContentPath(Vec<u8>),
    FixtureCreate(String),
    FixtureSetState(u64, String),
    FixtureSlotAt(u64, u64),
    Init(bindings::exports::ride::kernel::client::ClientInit),
    Select(String),
    Unselect,
    Rescreen(String),
    RefreshPending(String),
    SlotAt(String, u64),
    MediaSize(String, String),
    MediaPath(String, String),
    MediaRead(String, String),
    ExportAgent(String),
    ImportBundle(Vec<u8>),
    PromptsApply(String, String),
    Command(String),
}

/// The typed result of a [`ClientCall`].
#[derive(Clone)]
pub enum ClientReply {
    Meta(bindings::exports::ride::kernel::client::ClientMeta),
    MenuMatching(bindings::exports::ride::kernel::client::MenuMatches),
    ResolveSlash(Option<bindings::exports::ride::kernel::client::SlashResolution>),
    ConfigIssues(String),
    IsSafeRelative(bool),
    TokenCount(String),
    ContentPath(String),
    FixtureCreate(bindings::exports::ride::kernel::client::HistorySummary),
    FixtureSetState(bindings::exports::ride::kernel::client::FixtureState),
    FixtureSlotAt(Option<bindings::ride::kernel::ui::RowSlot>),
    Init(String),
    Unit,
    SlotAt(Option<bindings::ride::kernel::ui::RowSlot>),
    MediaSize(Option<(u32, u32)>),
    MediaPath(String),
    MediaRead(Vec<u8>),
    ExportAgent(Vec<u8>),
    ImportBundle(String),
    Command(String),
}

/// One dynamic event call handed to a listener module.
#[derive(Clone)]
pub struct EventInvocation {
    pub iface: String,
    pub func: String,
    pub shape: EventShape,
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

    fn event_schema(&self) -> EventSchema {
        EventSchema::default()
    }

    fn invoke_event(
        &self,
        bus: &Bus,
        invocation: EventInvocation,
    ) -> BoxFuture<'_, Result<Vec<Val>, BusError>> {
        let _ = (bus, invocation);
        Box::pin(async { Err(BusError::internal("module does not export WIT events")) })
    }

    fn client_call(
        &self,
        bus: &Bus,
        call: ClientCall,
    ) -> BoxFuture<'_, Result<ClientReply, BusError>> {
        let _ = (bus, call);
        Box::pin(async { Err(BusError::not_found("client")) })
    }

    fn client_watch(
        &self,
        bus: &Bus,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<client::WatchEvent, BusError>>, BusError>>
    {
        let _ = bus;
        Box::pin(async { Err(BusError::not_found("client")) })
    }

    fn client_watch_row(
        &self,
        bus: &Bus,
        agent_id: String,
        index: u64,
    ) -> BoxFuture<'_, Result<BoxStream<'static, ()>, BusError>> {
        let _ = (bus, agent_id, index);
        Box::pin(async { Err(BusError::not_found("client")) })
    }

    fn client_agents(
        &self,
        bus: &Bus,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<String, BusError>>, BusError>> {
        let _ = bus;
        Box::pin(async { Err(BusError::not_found("client")) })
    }

    fn client_prompts(
        &self,
        bus: &Bus,
        agent_id: String,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<String, BusError>>, BusError>> {
        let _ = (bus, agent_id);
        Box::pin(async { Err(BusError::not_found("client")) })
    }

    fn workspace_open(
        &self,
        bus: &Bus,
        init: workspace::WorkspaceInit,
    ) -> BoxFuture<'_, Result<(), BusError>> {
        let _ = (bus, init);
        Box::pin(async { Err(BusError::not_found("workspace")) })
    }

    fn http_handle(
        &self,
        bus: &Bus,
        req: http_gateway::HttpRequest,
    ) -> BoxFuture<'_, Result<http_gateway::HttpResponse, BusError>> {
        let _ = (bus, req);
        Box::pin(async { Err(BusError::not_found("http-gateway")) })
    }

    fn http_exec_line(
        &self,
        bus: &Bus,
        task_id: String,
        line: Vec<u8>,
    ) -> BoxFuture<'_, Result<http_gateway::ExecStep, BusError>> {
        let _ = (bus, task_id, line);
        Box::pin(async { Err(BusError::not_found("http-gateway")) })
    }

    fn http_exec_eof(
        &self,
        bus: &Bus,
        task_id: String,
        rest: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, BusError>> {
        let _ = (bus, task_id, rest);
        Box::pin(async { Err(BusError::not_found("http-gateway")) })
    }

    fn ws_gateway_open(
        &self,
        bus: &Bus,
        req: ws_gateway::WsOpen,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<String, BusError>>, BusError>> {
        let _ = (bus, req);
        Box::pin(async { Err(BusError::not_found("ws-gateway")) })
    }

    fn ws_gateway_inbound(
        &self,
        bus: &Bus,
        conn_id: String,
        text: String,
    ) -> BoxFuture<'_, Result<(), BusError>> {
        let _ = (bus, conn_id, text);
        Box::pin(async { Err(BusError::not_found("ws-gateway")) })
    }

    fn ws_gateway_close(&self, bus: &Bus, conn_id: String) -> BoxFuture<'_, Result<(), BusError>> {
        let _ = (bus, conn_id);
        Box::pin(async { Err(BusError::not_found("ws-gateway")) })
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
    prefix: String,
    order: usize,
    events: EventSchema,
}

#[derive(Clone)]
struct EventStep {
    module: Arc<dyn BusModule>,
    iface: String,
    func: String,
    shape: EventShape,
    imports_same_iface: bool,
    phase: ModulePhase,
    order: usize,
}

#[derive(Clone)]
struct ActiveEventChain {
    iface: String,
    func: String,
    shape: EventShape,
    steps: Arc<[EventStep]>,
}

#[derive(Default)]
struct RoutingTable {
    target: ModuleTarget,
    modules: Vec<ModuleEntry>,
    active_events: HashMap<u64, ActiveEventChain>,
    next_event_id: u64,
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
        let schema = module.event_schema();
        validate_event_declarations(&manifest, &schema)?;
        let mut table = self.table.write().expect("orchestrator lock");
        if manifest.target != table.target {
            return Ok(());
        }
        for existing in &table.modules {
            check_event_compatibility(&manifest.name, &schema, existing)?;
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
            events: schema,
        });
        Ok(())
    }

    pub fn bus(&self) -> Bus {
        Bus {
            table: Arc::downgrade(&self.table),
        }
    }
}

fn validate_event_declarations(
    manifest: &ModuleManifest,
    schema: &EventSchema,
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
        if host_export(declared) {
            continue;
        }
        if !schema
            .exports
            .iter()
            .any(|interface| wit_interface_matches(declared, &interface.name))
        {
            return Err(format!(
                "module `{}` declares `{declared}` in `accepts` but does not export it",
                manifest.name
            ));
        }
    }
    Ok(())
}

fn check_event_compatibility(
    module_name: &str,
    schema: &EventSchema,
    existing: &ModuleEntry,
) -> Result<(), String> {
    for left in schema.imports.iter().chain(&schema.exports) {
        for right in existing
            .events
            .imports
            .iter()
            .chain(&existing.events.exports)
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
                if left_func.params != right_func.params || left_func.results != right_func.results
                {
                    return Err(format!(
                        "module `{module_name}` event `{}`/`{}` does not match module `{}`",
                        left.name, left_func.name, existing.manifest.name
                    ));
                }
            }
        }
    }
    Ok(())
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

    fn event_steps(&self, iface: &str, func: &str) -> Result<Vec<EventStep>, BusError> {
        let table = self.upgrade()?;
        let table = table.read().expect("orchestrator lock");
        let mut steps = Vec::new();
        for entry in &table.modules {
            for interface in &entry.events.exports {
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
                steps.push(EventStep {
                    module: entry.module.clone(),
                    iface: interface.name.clone(),
                    func: function.name.clone(),
                    shape: function.shape,
                    imports_same_iface: function.imports_same_iface,
                    phase: entry.manifest.phase,
                    order: entry.order,
                });
            }
        }
        steps.sort_by_key(|step| (phase_rank(step.phase), step.order));
        Ok(steps)
    }

    pub fn has_event_listeners(&self, iface: &str, func: &str) -> bool {
        self.event_steps(iface, func)
            .map(|steps| !steps.is_empty())
            .unwrap_or(false)
    }

    pub async fn invoke_event(
        &self,
        iface: &str,
        func: &str,
        shape: EventShape,
        params: Vec<Val>,
    ) -> Result<Vec<Val>, BusError> {
        let steps = self.event_steps(iface, func)?;
        if steps.is_empty() {
            return Ok(shape.default_output(&params));
        }
        let chain_id = {
            let table = self.upgrade()?;
            let mut table = table.write().expect("orchestrator lock");
            table.next_event_id += 1;
            let chain_id = table.next_event_id;
            table.active_events.insert(
                chain_id,
                ActiveEventChain {
                    iface: iface.to_string(),
                    func: func.to_string(),
                    shape,
                    steps: steps.into(),
                },
            );
            chain_id
        };
        let out = self.continue_event(chain_id, 0, params).await;
        if let Ok(table) = self.upgrade() {
            table
                .write()
                .expect("orchestrator lock")
                .active_events
                .remove(&chain_id);
        }
        out
    }

    pub async fn continue_event(
        &self,
        chain_id: u64,
        start_step: usize,
        mut params: Vec<Val>,
    ) -> Result<Vec<Val>, BusError> {
        let chain = {
            let table = self.upgrade()?;
            let table = table.read().expect("orchestrator lock");
            table.active_events.get(&chain_id).cloned()
        };
        let Some(chain) = chain else {
            return Err(BusError::internal("no active event chain"));
        };
        let mut index = start_step;
        loop {
            if index >= chain.steps.len() {
                return Ok(chain.shape.default_output(&params));
            }
            let step = chain.steps[index].clone();
            let out = step
                .module
                .invoke_event(
                    self,
                    EventInvocation {
                        iface: step.iface.clone(),
                        func: step.func.clone(),
                        shape: step.shape,
                        params: params.clone(),
                        chain_id,
                        next_step: index + 1,
                    },
                )
                .await?;
            if step.imports_same_iface {
                return Ok(out);
            }
            match step.shape {
                EventShape::Unit => {}
                EventShape::PatchInfallible => {
                    if let Some(value) = out.first().cloned() {
                        if let Some(slot) = params.first_mut() {
                            *slot = value;
                        }
                    }
                }
                EventShape::PatchResult => match out.first().cloned() {
                    Some(Val::Result(Ok(Some(value)))) => {
                        if let Some(slot) = params.first_mut() {
                            *slot = *value;
                        }
                    }
                    Some(Val::Result(Err(_))) => return Ok(out),
                    _ => {
                        return Err(BusError::internal(format!(
                            "event `{}`/`{}` returned an invalid result",
                            chain.iface, chain.func
                        )));
                    }
                },
                EventShape::GateResult => match out.first() {
                    Some(Val::Result(Ok(None))) => {}
                    Some(Val::Result(Err(_))) => return Ok(out),
                    _ => {
                        return Err(BusError::internal(format!(
                            "event `{}`/`{}` returned an invalid result",
                            chain.iface, chain.func
                        )));
                    }
                },
                EventShape::ResolveOption => match out.first() {
                    Some(Val::Option(Some(_))) => return Ok(out),
                    Some(Val::Option(None)) => {}
                    _ => {
                        return Err(BusError::internal(format!(
                            "event `{}`/`{}` returned an invalid result",
                            chain.iface, chain.func
                        )));
                    }
                },
            }
            index += 1;
        }
    }

    pub async fn client_call(&self, call: ClientCall) -> Result<ClientReply, BusError> {
        let modules: Vec<Arc<dyn BusModule>> = {
            let table = self.upgrade()?;
            let table = table.read().expect("orchestrator lock");
            table
                .modules
                .iter()
                .map(|entry| entry.module.clone())
                .collect()
        };
        for module in modules {
            match module.client_call(self, call.clone()).await {
                Ok(reply) => return Ok(reply),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("client"))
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

    pub async fn client_watch(
        &self,
    ) -> Result<BoxStream<'static, Result<client::WatchEvent, BusError>>, BusError> {
        for module in self.modules()? {
            match module.client_watch(self).await {
                Ok(stream) => return Ok(stream),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("client"))
    }

    pub async fn client_watch_row(
        &self,
        agent_id: impl Into<String>,
        index: u64,
    ) -> Result<BoxStream<'static, ()>, BusError> {
        let agent_id = agent_id.into();
        for module in self.modules()? {
            match module.client_watch_row(self, agent_id.clone(), index).await {
                Ok(stream) => return Ok(stream),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("client"))
    }

    pub async fn client_agents(
        &self,
    ) -> Result<BoxStream<'static, Result<String, BusError>>, BusError> {
        for module in self.modules()? {
            match module.client_agents(self).await {
                Ok(stream) => return Ok(stream),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("client"))
    }

    pub async fn client_prompts(
        &self,
        agent_id: impl Into<String>,
    ) -> Result<BoxStream<'static, Result<String, BusError>>, BusError> {
        let agent_id = agent_id.into();
        for module in self.modules()? {
            match module.client_prompts(self, agent_id.clone()).await {
                Ok(stream) => return Ok(stream),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("client"))
    }

    pub async fn workspace_open(&self, init: workspace::WorkspaceInit) -> Result<(), BusError> {
        for module in self.modules()? {
            match module.workspace_open(self, init.clone()).await {
                Ok(()) => return Ok(()),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("workspace"))
    }

    pub async fn http_handle(
        &self,
        req: http_gateway::HttpRequest,
    ) -> Result<http_gateway::HttpResponse, BusError> {
        for module in self.modules()? {
            match module.http_handle(self, req.clone()).await {
                Ok(resp) => return Ok(resp),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("http-gateway"))
    }

    pub async fn http_exec_line(
        &self,
        task_id: impl Into<String>,
        line: Vec<u8>,
    ) -> Result<http_gateway::ExecStep, BusError> {
        let task_id = task_id.into();
        for module in self.modules()? {
            match module
                .http_exec_line(self, task_id.clone(), line.clone())
                .await
            {
                Ok(step) => return Ok(step),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("http-gateway"))
    }

    pub async fn http_exec_eof(
        &self,
        task_id: impl Into<String>,
        rest: Vec<u8>,
    ) -> Result<Vec<u8>, BusError> {
        let task_id = task_id.into();
        for module in self.modules()? {
            match module
                .http_exec_eof(self, task_id.clone(), rest.clone())
                .await
            {
                Ok(body) => return Ok(body),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("http-gateway"))
    }

    pub async fn ws_gateway_open(
        &self,
        req: ws_gateway::WsOpen,
    ) -> Result<BoxStream<'static, Result<String, BusError>>, BusError> {
        for module in self.modules()? {
            match module.ws_gateway_open(self, req.clone()).await {
                Ok(stream) => return Ok(stream),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("ws-gateway"))
    }

    pub async fn ws_gateway_inbound(
        &self,
        conn_id: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<(), BusError> {
        let conn_id = conn_id.into();
        let text = text.into();
        for module in self.modules()? {
            match module
                .ws_gateway_inbound(self, conn_id.clone(), text.clone())
                .await
            {
                Ok(()) => return Ok(()),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("ws-gateway"))
    }

    pub async fn ws_gateway_close(&self, conn_id: impl Into<String>) -> Result<(), BusError> {
        let conn_id = conn_id.into();
        for module in self.modules()? {
            match module.ws_gateway_close(self, conn_id.clone()).await {
                Ok(()) => return Ok(()),
                Err(err) if err.code == "not_found" => continue,
                Err(err) => return Err(err),
            }
        }
        Err(BusError::not_found("ws-gateway"))
    }
}

mod host {
    use super::*;
    use bindings::ride::kernel::types::BusError as TypedBusError;
    use bindings::ride::kernel::ui::ResourceSnapshot as TypedResourceSnapshot;
    use bindings::ride::kernel::{process, sys, ws};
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
            world: "kernel-host-all",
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
        http_ctx: wasmtime_wasi_http::WasiHttpCtx,
        http_hooks: RideHttpHooks,
        group_tracker: Arc<std::sync::Mutex<Option<TaskGroupId>>>,
        event_hops: Arc<std::sync::Mutex<HashMap<TaskGroupId, ActiveEventHop>>>,
        bundle_ctx: BundleContext,
        sampler: Arc<std::sync::Mutex<crate::host::ResourceSampler>>,
        ws: crate::host::WsHost,
        table: ResourceTable,
    }

    #[derive(Clone)]
    struct ActiveEventHop {
        chain_id: u64,
        next_step: usize,
        iface: String,
        func: String,
        bus: Bus,
    }

    struct TaskGroupTracker {
        current: Arc<std::sync::Mutex<Option<TaskGroupId>>>,
        event_hops: Arc<std::sync::Mutex<HashMap<TaskGroupId, ActiveEventHop>>>,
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
            self.event_hops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            Ok(())
        }
    }

    fn write_event_results(slots: &mut [Val], values: Vec<Val>) -> wasmtime::Result<()> {
        if slots.len() != values.len() {
            return Err(wasmtime::Error::msg("event result arity mismatch"));
        }
        for (slot, value) in slots.iter_mut().zip(values) {
            *slot = value;
        }
        Ok(())
    }

    async fn dispatch_event(
        bus: Bus,
        iface: String,
        func: String,
        shape: EventShape,
        params: Vec<Val>,
        hop: Option<ActiveEventHop>,
    ) -> Result<Vec<Val>, BusError> {
        if let Some(hop) =
            hop.filter(|hop| wit_interface_matches(&hop.iface, &iface) && hop.func == func)
        {
            bus.continue_event(hop.chain_id, hop.next_step, params)
                .await
        } else if bus.has_event_listeners(&iface, &func) {
            bus.invoke_event(&iface, &func, shape, params).await
        } else {
            Ok(shape.default_output(&params))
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
            group_tracker: Arc<std::sync::Mutex<Option<TaskGroupId>>>,
            event_hops: Arc<std::sync::Mutex<HashMap<TaskGroupId, ActiveEventHop>>>,
        ) -> Self {
            let http_hooks = RideHttpHooks {
                allow_net: bundle_ctx.allows(DangerousPermission::HostNet),
                client_auth: bundle_ctx.client_auth.clone(),
            };
            let ws = crate::host::WsHost::new(bundle_ctx.client_auth.clone());
            let sampler = Arc::new(std::sync::Mutex::new(crate::host::ResourceSampler::new()));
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
                wasi: builder.build(),
                http_ctx: wasmtime_wasi_http::WasiHttpCtx::new(),
                http_hooks,
                group_tracker,
                event_hops,
                bundle_ctx,
                sampler,
                ws,
                table: ResourceTable::new(),
            }
        }
    }

    impl bindings::ride::kernel::types::Host for HostState {}
    impl bindings::ride::kernel::ui::Host for HostState {}
    impl bindings::ride::kernel::sys::Host for HostState {}
    impl bindings::ride::kernel::process::Host for HostState {}
    impl bindings::ride::kernel::config_store::Host for HostState {}
    impl bindings::ride::kernel::daemon_ctl::Host for HostState {}
    impl bindings::ride::kernel::ws::Host for HostState {}

    fn typed_error(err: BusError) -> TypedBusError {
        TypedBusError {
            code: err.code,
            message: err.message,
            status: err.status,
            detail: err.detail,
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

    fn client_ok<T, R>(
        result: wasmtime::Result<T>,
        reply: fn(T) -> R,
        module_name: &str,
    ) -> Result<R, BusError> {
        result
            .map(reply)
            .map_err(|err| BusError::trapped(module_name, err.to_string()))
    }

    fn client_inner<T, R>(
        result: wasmtime::Result<Result<T, BusError>>,
        reply: fn(T) -> R,
        module_name: &str,
    ) -> Result<R, BusError> {
        match result {
            Ok(Ok(value)) => Ok(reply(value)),
            Ok(Err(err)) => Err(err),
            Err(err) => Err(BusError::trapped(module_name, err.to_string())),
        }
    }

    impl<T: 'static> bindings::ride::kernel::sys::HostWithStore<T> for HasSelf<HostState> {
        async fn sleep(_accessor: &Accessor<T, Self>, ms: u64) {
            if ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
        }

        async fn info(accessor: &Accessor<T, Self>) -> TypedResourceSnapshot {
            let snapshot = accessor
                .with(|mut access| access.get().sampler.lock().expect("sampler lock").refresh());
            TypedResourceSnapshot {
                pid: snapshot.pid,
                process_cpu_pct: snapshot.process_cpu_pct,
                process_mem_bytes: snapshot.process_mem_bytes,
                host_cpu_pct: snapshot.host_cpu_pct,
                host_mem_used_bytes: snapshot.host_mem_used_bytes,
            }
        }

        async fn machine_code(_accessor: &Accessor<T, Self>) -> String {
            crate::host::host_machine_code()
        }

        async fn env(accessor: &Accessor<T, Self>) -> sys::SysEnv {
            let host_env = accessor
                .with(|mut access| access.get().bundle_ctx.allows(DangerousPermission::HostEnv));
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
            }
        }
    }

    impl<T: 'static> bindings::ride::kernel::process::HostWithStore<T> for HasSelf<HostState> {
        async fn bash(
            accessor: &Accessor<T, Self>,
            req: process::BashRequest,
        ) -> Result<StreamReader<process::BashEvent>, TypedBusError> {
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
            let stream = crate::host::run_bash_stream(req);
            accessor
                .with(|mut access| {
                    StreamReader::new(
                        &mut access,
                        TypedProducer {
                            stream,
                            on_error: Some(process::BashEvent::Exit(-1)),
                        },
                    )
                })
                .map_err(|err| typed_internal(err.to_string()))
        }

        async fn stdio(
            accessor: &Accessor<T, Self>,
            req: process::StdioRequest,
        ) -> Result<StreamReader<Result<String, TypedBusError>>, TypedBusError> {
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
            let stream = crate::host::run_stdio_stream(req)
                .await
                .map_err(typed_error)?;
            accessor
                .with(|mut access| {
                    StreamReader::new(
                        &mut access,
                        TypedProducer {
                            stream,
                            on_error: None,
                        },
                    )
                })
                .map_err(|err| typed_internal(err.to_string()))
        }
    }

    impl<T: 'static> bindings::ride::kernel::config_store::HostWithStore<T> for HasSelf<HostState> {
        async fn load(accessor: &Accessor<T, Self>) -> Result<String, TypedBusError> {
            let (auth, paths) = accessor.with(|mut access| {
                let ctx = &access.get().bundle_ctx;
                (ctx.auth.clone(), ctx.paths.clone())
            });
            let Some(auth) = auth else {
                return Err(TypedBusError {
                    code: "unavailable".into(),
                    message: "config is served by the kernel host".into(),
                    status: None,
                    detail: None,
                });
            };
            let loaded = crate::host::DaemonConfig::load(paths.root().to_path_buf())
                .map_err(|err| typed_error(err.into()))?;
            auth.admit(loaded.remote_secret.clone())
                .map_err(|err| typed_internal(err.to_string()))?;
            serde_json::to_string(&loaded.config).map_err(|err| typed_internal(err.to_string()))
        }

        async fn save(
            accessor: &Accessor<T, Self>,
            config_json: String,
        ) -> Result<(), TypedBusError> {
            let paths = accessor.with(|mut access| access.get().bundle_ctx.paths.clone());
            let config: serde_json::Value = serde_json::from_str(&config_json)
                .map_err(|err| typed_internal(err.to_string()))?;
            crate::host::DaemonConfig::save_config(paths.root(), &config)
                .map_err(|err| typed_error(err.into()))
        }
    }

    impl<T: 'static> bindings::ride::kernel::daemon_ctl::HostWithStore<T> for HasSelf<HostState> {
        async fn embedded(
            accessor: &Accessor<T, Self>,
            home: Option<String>,
        ) -> Result<String, TypedBusError> {
            let default = accessor.with(|mut access| access.get().bundle_ctx.paths.clone());
            let paths = home.map(crate::host::RidePaths::new).unwrap_or(default);
            crate::host::Daemon::embedded_in(&paths)
                .await
                .map_err(|err| typed_error(err.into()))
        }

        async fn running_url(accessor: &Accessor<T, Self>, home: Option<String>) -> Option<String> {
            let default = accessor.with(|mut access| access.get().bundle_ctx.paths.clone());
            let paths = home.map(crate::host::RidePaths::new).unwrap_or(default);
            crate::host::Daemon::running_url(&paths)
        }
    }

    impl<T: 'static> bindings::ride::kernel::ws::HostWithStore<T> for HasSelf<HostState> {
        async fn open(
            accessor: &Accessor<T, Self>,
            req: ws::WsConnect,
        ) -> Result<StreamReader<ws::WsEvent>, TypedBusError> {
            let ws = accessor.with(|mut access| access.get().ws.clone());
            let stream = ws.open(req).await.map_err(typed_error)?;
            accessor
                .with(|mut access| {
                    StreamReader::new(
                        &mut access,
                        TypedProducer {
                            stream,
                            on_error: Some(ws::WsEvent::Closed("socket closed".into())),
                        },
                    )
                })
                .map_err(|err| typed_internal(err.to_string()))
        }

        async fn send(
            accessor: &Accessor<T, Self>,
            ws_id: String,
            text: String,
        ) -> Result<(), TypedBusError> {
            let ws = accessor.with(|mut access| access.get().ws.clone());
            ws.send(&ws_id, text).map_err(typed_error)
        }

        async fn close(accessor: &Accessor<T, Self>, ws_id: String) -> Result<(), TypedBusError> {
            let ws = accessor.with(|mut access| access.get().ws.clone());
            ws.close(&ws_id).map_err(typed_error)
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

    struct ChannelConsumer<T> {
        tx: UnboundedSender<T>,
    }

    impl<T: wasmtime::component::Lift + Send + Sync + 'static> StreamConsumer<HostState>
        for ChannelConsumer<T>
    {
        type Item = T;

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
            let schema = event_schema(&component, &self.engine, &manifest)?;
            Ok(WasmModule {
                runtime: self.clone(),
                component,
                manifest,
                bundle_ctx,
                event_schema: Arc::new(schema),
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
            schema: &EventSchema,
        ) -> Result<(Store<HostState>, Instance, LoadedExports), String> {
            let mut linker = Linker::new(&self.engine);
            wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(|err| err.to_string())?;
            wasmtime_wasi::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
            wasmtime_wasi_http::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
            bindings::KernelHostAll::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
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
                    let shape = function.shape;
                    if function.is_async {
                        instance
                            .func_new_concurrent(
                                &function.name,
                                move |accessor, func_ty, params, results| {
                                    let _ = func_ty;
                                    let iface = iface.clone();
                                    let func_name = func_name.clone();
                                    let params = params.to_vec();
                                    let current = accessor.with(|mut access| {
                                        *access
                                            .get()
                                            .group_tracker
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                    });
                                    let hop = current.and_then(|group| {
                                        accessor.with(|mut access| {
                                            access
                                                .get()
                                                .event_hops
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .get(&group)
                                                .cloned()
                                        })
                                    });
                                    let bus =
                                        hop.as_ref().map(|hop| hop.bus.clone()).unwrap_or_else(
                                            || accessor.with(|mut access| access.get().bus.clone()),
                                        );
                                    Box::pin(async move {
                                        let out = dispatch_event(
                                            bus, iface, func_name, shape, params, hop,
                                        )
                                        .await
                                        .map_err(|err| wasmtime::Error::msg(err.message))?;
                                        write_event_results(results, out)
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
                                    let current = *store
                                        .data()
                                        .group_tracker
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    let hop = current.and_then(|group| {
                                        store
                                            .data()
                                            .event_hops
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .get(&group)
                                            .cloned()
                                    });
                                    let bus = hop
                                        .as_ref()
                                        .map(|hop| hop.bus.clone())
                                        .unwrap_or_else(|| store.data().bus.clone());
                                    Box::new(async move {
                                        let out = dispatch_event(
                                            bus, iface, func_name, shape, params, hop,
                                        )
                                        .await
                                        .map_err(|err| wasmtime::Error::msg(err.message))?;
                                        write_event_results(results, out)
                                    })
                                },
                            )
                            .map_err(|err| err.to_string())?;
                    }
                }
            }
            let tracker = Arc::new(std::sync::Mutex::new(None));
            let event_hops = Arc::new(std::sync::Mutex::new(HashMap::new()));
            let mut store = Store::new(
                &self.engine,
                HostState::new(bus, bundle_ctx.clone(), tracker.clone(), event_hops.clone()),
            );
            store.task_group_hook(TaskGroupTracker {
                current: tracker,
                event_hops,
            });
            let instance = linker
                .instantiate_async(&mut store, component)
                .await
                .map_err(|err| err.to_string())?;
            let pre = instance.instance_pre(&store);
            let client = bindings::exports::ride::kernel::client::GuestIndices::new(&pre)
                .ok()
                .and_then(|indices| indices.load(&mut store, &instance).ok());
            let workspace = bindings::exports::ride::kernel::workspace::GuestIndices::new(&pre)
                .ok()
                .and_then(|indices| indices.load(&mut store, &instance).ok());
            let http_gateway =
                bindings::exports::ride::kernel::http_gateway::GuestIndices::new(&pre)
                    .ok()
                    .and_then(|indices| indices.load(&mut store, &instance).ok());
            let ws_gateway = bindings::exports::ride::kernel::ws_gateway::GuestIndices::new(&pre)
                .ok()
                .and_then(|indices| indices.load(&mut store, &instance).ok());
            let task = bindings::exports::ride::kernel::task::GuestIndices::new(&pre)
                .ok()
                .and_then(|indices| indices.load(&mut store, &instance).ok());
            Ok((
                store,
                instance,
                LoadedExports {
                    client,
                    workspace,
                    http_gateway,
                    ws_gateway,
                    task,
                },
            ))
        }
    }
    struct LoadedExports {
        client: Option<bindings::exports::ride::kernel::client::Guest>,
        workspace: Option<bindings::exports::ride::kernel::workspace::Guest>,
        http_gateway: Option<bindings::exports::ride::kernel::http_gateway::Guest>,
        ws_gateway: Option<bindings::exports::ride::kernel::ws_gateway::Guest>,
        task: Option<bindings::exports::ride::kernel::task::Guest>,
    }

    enum WasmCommand {
        InvokeEvent {
            bus: Bus,
            invocation: EventInvocation,
            reply: tokio::sync::oneshot::Sender<Result<Vec<Val>, BusError>>,
        },
        Client {
            call: ClientCall,
            reply: tokio::sync::oneshot::Sender<Result<ClientReply, BusError>>,
        },
        ClientWatch {
            reply: tokio::sync::oneshot::Sender<
                Result<BoxStream<'static, Result<client::WatchEvent, BusError>>, BusError>,
            >,
        },
        ClientWatchRow {
            agent_id: String,
            index: u64,
            reply: tokio::sync::oneshot::Sender<Result<BoxStream<'static, ()>, BusError>>,
        },
        ClientAgents {
            reply: tokio::sync::oneshot::Sender<
                Result<BoxStream<'static, Result<String, BusError>>, BusError>,
            >,
        },
        ClientPrompts {
            agent_id: String,
            reply: tokio::sync::oneshot::Sender<
                Result<BoxStream<'static, Result<String, BusError>>, BusError>,
            >,
        },
        WorkspaceOpen {
            init: workspace::WorkspaceInit,
            reply: tokio::sync::oneshot::Sender<Result<(), BusError>>,
        },
        HttpHandle {
            req: http_gateway::HttpRequest,
            reply: tokio::sync::oneshot::Sender<Result<http_gateway::HttpResponse, BusError>>,
        },
        HttpExecLine {
            task_id: String,
            line: Vec<u8>,
            reply: tokio::sync::oneshot::Sender<Result<http_gateway::ExecStep, BusError>>,
        },
        HttpExecEof {
            task_id: String,
            rest: Vec<u8>,
            reply: tokio::sync::oneshot::Sender<Result<Vec<u8>, BusError>>,
        },
        WsGatewayOpen {
            req: ws_gateway::WsOpen,
            reply: tokio::sync::oneshot::Sender<
                Result<BoxStream<'static, Result<String, BusError>>, BusError>,
            >,
        },
        WsGatewayInbound {
            conn_id: String,
            text: String,
            reply: tokio::sync::oneshot::Sender<Result<(), BusError>>,
        },
        WsGatewayClose {
            conn_id: String,
            reply: tokio::sync::oneshot::Sender<Result<(), BusError>>,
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
        event_schema: Arc<EventSchema>,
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
            let schema = self.event_schema.clone();
            let abort = wasm_executor()
                .spawn(async move {
                    let (mut store, instance, exports) = match runtime
                        .instantiate(&component, init_bus, &bundle_ctx, &schema)
                        .await
                    {
                        Ok(value) => value,
                        Err(err) => {
                            while let Some(cmd) = rx.recv().await {
                                match cmd {
                                    WasmCommand::Client { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::ClientWatch { reply } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::ClientWatchRow { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::ClientAgents { reply } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::ClientPrompts { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::WorkspaceOpen { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::HttpHandle { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::HttpExecLine { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::HttpExecEof { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::WsGatewayOpen { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::WsGatewayInbound { reply, .. } => {
                                        let _ = reply.send(Err(BusError::trapped(
                                            &module_name,
                                            err.clone(),
                                        )));
                                    }
                                    WasmCommand::WsGatewayClose { reply, .. } => {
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
                                }
                            }
                            return;
                        }
                    };
                    let instance = Arc::new(instance);
                    let client = exports.client.map(Arc::new);
                    let workspace = exports.workspace.map(Arc::new);
                    let http_gateway = exports.http_gateway.map(Arc::new);
                    let ws_gateway = exports.ws_gateway.map(Arc::new);
                    let task = exports.task.map(Arc::new);
                    let _ = store
                        .run_concurrent(async move |accessor| {
                            if let Some(task) = &task {
                                let task = task.clone();
                                let _ = accessor.spawn(async move |acc| {
                                    let _ = task.call_pump(acc).await;
                                    Ok(())
                                });
                            }
                            while let Some(cmd) = rx.recv().await {
                                match cmd {
                                    WasmCommand::Client { call, reply } => {
                                        let Some(client) = client.clone() else {
                                            let _ = reply.send(Err(BusError::not_found("client")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = match call {
                                                ClientCall::Meta => client_ok(
                                                    client.call_meta(acc).await,
                                                    ClientReply::Meta,
                                                    &module_name,
                                                ),
                                                ClientCall::MenuMatching(input) => client_ok(
                                                    client.call_menu_matching(acc, input).await,
                                                    ClientReply::MenuMatching,
                                                    &module_name,
                                                ),
                                                ClientCall::ResolveSlash(line, selected) => {
                                                    client_ok(
                                                        client
                                                            .call_resolve_slash(acc, line, selected)
                                                            .await,
                                                        ClientReply::ResolveSlash,
                                                        &module_name,
                                                    )
                                                }
                                                ClientCall::ConfigIssues(raw) => client_inner(
                                                    client.call_config_issues(acc, raw).await,
                                                    ClientReply::ConfigIssues,
                                                    &module_name,
                                                ),
                                                ClientCall::IsSafeRelative(path) => client_ok(
                                                    client.call_is_safe_relative(acc, path).await,
                                                    ClientReply::IsSafeRelative,
                                                    &module_name,
                                                ),
                                                ClientCall::TokenCount(n) => client_ok(
                                                    client.call_token_count(acc, n).await,
                                                    ClientReply::TokenCount,
                                                    &module_name,
                                                ),
                                                ClientCall::ContentPath(bytes) => client_ok(
                                                    client.call_content_path(acc, bytes).await,
                                                    ClientReply::ContentPath,
                                                    &module_name,
                                                ),
                                                ClientCall::FixtureCreate(spec) => client_inner(
                                                    client.call_fixture_create(acc, spec).await,
                                                    ClientReply::FixtureCreate,
                                                    &module_name,
                                                ),
                                                ClientCall::FixtureSetState(doc_id, state) => {
                                                    client_inner(
                                                        client
                                                            .call_fixture_set_state(
                                                                acc, doc_id, state,
                                                            )
                                                            .await,
                                                        ClientReply::FixtureSetState,
                                                        &module_name,
                                                    )
                                                }
                                                ClientCall::FixtureSlotAt(doc_id, index) => {
                                                    client_ok(
                                                        client
                                                            .call_fixture_slot_at(
                                                                acc, doc_id, index,
                                                            )
                                                            .await,
                                                        ClientReply::FixtureSlotAt,
                                                        &module_name,
                                                    )
                                                }
                                                ClientCall::Init(init) => client_inner(
                                                    client.call_init(acc, init).await,
                                                    ClientReply::Init,
                                                    &module_name,
                                                ),
                                                ClientCall::Select(agent) => client_inner(
                                                    client.call_select(acc, agent).await,
                                                    |()| ClientReply::Unit,
                                                    &module_name,
                                                ),
                                                ClientCall::Unselect => client_inner(
                                                    client.call_unselect(acc).await,
                                                    |()| ClientReply::Unit,
                                                    &module_name,
                                                ),
                                                ClientCall::Rescreen(agent) => client_inner(
                                                    client.call_rescreen(acc, agent).await,
                                                    |()| ClientReply::Unit,
                                                    &module_name,
                                                ),
                                                ClientCall::RefreshPending(agent) => client_inner(
                                                    client.call_refresh_pending(acc, agent).await,
                                                    |()| ClientReply::Unit,
                                                    &module_name,
                                                ),
                                                ClientCall::SlotAt(agent, index) => client_inner(
                                                    client.call_slot_at(acc, agent, index).await,
                                                    ClientReply::SlotAt,
                                                    &module_name,
                                                ),
                                                ClientCall::MediaSize(context, path) => {
                                                    client_inner(
                                                        client
                                                            .call_media_size(acc, context, path)
                                                            .await,
                                                        ClientReply::MediaSize,
                                                        &module_name,
                                                    )
                                                }
                                                ClientCall::MediaPath(context, path) => {
                                                    client_inner(
                                                        client
                                                            .call_media_path(acc, context, path)
                                                            .await,
                                                        ClientReply::MediaPath,
                                                        &module_name,
                                                    )
                                                }
                                                ClientCall::MediaRead(context, path) => {
                                                    client_inner(
                                                        client
                                                            .call_media_read(acc, context, path)
                                                            .await,
                                                        ClientReply::MediaRead,
                                                        &module_name,
                                                    )
                                                }
                                                ClientCall::ExportAgent(agent) => client_inner(
                                                    client.call_export_agent(acc, agent).await,
                                                    ClientReply::ExportAgent,
                                                    &module_name,
                                                ),
                                                ClientCall::ImportBundle(bytes) => client_inner(
                                                    client.call_import_bundle(acc, bytes).await,
                                                    ClientReply::ImportBundle,
                                                    &module_name,
                                                ),
                                                ClientCall::PromptsApply(agent, update) => {
                                                    client_inner(
                                                        client
                                                            .call_prompts_apply(acc, agent, update)
                                                            .await,
                                                        |()| ClientReply::Unit,
                                                        &module_name,
                                                    )
                                                }
                                                ClientCall::Command(command) => client_inner(
                                                    client.call_command(acc, command).await,
                                                    ClientReply::Command,
                                                    &module_name,
                                                ),
                                            };
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::ClientWatch { reply } => {
                                        let Some(client) = client.clone() else {
                                            let _ = reply.send(Err(BusError::not_found("client")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = match client.call_watch(acc).await {
                                                Ok(Ok(reader)) => {
                                                    let (tx, rx) = mpsc::unbounded_channel();
                                                    match acc.with(|mut access| {
                                                        reader.pipe(
                                                            &mut access,
                                                            ChannelConsumer { tx },
                                                        )
                                                    }) {
                                                        Ok(()) => Ok(stream::unfold(
                                                            rx,
                                                            |mut rx| async move {
                                                                rx.recv()
                                                                    .await
                                                                    .map(|item| (item, rx))
                                                            },
                                                        )
                                                        .boxed()),
                                                        Err(err) => {
                                                            Err(BusError::internal(err.to_string()))
                                                        }
                                                    }
                                                }
                                                Ok(Err(err)) => Err(err),
                                                Err(err) => Err(BusError::trapped(
                                                    &module_name,
                                                    err.to_string(),
                                                )),
                                            };
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::ClientWatchRow {
                                        agent_id,
                                        index,
                                        reply,
                                    } => {
                                        let Some(client) = client.clone() else {
                                            let _ = reply.send(Err(BusError::not_found("client")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = match client
                                                .call_watch_row(acc, agent_id, index)
                                                .await
                                            {
                                                Ok(Ok(reader)) => {
                                                    let (tx, rx) = mpsc::unbounded_channel();
                                                    match acc.with(|mut access| {
                                                        reader.pipe(
                                                            &mut access,
                                                            ChannelConsumer { tx },
                                                        )
                                                    }) {
                                                        Ok(()) => Ok(stream::unfold(
                                                            rx,
                                                            |mut rx| async move {
                                                                rx.recv().await.map(|_| ((), rx))
                                                            },
                                                        )
                                                        .boxed()),
                                                        Err(err) => {
                                                            Err(BusError::internal(err.to_string()))
                                                        }
                                                    }
                                                }
                                                Ok(Err(err)) => Err(err),
                                                Err(err) => Err(BusError::trapped(
                                                    &module_name,
                                                    err.to_string(),
                                                )),
                                            };
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::ClientAgents { reply } => {
                                        let Some(client) = client.clone() else {
                                            let _ = reply.send(Err(BusError::not_found("client")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = match client.call_agents_stream(acc).await {
                                                Ok(Ok(reader)) => {
                                                    let (tx, rx) = mpsc::unbounded_channel();
                                                    match acc.with(|mut access| {
                                                        reader.pipe(
                                                            &mut access,
                                                            ChannelConsumer { tx },
                                                        )
                                                    }) {
                                                        Ok(()) => Ok(stream::unfold(
                                                            rx,
                                                            |mut rx| async move {
                                                                rx.recv()
                                                                    .await
                                                                    .map(|item| (item, rx))
                                                            },
                                                        )
                                                        .boxed()),
                                                        Err(err) => {
                                                            Err(BusError::internal(err.to_string()))
                                                        }
                                                    }
                                                }
                                                Ok(Err(err)) => Err(err),
                                                Err(err) => Err(BusError::trapped(
                                                    &module_name,
                                                    err.to_string(),
                                                )),
                                            };
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::ClientPrompts { agent_id, reply } => {
                                        let Some(client) = client.clone() else {
                                            let _ = reply.send(Err(BusError::not_found("client")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = match client
                                                .call_prompts_stream(acc, agent_id)
                                                .await
                                            {
                                                Ok(Ok(reader)) => {
                                                    let (tx, rx) = mpsc::unbounded_channel();
                                                    match acc.with(|mut access| {
                                                        reader.pipe(
                                                            &mut access,
                                                            ChannelConsumer { tx },
                                                        )
                                                    }) {
                                                        Ok(()) => Ok(stream::unfold(
                                                            rx,
                                                            |mut rx| async move {
                                                                rx.recv()
                                                                    .await
                                                                    .map(|item| (item, rx))
                                                            },
                                                        )
                                                        .boxed()),
                                                        Err(err) => {
                                                            Err(BusError::internal(err.to_string()))
                                                        }
                                                    }
                                                }
                                                Ok(Err(err)) => Err(err),
                                                Err(err) => Err(BusError::trapped(
                                                    &module_name,
                                                    err.to_string(),
                                                )),
                                            };
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::WorkspaceOpen { init, reply } => {
                                        let Some(workspace) = workspace.clone() else {
                                            let _ =
                                                reply.send(Err(BusError::not_found("workspace")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = client_inner(
                                                workspace.call_open(acc, init).await,
                                                |()| (),
                                                &module_name,
                                            );
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::HttpHandle { req, reply } => {
                                        let Some(http_gateway) = http_gateway.clone() else {
                                            let _ = reply
                                                .send(Err(BusError::not_found("http-gateway")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = client_inner(
                                                http_gateway.call_handle(acc, req).await,
                                                |resp| resp,
                                                &module_name,
                                            );
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::HttpExecLine {
                                        task_id,
                                        line,
                                        reply,
                                    } => {
                                        let Some(http_gateway) = http_gateway.clone() else {
                                            let _ = reply
                                                .send(Err(BusError::not_found("http-gateway")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = client_inner(
                                                http_gateway
                                                    .call_exec_line(acc, task_id, line)
                                                    .await,
                                                |step| step,
                                                &module_name,
                                            );
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::HttpExecEof {
                                        task_id,
                                        rest,
                                        reply,
                                    } => {
                                        let Some(http_gateway) = http_gateway.clone() else {
                                            let _ = reply
                                                .send(Err(BusError::not_found("http-gateway")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = client_inner(
                                                http_gateway
                                                    .call_exec_eof(acc, task_id, rest)
                                                    .await,
                                                |body| body,
                                                &module_name,
                                            );
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::WsGatewayOpen { req, reply } => {
                                        let Some(ws_gateway) = ws_gateway.clone() else {
                                            let _ =
                                                reply.send(Err(BusError::not_found("ws-gateway")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = match ws_gateway.call_open(acc, req).await {
                                                Ok(Ok(reader)) => {
                                                    let (tx, rx) = mpsc::unbounded_channel();
                                                    match acc.with(|mut access| {
                                                        reader.pipe(
                                                            &mut access,
                                                            ChannelConsumer { tx },
                                                        )
                                                    }) {
                                                        Ok(()) => Ok(stream::unfold(
                                                            rx,
                                                            |mut rx| async move {
                                                                rx.recv()
                                                                    .await
                                                                    .map(|item| (item, rx))
                                                            },
                                                        )
                                                        .boxed()),
                                                        Err(err) => {
                                                            Err(BusError::internal(err.to_string()))
                                                        }
                                                    }
                                                }
                                                Ok(Err(err)) => Err(err),
                                                Err(err) => Err(BusError::trapped(
                                                    &module_name,
                                                    err.to_string(),
                                                )),
                                            };
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::WsGatewayInbound {
                                        conn_id,
                                        text,
                                        reply,
                                    } => {
                                        let Some(ws_gateway) = ws_gateway.clone() else {
                                            let _ =
                                                reply.send(Err(BusError::not_found("ws-gateway")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = client_inner(
                                                ws_gateway.call_inbound(acc, conn_id, text).await,
                                                |()| (),
                                                &module_name,
                                            );
                                            let _ = reply.send(res);
                                            Ok(())
                                        });
                                    }
                                    WasmCommand::WsGatewayClose { conn_id, reply } => {
                                        let Some(ws_gateway) = ws_gateway.clone() else {
                                            let _ =
                                                reply.send(Err(BusError::not_found("ws-gateway")));
                                            continue;
                                        };
                                        let module_name = module_name.clone();
                                        let _ = accessor.spawn(async move |acc| {
                                            let res = client_inner(
                                                ws_gateway.call_close(acc, conn_id).await,
                                                |()| (),
                                                &module_name,
                                            );
                                            let _ = reply.send(res);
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
                                            let res = invoke_exported_event(
                                                acc,
                                                &instance,
                                                &schema,
                                                &module_name,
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

    async fn invoke_exported_event(
        accessor: &Accessor<HostState>,
        instance: &Instance,
        schema: &EventSchema,
        module_name: &str,
        bus: Bus,
        invocation: EventInvocation,
    ) -> Result<Vec<Val>, BusError> {
        let function = schema
            .export(&invocation.iface, &invocation.func)
            .ok_or_else(|| {
                BusError::internal(format!(
                    "module `{module_name}` does not export event `{}`/`{}`",
                    invocation.iface, invocation.func
                ))
            })?;
        let index = function.export_index.ok_or_else(|| {
            BusError::internal(format!(
                "module `{module_name}` event `{}`/`{}` has no export index",
                invocation.iface, invocation.func
            ))
        })?;
        let func = accessor
            .with(|mut store| instance.get_func(&mut store, index))
            .ok_or_else(|| {
                BusError::internal(format!(
                    "module `{module_name}` event `{}`/`{}` is not callable",
                    invocation.iface, invocation.func
                ))
            })?;
        let mut results = function.shape.default_output(&invocation.params);
        let call = accessor
            .with(|mut store| {
                func.start_call_concurrent(&mut store, &invocation.params, &mut results)
            })
            .map_err(|err| BusError::trapped(module_name, err.to_string()))?;
        let group = call.group();
        if function.imports_same_iface {
            accessor.with(|mut access| {
                access
                    .get()
                    .event_hops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        group,
                        ActiveEventHop {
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
        if function.imports_same_iface {
            accessor.with(|mut access| {
                access
                    .get()
                    .event_hops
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

        fn event_schema(&self) -> EventSchema {
            (*self.event_schema).clone()
        }

        fn invoke_event(
            &self,
            bus: &Bus,
            invocation: EventInvocation,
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
                rx.await
                    .map_err(|_| BusError::new("module_cancelled", "wasm module event cancelled"))?
            })
        }

        fn client_call(
            &self,
            bus: &Bus,
            call: ClientCall,
        ) -> BoxFuture<'_, Result<ClientReply, BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::Client { call, reply })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module client call cancelled")
                })?
            })
        }

        fn client_watch(
            &self,
            bus: &Bus,
        ) -> BoxFuture<'_, Result<BoxStream<'static, Result<client::WatchEvent, BusError>>, BusError>>
        {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::ClientWatch { reply })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module client watch cancelled")
                })?
            })
        }

        fn client_watch_row(
            &self,
            bus: &Bus,
            agent_id: String,
            index: u64,
        ) -> BoxFuture<'_, Result<BoxStream<'static, ()>, BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::ClientWatchRow {
                        agent_id,
                        index,
                        reply,
                    })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module client watch-row cancelled")
                })?
            })
        }

        fn client_agents(
            &self,
            bus: &Bus,
        ) -> BoxFuture<'_, Result<BoxStream<'static, Result<String, BusError>>, BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::ClientAgents { reply })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module client agents cancelled")
                })?
            })
        }

        fn client_prompts(
            &self,
            bus: &Bus,
            agent_id: String,
        ) -> BoxFuture<'_, Result<BoxStream<'static, Result<String, BusError>>, BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::ClientPrompts { agent_id, reply })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module client prompts cancelled")
                })?
            })
        }

        fn workspace_open(
            &self,
            bus: &Bus,
            init: workspace::WorkspaceInit,
        ) -> BoxFuture<'_, Result<(), BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::WorkspaceOpen { init, reply })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module workspace open cancelled")
                })?
            })
        }

        fn http_handle(
            &self,
            bus: &Bus,
            req: http_gateway::HttpRequest,
        ) -> BoxFuture<'_, Result<http_gateway::HttpResponse, BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::HttpHandle { req, reply })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module http handle cancelled")
                })?
            })
        }

        fn http_exec_line(
            &self,
            bus: &Bus,
            task_id: String,
            line: Vec<u8>,
        ) -> BoxFuture<'_, Result<http_gateway::ExecStep, BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::HttpExecLine {
                        task_id,
                        line,
                        reply,
                    })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module http exec-line cancelled")
                })?
            })
        }

        fn http_exec_eof(
            &self,
            bus: &Bus,
            task_id: String,
            rest: Vec<u8>,
        ) -> BoxFuture<'_, Result<Vec<u8>, BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::HttpExecEof {
                        task_id,
                        rest,
                        reply,
                    })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module http exec-eof cancelled")
                })?
            })
        }

        fn ws_gateway_open(
            &self,
            bus: &Bus,
            req: ws_gateway::WsOpen,
        ) -> BoxFuture<'_, Result<BoxStream<'static, Result<String, BusError>>, BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::WsGatewayOpen { req, reply })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module ws-gateway open cancelled")
                })?
            })
        }

        fn ws_gateway_inbound(
            &self,
            bus: &Bus,
            conn_id: String,
            text: String,
        ) -> BoxFuture<'_, Result<(), BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::WsGatewayInbound {
                        conn_id,
                        text,
                        reply,
                    })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new(
                        "module_cancelled",
                        "wasm module ws-gateway inbound cancelled",
                    )
                })?
            })
        }

        fn ws_gateway_close(
            &self,
            bus: &Bus,
            conn_id: String,
        ) -> BoxFuture<'_, Result<(), BusError>> {
            let sender = self.sender(bus);
            Box::pin(async move {
                let (reply, rx) = tokio::sync::oneshot::channel();
                sender
                    .send(WasmCommand::WsGatewayClose { conn_id, reply })
                    .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
                rx.await.map_err(|_| {
                    BusError::new("module_cancelled", "wasm module ws-gateway close cancelled")
                })?
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let ui = include_str!("../wit/ui.wit");
        assert!(ui.contains("world ui-contract"));
        assert!(ui.contains("record chat-row"));
        assert!(!ui.contains("package ride:kernel"));
    }

    #[derive(Clone, Copy)]
    enum TestBehavior {
        PatchResult(&'static str),
        PatchInfallible(&'static str),
        Gate(&'static str),
        GatePass,
        OptionSome(&'static str),
        OptionNone,
        Unit,
        Intercept(&'static str),
    }

    struct TestEventModule {
        name: &'static str,
        phase: ModulePhase,
        shape: EventShape,
        imports_same_iface: bool,
        behavior: TestBehavior,
        calls: Arc<Mutex<Vec<String>>>,
        schema_override: Option<EventSchema>,
    }

    fn test_event_schema(
        shape: EventShape,
        imports_same_iface: bool,
        params: Vec<Type>,
        results: Vec<Type>,
    ) -> EventSchema {
        let function = EventFunction {
            name: "on-event".into(),
            shape,
            params,
            results,
            is_async: false,
            imports_same_iface,
            export_index: None,
        };
        let interface = EventInterface {
            name: "test:events/patch@0.1.0".into(),
            functions: vec![function.clone()],
        };
        EventSchema {
            imports: imports_same_iface
                .then(|| interface.clone())
                .into_iter()
                .collect(),
            exports: vec![interface],
            type_imports: Vec::new(),
        }
    }

    impl BusModule for TestEventModule {
        fn manifest(&self) -> ModuleManifest {
            let mut manifest = ModuleManifest::new(self.name)
                .with_phase(self.phase)
                .with_accept("test:events/patch@0.1.0");
            if self.imports_same_iface {
                manifest = manifest.with_emit("test:events/patch@0.1.0");
            }
            manifest
        }

        fn event_schema(&self) -> EventSchema {
            self.schema_override.clone().unwrap_or_else(|| {
                test_event_schema(
                    self.shape,
                    self.imports_same_iface,
                    vec![Type::String],
                    vec![Type::String],
                )
            })
        }

        fn invoke_event(
            &self,
            bus: &Bus,
            invocation: EventInvocation,
        ) -> BoxFuture<'_, Result<Vec<Val>, BusError>> {
            self.calls.lock().unwrap().push(self.name.to_string());
            let behavior = self.behavior;
            let bus = bus.clone();
            Box::pin(async move {
                match behavior {
                    TestBehavior::PatchResult(value) => Ok(vec![Val::Result(Ok(Some(Box::new(
                        Val::String(value.into()),
                    ))))]),
                    TestBehavior::PatchInfallible(value) => Ok(vec![Val::String(value.into())]),
                    TestBehavior::Gate(reason) => Ok(vec![Val::Result(Err(Some(Box::new(
                        Val::String(reason.into()),
                    ))))]),
                    TestBehavior::GatePass => Ok(vec![Val::Result(Ok(None))]),
                    TestBehavior::OptionSome(value) => {
                        Ok(vec![Val::Option(Some(Box::new(Val::String(value.into()))))])
                    }
                    TestBehavior::OptionNone => Ok(vec![Val::Option(None)]),
                    TestBehavior::Unit => Ok(Vec::new()),
                    TestBehavior::Intercept(suffix) => {
                        let out = bus
                            .continue_event(
                                invocation.chain_id,
                                invocation.next_step,
                                invocation.params,
                            )
                            .await?;
                        let Some(Val::Result(Ok(Some(value)))) = out.first() else {
                            return Ok(out);
                        };
                        let Val::String(text) = value.as_ref() else {
                            return Ok(out);
                        };
                        let mut text = text.clone();
                        text.push_str(suffix);
                        Ok(vec![Val::Result(Ok(Some(Box::new(Val::String(text)))))])
                    }
                }
            })
        }
    }

    fn test_module(
        name: &'static str,
        phase: ModulePhase,
        shape: EventShape,
        imports_same_iface: bool,
        behavior: TestBehavior,
        calls: Arc<Mutex<Vec<String>>>,
    ) -> TestEventModule {
        TestEventModule {
            name,
            phase,
            shape,
            imports_same_iface,
            behavior,
            calls,
            schema_override: None,
        }
    }

    #[tokio::test]
    async fn unobserved_event_shapes_return_their_identity_values() {
        let bus = Orchestrator::new().bus();
        let patch = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::PatchResult,
                vec![Val::String("ctx".into())],
            )
            .await
            .unwrap();
        assert_eq!(
            patch,
            vec![Val::Result(Ok(Some(Box::new(Val::String("ctx".into())))))]
        );
        let unit = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::Unit,
                vec![],
            )
            .await
            .unwrap();
        assert!(unit.is_empty());
        let gate = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::GateResult,
                vec![],
            )
            .await
            .unwrap();
        assert_eq!(gate, vec![Val::Result(Ok(None))]);
        let option = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::ResolveOption,
                vec![],
            )
            .await
            .unwrap();
        assert_eq!(option, vec![Val::Option(None)]);
    }

    #[tokio::test]
    async fn event_pipeline_patches_and_short_circuits() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "first",
                ModulePhase::Extension,
                EventShape::PatchResult,
                false,
                TestBehavior::PatchResult("first"),
                calls.clone(),
            ))
            .with_module(test_module(
                "second",
                ModulePhase::Core,
                EventShape::PatchResult,
                false,
                TestBehavior::PatchResult("second"),
                calls.clone(),
            ))
            .bus();
        let out = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::PatchResult,
                vec![Val::String("ctx".into())],
            )
            .await
            .unwrap();
        assert_eq!(
            out,
            vec![Val::Result(Ok(Some(Box::new(Val::String(
                "second".into()
            )))))]
        );
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &["first".to_string(), "second".to_string()]
        );

        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "first",
                ModulePhase::Extension,
                EventShape::PatchResult,
                false,
                TestBehavior::Gate("blocked"),
                calls.clone(),
            ))
            .with_module(test_module(
                "second",
                ModulePhase::Core,
                EventShape::PatchResult,
                false,
                TestBehavior::PatchResult("second"),
                calls.clone(),
            ))
            .bus();
        let out = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::PatchResult,
                vec![Val::String("ctx".into())],
            )
            .await
            .unwrap();
        assert_eq!(
            out,
            vec![Val::Result(Err(Some(Box::new(Val::String(
                "blocked".into()
            )))))]
        );
        assert_eq!(calls.lock().unwrap().as_slice(), &["first".to_string()]);
    }

    #[tokio::test]
    async fn event_interceptor_can_wrap_downstream() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "intercept",
                ModulePhase::Intercept,
                EventShape::PatchResult,
                true,
                TestBehavior::Intercept("-wrapped"),
                calls.clone(),
            ))
            .with_module(test_module(
                "extension",
                ModulePhase::Extension,
                EventShape::PatchResult,
                false,
                TestBehavior::PatchResult("downstream"),
                calls.clone(),
            ))
            .bus();
        let out = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::PatchResult,
                vec![Val::String("ctx".into())],
            )
            .await
            .unwrap();
        assert_eq!(
            out,
            vec![Val::Result(Ok(Some(Box::new(Val::String(
                "downstream-wrapped".into()
            )))))]
        );
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &["intercept".to_string(), "extension".to_string()]
        );
    }

    #[tokio::test]
    async fn event_gate_option_unit_and_infallible_shapes() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "patch",
                ModulePhase::Core,
                EventShape::PatchInfallible,
                false,
                TestBehavior::PatchInfallible("patched"),
                calls.clone(),
            ))
            .bus();
        let out = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::PatchInfallible,
                vec![Val::String("ctx".into())],
            )
            .await
            .unwrap();
        assert_eq!(out, vec![Val::String("patched".into())]);

        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "gate",
                ModulePhase::Core,
                EventShape::GateResult,
                false,
                TestBehavior::GatePass,
                calls.clone(),
            ))
            .bus();
        let out = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::GateResult,
                vec![],
            )
            .await
            .unwrap();
        assert_eq!(out, vec![Val::Result(Ok(None))]);

        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "none",
                ModulePhase::Extension,
                EventShape::ResolveOption,
                false,
                TestBehavior::OptionNone,
                calls.clone(),
            ))
            .with_module(test_module(
                "some",
                ModulePhase::Core,
                EventShape::ResolveOption,
                false,
                TestBehavior::OptionSome("winner"),
                calls.clone(),
            ))
            .bus();
        let out = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::ResolveOption,
                vec![],
            )
            .await
            .unwrap();
        assert_eq!(
            out,
            vec![Val::Option(Some(Box::new(Val::String("winner".into()))))]
        );

        let calls = Arc::new(Mutex::new(Vec::new()));
        let bus = Orchestrator::new()
            .with_module(test_module(
                "unit-a",
                ModulePhase::Extension,
                EventShape::Unit,
                false,
                TestBehavior::Unit,
                calls.clone(),
            ))
            .with_module(test_module(
                "unit-b",
                ModulePhase::Core,
                EventShape::Unit,
                false,
                TestBehavior::Unit,
                calls.clone(),
            ))
            .bus();
        let out = bus
            .invoke_event(
                "test:events/patch@0.1.0",
                "on-event",
                EventShape::Unit,
                vec![],
            )
            .await
            .unwrap();
        assert!(out.is_empty());
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &["unit-a".to_string(), "unit-b".to_string()]
        );
    }

    #[test]
    fn wit_interface_names_match_with_semver_rules() {
        assert!(wit_interface_matches(
            "ride:std/before-turn@0.1.0",
            "ride:std/before-turn@0.1.9"
        ));
        assert!(wit_interface_matches(
            "ride:std/before-turn@1.0.0",
            "ride:std/before-turn@1.4.2"
        ));
        assert!(!wit_interface_matches(
            "ride:std/before-turn@0.1.0",
            "ride:std/before-turn@0.2.0"
        ));
        assert!(!wit_interface_matches(
            "ride:std/before-turn@1.0.0",
            "ride:std/before-turn@2.0.0"
        ));
        assert!(!wit_interface_matches(
            "ride:std/before-turn",
            "ride:std/before-turn@0.1.0"
        ));
    }

    #[test]
    fn mounting_rejects_event_contract_mismatches() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let first = test_module(
            "first",
            ModulePhase::Extension,
            EventShape::PatchResult,
            false,
            TestBehavior::PatchResult("first"),
            calls.clone(),
        );
        let orchestrator = Orchestrator::new().with_module(first);
        let mismatch = TestEventModule {
            name: "mismatch",
            phase: ModulePhase::Core,
            shape: EventShape::PatchResult,
            imports_same_iface: false,
            behavior: TestBehavior::PatchResult("mismatch"),
            calls,
            schema_override: None,
        };
        let mut schema = mismatch.event_schema();
        schema.exports[0].functions[0].params = vec![Type::Bool];
        let mismatch = TestEventModule {
            schema_override: Some(schema),
            ..mismatch
        };
        assert!(orchestrator.try_mount_module(Arc::new(mismatch)).is_err());
    }

    #[test]
    fn ride_std_wasm_declares_before_turn_and_before_tool_events() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let bundle_path = root.join("ride-std/bundle.json");
        let manifest = BundleManifest::parse(
            &std::fs::read_to_string(&bundle_path).expect("ride-std/bundle.json"),
        )
        .expect("ride-std bundle parses");
        let module = manifest
            .modules
            .iter()
            .find(|module| module.target == ModuleTarget::Kernel && module.name == "ride-std")
            .expect("kernel ride-std module")
            .clone();
        let bytes = crate::host::ride_std_wasm_bytes(None).expect("ride_std.wasm");
        let context = BundleContext::new(
            manifest.name.clone(),
            root.join("ride-std"),
            manifest.permissions.clone(),
        );
        let runtime = WasmRuntime::new().expect("wasmtime 50 runtime initializes");
        let prepared = runtime
            .prepare_module(module, context, bytes)
            .expect("ride-std prepares");
        let schema = prepared.event_schema();
        assert!(schema.imports.iter().any(|interface| {
            interface.name == "ride:std/before-turn@0.1.0"
                && interface.functions.iter().any(|function| {
                    function.name == "on-event" && function.shape == EventShape::PatchResult
                })
        }));
        assert!(schema.imports.iter().any(|interface| {
            interface.name == "ride:std/before-tool@0.1.0"
                && interface.functions.iter().any(|function| {
                    function.name == "on-event" && function.shape == EventShape::PatchResult
                })
        }));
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
