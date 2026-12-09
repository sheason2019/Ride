//! The host-side `bundle.json` model: what a bundle declares, what one
//! module declares, and the semver rule that decides whether two interface
//! names are the same contract.
//!
//! Everything here is plain data plus the checks that make it mean something:
//! a manifest that names a malformed interface, or a protocol this kernel does
//! not speak, is refused at parse time rather than at the first call.

use serde::{Deserialize, Serialize};

use super::{PROTOCOL_VERSION, default_protocol};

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

/// Trust tier for a module's optional microfrontend UI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleUiTrust {
    #[serde(alias = "builtin")]
    Trusted,
    #[default]
    Sandboxed,
}

/// Runtime mounting mode for a module's optional microfrontend UI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleUiMode {
    Esm,
    #[default]
    Iframe,
}

/// Shell navigation placement for a module's UI route.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleUiPlacement {
    Sidebar,
    #[default]
    AgentAction,
    SettingsTab,
    Slot,
    Hidden,
}

fn default_ui_order() -> i32 {
    100
}

/// One route registered by a module's UI manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleUiRoute {
    pub path: String,
    pub title: String,
    #[serde(default)]
    pub title_i18n: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    pub placement: ModuleUiPlacement,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default = "default_ui_order")]
    pub order: i32,
    #[serde(default)]
    pub is_default: bool,
}

/// One UI slot contribution declared by a module's UI manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleUiSlot {
    pub slot_id: String,
    pub title: String,
    #[serde(default)]
    pub title_i18n: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    pub icon: Option<String>,
    pub route: String,
    #[serde(default = "default_ui_order")]
    pub order: i32,
}

fn default_ui_assets() -> String {
    "ui/".to_string()
}

/// Optional microfrontend UI metadata attached to a [`ModuleManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleUiManifest {
    #[serde(default)]
    pub trust: ModuleUiTrust,
    #[serde(default)]
    pub mode: ModuleUiMode,
    #[serde(default = "default_ui_assets")]
    pub assets: String,
    pub entry: String,
    #[serde(default)]
    pub routes: Vec<ModuleUiRoute>,
    #[serde(default)]
    pub slots: Vec<ModuleUiSlot>,
    #[serde(default)]
    pub shared_context_topics: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default, alias = "devUrl")]
    pub dev_url: Option<String>,
}

/// Presentation mode for a module's TUI route or command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleTuiPresentation {
    #[default]
    Page,
    Modal,
}

/// One route registered by a module's TUI manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleTuiRoute {
    pub path: String,
    pub label: String,
    #[serde(default)]
    pub placement: ModuleUiPlacement,
    #[serde(default)]
    pub presentation: ModuleTuiPresentation,
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub hide_chrome: bool,
}

/// One command registered by a module's TUI manifest for the host palette.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleTuiCommand {
    pub id: String,
    pub label: String,
    pub route_path: String,
    #[serde(default)]
    pub presentation: ModuleTuiPresentation,
    #[serde(default)]
    pub shortcut_hint: Option<String>,
}

/// Optional TUI WASM view metadata attached to a [`ModuleManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleTuiManifest {
    pub wasm: String,
    #[serde(default)]
    pub routes: Vec<ModuleTuiRoute>,
    #[serde(default)]
    pub commands: Vec<ModuleTuiCommand>,
    #[serde(default)]
    pub shared_context_topics: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

impl ModuleTuiManifest {
    pub fn normalized_wasm(&self) -> String {
        self.wasm.trim().replace('\\', "/")
    }
}

impl ModuleUiManifest {
    pub fn normalized_assets(&self) -> String {
        self.assets.trim().trim_end_matches('/').to_string()
    }

    pub fn normalized_entry(&self) -> String {
        self.entry.trim().replace('\\', "/")
    }

    /// Entry path relative to `assets`, used by `ride-mod://<bundle>/<module>/<rel>`.
    pub fn entry_rel_to_assets(&self) -> String {
        let entry = self.normalized_entry();
        let assets = self.normalized_assets();
        if let Some(rest) = entry.strip_prefix(&format!("{assets}/")) {
            rest.to_string()
        } else {
            entry
        }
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
    /// Optional least-privilege subset of the bundle's dangerous permissions.
    /// Omitting it inherits the bundle's approved permissions.
    #[serde(default)]
    pub permissions: Option<BundlePermissions>,
    /// Optional non-UI capabilities declared by this module (e.g. `media:serve`).
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Optional microfrontend UI metadata; omitted for headless/backend-only modules.
    #[serde(default)]
    pub ui: Option<ModuleUiManifest>,
    /// Optional TUI WASM view metadata; omitted for modules without TUI views.
    #[serde(default)]
    pub tui: Option<ModuleTuiManifest>,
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
            permissions: None,
            capabilities: Vec::new(),
            ui: None,
            tui: None,
        }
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

    /// Declare one network channel this module listens on.
    pub fn with_listen(mut self, channel: impl Into<String>) -> Self {
        self.listens.push(channel.into());
        self
    }

    /// Whether `emits` permits emitting a bus message onto `channel`.
    /// WIT interface entries (containing `/`, e.g. `ride:kernel/ride-network-host@0.1.0`)
    /// govern component imports and never grant arbitrary bus channel emissions.
    pub fn allows_emit_channel(&self, channel: &str) -> bool {
        if channel.is_empty() {
            return false;
        }
        self.emits
            .iter()
            .filter(|entry| !valid_wit_interface(entry))
            .any(|pattern| channel_pattern_matches(pattern, channel))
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
    /// An essential bundle is part of the platform itself: shells must keep it
    /// running and cannot disable or remove it. Optional bundles default to
    /// `false`, so existing manifests need no change.
    #[serde(default)]
    pub essential: bool,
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
            essential: false,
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
            validate_module_permissions(&manifest.permissions, module)?;
            validate_module_ui(module)?;
            validate_module_tui(module)?;
        }
        Ok(manifest)
    }

    /// Computes the effective dangerous permissions for `module` given the
    /// bundle-wide approved list: an explicit `module.permissions` narrows to
    /// the intersection with `approved`; omitting it inherits `approved`.
    pub fn module_permissions(
        &self,
        module: &ModuleManifest,
        approved: &[DangerousPermission],
    ) -> BundlePermissions {
        match &module.permissions {
            Some(declared) => BundlePermissions {
                dangerous: declared
                    .dangerous
                    .iter()
                    .copied()
                    .filter(|perm| approved.contains(perm))
                    .collect(),
            },
            None => BundlePermissions {
                dangerous: approved.to_vec(),
            },
        }
    }
}

fn validate_module_permissions(
    bundle: &BundlePermissions,
    module: &ModuleManifest,
) -> Result<(), String> {
    let Some(declared) = &module.permissions else {
        return Ok(());
    };
    for perm in &declared.dangerous {
        if !bundle.allows(*perm) {
            return Err(format!(
                "module `{}` requests `{perm:?}` which is not declared by its bundle",
                module.name
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_module_patterns(module: &ModuleManifest) -> Result<(), String> {
    for entry in &module.emits {
        if !valid_wit_interface(entry) && !valid_channel_pattern(entry) {
            return Err(format!(
                "module `{}` has an invalid emit declaration `{entry}`",
                module.name
            ));
        }
    }
    for iface in &module.accepts {
        if !valid_wit_interface(iface) {
            return Err(format!(
                "module `{}` has an invalid WIT interface `{iface}`",
                module.name
            ));
        }
    }
    Ok(())
}

fn valid_channel_pattern(pattern: &str) -> bool {
    if pattern.is_empty()
        || pattern == "*"
        || pattern.contains('/')
        || pattern.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        !prefix.is_empty() && !prefix.contains('*')
    } else {
        !pattern.contains('*')
    }
}

fn channel_pattern_matches(pattern: &str, channel: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        !prefix.is_empty() && channel.starts_with(prefix)
    } else {
        pattern == channel
    }
}

fn is_safe_manifest_rel(raw: &str) -> bool {
    let trimmed = raw.trim().replace('\\', "/");
    let trimmed = trimmed.trim_end_matches('/');
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.contains('\0') {
        return false;
    }
    trimmed
        .split('/')
        .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains(':'))
}

fn validate_module_ui(module: &ModuleManifest) -> Result<(), String> {
    let Some(ui) = &module.ui else {
        return Ok(());
    };
    let assets = ui.normalized_assets();
    let entry = ui.normalized_entry();
    if !is_safe_manifest_rel(&assets) {
        return Err(format!(
            "module `{}` has an unsafe ui.assets path `{}`",
            module.name, ui.assets
        ));
    }
    if !is_safe_manifest_rel(&entry) {
        return Err(format!(
            "module `{}` has an unsafe ui.entry path `{}`",
            module.name, ui.entry
        ));
    }
    if entry != assets && !entry.starts_with(&format!("{assets}/")) {
        return Err(format!(
            "module `{}` ui.entry `{}` must stay inside ui.assets `{}`",
            module.name, ui.entry, ui.assets
        ));
    }
    let valid_ext = match ui.mode {
        ModuleUiMode::Esm => entry.ends_with(".js") || entry.ends_with(".mjs"),
        ModuleUiMode::Iframe => entry.ends_with(".html") || entry.ends_with(".htm"),
    };
    if !valid_ext {
        return Err(format!(
            "module `{}` ui.entry `{}` does not match ui.mode `{:?}`",
            module.name, ui.entry, ui.mode
        ));
    }
    for route in &ui.routes {
        if !route.path.starts_with('/') || route.title.trim().is_empty() {
            return Err(format!(
                "module `{}` has an invalid ui route `{}`",
                module.name, route.path
            ));
        }
    }
    for slot in &ui.slots {
        if slot.slot_id.trim().is_empty()
            || slot.title.trim().is_empty()
            || !slot.route.starts_with('/')
        {
            return Err(format!(
                "module `{}` has an invalid ui slot `{}`",
                module.name, slot.slot_id
            ));
        }
    }
    Ok(())
}

fn is_valid_tui_route_path(path: &str) -> bool {
    path.starts_with('/') && !path.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn validate_module_tui(module: &ModuleManifest) -> Result<(), String> {
    let Some(tui) = &module.tui else {
        return Ok(());
    };
    let raw_trimmed = tui.wasm.trim();
    let wasm = tui.normalized_wasm();
    if raw_trimmed.ends_with('/') || raw_trimmed.ends_with('\\') || !is_safe_manifest_rel(&wasm) {
        return Err(format!(
            "module `{}` has an unsafe tui.wasm path `{}`",
            module.name, tui.wasm
        ));
    }
    if !wasm.ends_with(".wasm") {
        return Err(format!(
            "module `{}` tui.wasm `{}` must end with `.wasm`",
            module.name, tui.wasm
        ));
    }
    let mut seen_routes = std::collections::HashSet::new();
    for route in &tui.routes {
        if !is_valid_tui_route_path(&route.path) || route.label.trim().is_empty() {
            return Err(format!(
                "module `{}` has an invalid tui route `{}`",
                module.name, route.path
            ));
        }
        if !seen_routes.insert(route.path.as_str()) {
            return Err(format!(
                "module `{}` declares duplicate tui route `{}`",
                module.name, route.path
            ));
        }
    }
    let mut seen_commands = std::collections::HashSet::new();
    for cmd in &tui.commands {
        if cmd.id.trim().is_empty()
            || cmd.id.chars().any(|c| c.is_whitespace() || c.is_control())
            || cmd.label.trim().is_empty()
            || !is_valid_tui_route_path(&cmd.route_path)
        {
            return Err(format!(
                "module `{}` has an invalid tui command `{}`",
                module.name, cmd.id
            ));
        }
        if !seen_commands.insert(cmd.id.as_str()) {
            return Err(format!(
                "module `{}` declares duplicate tui command `{}`",
                module.name, cmd.id
            ));
        }
    }
    for topic in &tui.shared_context_topics {
        if topic.trim().is_empty() || topic.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!(
                "module `{}` has an invalid tui shared_context_topic `{topic}`",
                module.name
            ));
        }
    }
    for cap in &tui.capabilities {
        if cap.trim().is_empty() || cap.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!(
                "module `{}` has an invalid tui capability `{cap}`",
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
    pub module_name: String,
    pub sandbox_dir: std::path::PathBuf,
    pub permissions: BundlePermissions,
    pub client_auth: Option<crate::auth::ClientCredential>,
    pub paths: crate::host::RidePaths,
    pub allow_embedded_takeover: bool,
}

impl BundleContext {
    pub fn new(
        bundle_name: impl Into<String>,
        sandbox_dir: impl Into<std::path::PathBuf>,
        permissions: BundlePermissions,
    ) -> Self {
        Self {
            bundle_name: bundle_name.into(),
            module_name: String::new(),
            sandbox_dir: sandbox_dir.into(),
            permissions,
            client_auth: None,
            paths: crate::host::RidePaths::default(),
            allow_embedded_takeover: false,
        }
    }

    pub fn with_module_name(mut self, module_name: impl Into<String>) -> Self {
        self.module_name = module_name.into();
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

    pub fn allows(&self, permission: DangerousPermission) -> bool {
        self.permissions.allows(permission)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_permissions_enforce_bundle_ceiling_and_least_privilege() {
        let raw = r#"{
            "name": "demo",
            "version": "0.1.0",
            "permissions": { "dangerous": ["host_fs", "host_net"] },
            "modules": [
                { "name": "zero", "permissions": { "dangerous": [] } },
                { "name": "net-only", "permissions": { "dangerous": ["host_net"] } },
                { "name": "inherited" }
            ]
        }"#;
        let bundle = BundleManifest::parse(raw).expect("valid bundle");
        let approved = &[DangerousPermission::HostFs, DangerousPermission::HostNet];
        assert!(
            bundle
                .module_permissions(&bundle.modules[0], approved)
                .dangerous
                .is_empty()
        );
        assert_eq!(
            bundle
                .module_permissions(&bundle.modules[1], approved)
                .dangerous,
            vec![DangerousPermission::HostNet]
        );
        assert_eq!(
            bundle
                .module_permissions(&bundle.modules[2], approved)
                .dangerous,
            approved.to_vec()
        );
        assert!(
            bundle
                .module_permissions(&bundle.modules[1], &[DangerousPermission::HostFs])
                .dangerous
                .is_empty()
        );
    }

    #[test]
    fn module_requesting_undeclared_bundle_permission_is_refused() {
        let raw = r#"{
            "name": "demo",
            "version": "0.1.0",
            "permissions": { "dangerous": ["host_fs"] },
            "modules": [
                { "name": "greedy", "permissions": { "dangerous": ["host_net"] } }
            ]
        }"#;
        assert!(BundleManifest::parse(raw).is_err());
    }

    #[test]
    fn tui_manifest_validation_enforces_safe_wasm_routes_and_commands() {
        let valid = serde_json::json!({
            "name": "chat-bundle",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "chat-mod",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "tui": {
                    "wasm": "tui/ride_std_chat_tui.wasm",
                    "routes": [
                        {
                            "path": "/chat",
                            "label": "Chat",
                            "placement": "sidebar",
                            "presentation": "page",
                            "order": 10,
                            "is_default": true
                        },
                        {
                            "path": "/picker",
                            "label": "Picker",
                            "presentation": "modal"
                        }
                    ],
                    "commands": [{
                        "id": "chat.open_picker",
                        "label": "Open Picker",
                        "route_path": "/picker",
                        "presentation": "modal",
                        "shortcut_hint": "Ctrl+P"
                    }],
                    "shared_context_topics": ["ride-std.active-agent"],
                    "capabilities": ["module_rpc:self", "storage:self"]
                }
            }]
        })
        .to_string();
        let parsed = BundleManifest::parse(&valid).expect("valid tui manifest");
        let tui = parsed.modules[0].tui.as_ref().expect("tui present");
        assert_eq!(tui.normalized_wasm(), "tui/ride_std_chat_tui.wasm");
        assert_eq!(tui.routes[0].presentation, ModuleTuiPresentation::Page);
        assert_eq!(tui.routes[1].presentation, ModuleTuiPresentation::Modal);
        assert_eq!(tui.commands[0].shortcut_hint.as_deref(), Some("Ctrl+P"));

        let cases = [
            // unsafe traversal path
            serde_json::json!({ "wasm": "../escape.wasm" }),
            // absolute path
            serde_json::json!({ "wasm": "/abs/view.wasm" }),
            // drive prefix
            serde_json::json!({ "wasm": "C:/view.wasm" }),
            // trailing slash
            serde_json::json!({ "wasm": "tui/view.wasm/" }),
            // non-.wasm extension
            serde_json::json!({ "wasm": "tui/view.js" }),
            // route missing leading slash
            serde_json::json!({ "wasm": "view.wasm", "routes": [{ "path": "chat", "label": "Chat" }] }),
            // route empty label
            serde_json::json!({ "wasm": "view.wasm", "routes": [{ "path": "/chat", "label": "   " }] }),
            // duplicate route path
            serde_json::json!({ "wasm": "view.wasm", "routes": [
                { "path": "/chat", "label": "One" },
                { "path": "/chat", "label": "Two" }
            ] }),
            // command empty id
            serde_json::json!({ "wasm": "view.wasm", "commands": [{ "id": "", "label": "Cmd", "route_path": "/chat" }] }),
            // command bad route_path
            serde_json::json!({ "wasm": "view.wasm", "commands": [{ "id": "c1", "label": "Cmd", "route_path": "chat" }] }),
            // duplicate command id
            serde_json::json!({ "wasm": "view.wasm", "commands": [
                { "id": "c1", "label": "Cmd 1", "route_path": "/a" },
                { "id": "c1", "label": "Cmd 2", "route_path": "/b" }
            ] }),
            // empty capability
            serde_json::json!({ "wasm": "view.wasm", "capabilities": [""] }),
        ];

        for bad_tui in cases {
            let raw = serde_json::json!({
                "name": "bad-tui",
                "version": "0.1.0",
                "protocol": "0.1.0",
                "modules": [{ "name": "m", "tui": bad_tui }]
            })
            .to_string();
            assert!(
                BundleManifest::parse(&raw).is_err(),
                "expected manifest validation error for {raw}"
            );
        }
    }
}
