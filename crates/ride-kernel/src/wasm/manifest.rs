//! The host-side `bundle.json` model (`protocol: "0.3.0"`): declarative
//! shell-agnostic declaration of each isomorphic module's identity, assets,
//! event allowlists, per-subscription role/order constraints, startup
//! dependencies (`requires`), dangerous permissions, and capabilities.

use serde::{Deserialize, Serialize};

use super::{PROTOCOL_VERSION, default_protocol};

/// Runtime role of the host node mounting this orchestrator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeRole {
    #[default]
    Center,
    Peer,
}

/// Subscription role on a bus channel, determining execution stage and
/// delivery semantics (`call`, `gather`, or `publish`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ListenRole {
    /// Outer AOP wrapper (`@Before` / `@After`) for `call` and `gather`.
    Aspect,
    /// User replacement layer between `aspect` and `default` (or fan-out).
    Override,
    /// Core / base service handler for `call`.
    #[default]
    Default,
    /// Concurrent scatter-gather contributor for `gather`.
    Contributor,
    /// Synchronous state projector for `publish` (runs before `observer`).
    Projector,
    /// Isolated FIFO per-key asynchronous observer for `publish`.
    Observer,
}

impl ListenRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aspect => "aspect",
            Self::Override => "override",
            Self::Default => "default",
            Self::Contributor => "contributor",
            Self::Projector => "projector",
            Self::Observer => "observer",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "aspect" => Ok(Self::Aspect),
            "override" => Ok(Self::Override),
            "default" => Ok(Self::Default),
            "contributor" => Ok(Self::Contributor),
            "projector" => Ok(Self::Projector),
            "observer" => Ok(Self::Observer),
            other => Err(format!(
                "invalid listen role `{other}`; expected aspect, override, default, contributor, projector, or observer"
            )),
        }
    }

    /// Stage rank within the two primary topologies (`call`/`gather` vs `publish`).
    pub fn stage_rank(self) -> u8 {
        match self {
            Self::Aspect | Self::Projector => 0,
            Self::Override | Self::Observer => 1,
            Self::Default | Self::Contributor => 2,
        }
    }

    pub fn is_publish(self) -> bool {
        matches!(self, Self::Projector | Self::Observer)
    }

    pub fn is_middleware(self) -> bool {
        matches!(self, Self::Aspect | Self::Override)
    }

    pub fn is_terminal_only(self) -> bool {
        matches!(self, Self::Contributor | Self::Projector | Self::Observer)
    }
}

/// Declarative per-channel subscription inside `bundle.json` `listens`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ListenSpec {
    pub channel: String,
    #[serde(default)]
    pub role: ListenRole,
    #[serde(default)]
    pub priority: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
}

impl ListenSpec {
    pub fn new(channel: impl Into<String>, role: ListenRole) -> Self {
        Self {
            channel: channel.into(),
            role,
            priority: 0,
            before: Vec::new(),
            after: Vec::new(),
        }
    }

    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    pub fn with_before(mut self, target: impl Into<String>) -> Self {
        self.before.push(target.into());
        self
    }

    pub fn with_after(mut self, target: impl Into<String>) -> Self {
        self.after.push(target.into());
        self
    }
}

/// Explicit user approval record for a cross-bundle `override` or core `aspect`
/// subscription.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ChannelApproval {
    pub channel: String,
    pub role: ListenRole,
}

impl ChannelApproval {
    pub fn new(channel: impl Into<String>, role: ListenRole) -> Self {
        Self {
            channel: channel.into(),
            role,
        }
    }

    pub fn parse_spec(raw: &str) -> Result<Self, String> {
        let Some((role_raw, channel)) = raw.split_once(':') else {
            return Err(format!(
                "invalid channel approval `{raw}`; expected `<role>:<channel>` (e.g. `override:ride-std::provider::stream`)"
            ));
        };
        let role = ListenRole::parse(role_raw)?;
        if !matches!(role, ListenRole::Override | ListenRole::Aspect) {
            return Err(format!(
                "only `override` or `aspect` roles use channel approvals (got `{}`)",
                role.as_str()
            ));
        }
        if !valid_channel_name(channel) {
            return Err(format!("invalid channel `{channel}` in approval `{raw}`"));
        }
        Ok(Self {
            channel: channel.to_string(),
            role,
        })
    }

    pub fn format_spec(&self) -> String {
        format!("{}:{}", self.role.as_str(), self.channel)
    }
}

/// A host capability a module may explicitly ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DangerousPermission {
    /// Read and write the host filesystem through the `/host` mount.
    HostFs,
    /// Run host processes (`process.spawn`).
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

/// Declarative manifest of one isomorphic module, loaded from `bundle.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleManifest {
    pub name: String,
    #[serde(default = "default_protocol")]
    pub version: String,
    /// Relative `.wasm` / `.wat` path inside the bundle; `None` only for kernel-native modules.
    #[serde(default)]
    pub wasm: Option<String>,
    /// Optional relative directory inside the bundle unpacked to `/assets` in the sandbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<String>,
    /// Bus channels this module requires to be ready before its `start()` runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// Outbound channels or WIT interfaces this module is permitted to emit/import.
    #[serde(default)]
    pub emits: Vec<String>,
    /// Bus channels and subscription roles this module is permitted to `subscribe()` on.
    #[serde(default)]
    pub listens: Vec<ListenSpec>,
    /// Dangerous permissions declared by this module (least privilege).
    #[serde(default)]
    pub permissions: BundlePermissions,
    /// Non-kernel shell/RPC capabilities declared by this module (e.g. `media:serve`, `ext_http:self`).
    #[serde(default)]
    pub capabilities: Vec<String>,
}

impl ModuleManifest {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: PROTOCOL_VERSION.to_string(),
            wasm: None,
            assets: None,
            requires: Vec::new(),
            emits: Vec::new(),
            listens: Vec::new(),
            permissions: BundlePermissions::default(),
            capabilities: Vec::new(),
        }
    }

    pub fn with_wasm(mut self, wasm: impl Into<String>) -> Self {
        self.wasm = Some(wasm.into());
        self
    }

    pub fn with_assets(mut self, assets: impl Into<String>) -> Self {
        self.assets = Some(assets.into());
        self
    }

    pub fn with_require(mut self, channel: impl Into<String>) -> Self {
        self.requires.push(channel.into());
        self
    }

    pub fn with_emit(mut self, pattern: impl Into<String>) -> Self {
        self.emits.push(pattern.into());
        self
    }

    /// Declare the dangerous permissions requested by this module.
    pub fn with_permissions(mut self, permissions: BundlePermissions) -> Self {
        self.permissions = permissions;
        self
    }

    /// Computes the effective dangerous permissions for this module given its
    /// approved permission list: the intersection of declared and approved.
    pub fn effective_permissions(&self, approved: &[DangerousPermission]) -> BundlePermissions {
        BundlePermissions {
            dangerous: self
                .permissions
                .dangerous
                .iter()
                .copied()
                .filter(|perm| approved.contains(perm))
                .collect(),
        }
    }

    /// Declare one network channel and role this module may subscribe to.
    pub fn with_listen(mut self, channel: impl Into<String>, role: ListenRole) -> Self {
        self.listens.push(ListenSpec::new(channel, role));
        self
    }

    /// Declare a full subscription spec including priority/before/after constraints.
    pub fn with_listen_spec(mut self, spec: ListenSpec) -> Self {
        self.listens.push(spec);
        self
    }

    pub fn listen_spec(&self, channel: &str) -> Option<&ListenSpec> {
        self.listens.iter().find(|spec| spec.channel == channel)
    }

    /// Whether `listens` permits subscribing to `channel`.
    pub fn allows_listen_channel(&self, channel: &str) -> bool {
        !channel.is_empty() && self.listen_spec(channel).is_some()
    }

    /// Whether a cross-bundle subscription requires explicit user approval.
    ///
    /// - Any `override` targeting a foreign bundle channel requires approval.
    /// - Any `aspect` targeting a non-`::ext::` foreign channel requires approval.
    /// - `::ext::*` extension seam aspects, `contributor`, `observer`,
    ///   `projector`, and `default` do not block installation.
    pub fn required_channel_approvals(&self, bundle_name: &str) -> Vec<ChannelApproval> {
        let mut out = Vec::new();
        let own_prefix = format!("{bundle_name}::");
        for spec in &self.listens {
            let owned = spec.channel.starts_with(&own_prefix);
            let needs = match spec.role {
                ListenRole::Override => !owned,
                ListenRole::Aspect => !owned && !spec.channel.contains("::ext::"),
                ListenRole::Default
                | ListenRole::Contributor
                | ListenRole::Projector
                | ListenRole::Observer => false,
            };
            if needs {
                out.push(ChannelApproval::new(spec.channel.clone(), spec.role));
            }
        }
        out
    }

    /// Whether `emits` permits emitting a bus message onto `channel`.
    /// WIT interface entries (containing `/`, e.g. `ride:kernel/bus@0.3.0`)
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

    /// Normalized relative `assets` path (forward slashes, no trailing slash).
    pub fn normalized_assets(&self) -> Option<String> {
        self.assets.as_ref().map(|raw| {
            raw.trim()
                .replace('\\', "/")
                .trim_end_matches('/')
                .to_string()
        })
    }
}

/// A distributable bundle manifest, loaded from `bundle.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub name: String,
    pub version: String,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    /// Essential bundles are part of the platform itself: shells keep them
    /// running and refuse disable or remove.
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
        let mut seen_modules = std::collections::HashSet::new();
        for module in &manifest.modules {
            if module.name.trim().is_empty() || !seen_modules.insert(module.name.as_str()) {
                return Err(format!(
                    "bundle `{}` has empty or duplicate module name `{}`",
                    manifest.name, module.name
                ));
            }
            validate_bundle_module(module)?;
            validate_module_patterns(module)?;
        }
        Ok(manifest)
    }

    /// Every module in this bundle that declares at least one dangerous
    /// permission, mapped to its declared list in declaration order.
    pub fn declared_module_permissions(
        &self,
    ) -> std::collections::BTreeMap<String, Vec<DangerousPermission>> {
        let mut out = std::collections::BTreeMap::new();
        for module in &self.modules {
            if !module.permissions.dangerous.is_empty() {
                out.insert(module.name.clone(), module.permissions.dangerous.clone());
            }
        }
        out
    }

    /// Every module in this bundle that declares cross-bundle `override` or
    /// non-`::ext::` `aspect` subscriptions requiring user approval.
    pub fn declared_module_channel_approvals(
        &self,
    ) -> std::collections::BTreeMap<String, Vec<ChannelApproval>> {
        let mut out = std::collections::BTreeMap::new();
        for module in &self.modules {
            let required = module.required_channel_approvals(&self.name);
            if !required.is_empty() {
                out.insert(module.name.clone(), required);
            }
        }
        out
    }
}

fn validate_bundle_module(module: &ModuleManifest) -> Result<(), String> {
    let wasm = module
        .wasm
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("module `{}` must declare non-empty `wasm`", module.name))?;
    if !is_safe_manifest_rel(&wasm.replace('\\', "/")) {
        return Err(format!(
            "module `{}` has an unsafe wasm path `{wasm}`",
            module.name
        ));
    }
    if let Some(assets) = &module.assets {
        let normalized = assets.trim().replace('\\', "/");
        if !is_safe_manifest_rel(&normalized) {
            return Err(format!(
                "module `{}` has an unsafe assets path `{assets}`",
                module.name
            ));
        }
    }
    for cap in &module.capabilities {
        if cap.trim().is_empty() || cap.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!(
                "module `{}` has an invalid capability `{cap}`",
                module.name
            ));
        }
    }
    Ok(())
}

pub(crate) fn valid_channel_name(ch: &str) -> bool {
    !ch.is_empty()
        && !ch.contains('/')
        && !ch.contains('*')
        && !ch.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn valid_module_ref(raw: &str) -> bool {
    if raw.is_empty() || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    match raw.split_once('/') {
        Some((bundle, module)) => !bundle.is_empty() && !module.is_empty() && !module.contains('/'),
        None => true,
    }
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
    let mut seen_channels = std::collections::HashSet::new();
    for spec in &module.listens {
        if !valid_channel_name(&spec.channel) {
            return Err(format!(
                "module `{}` has an invalid listen channel `{}`",
                module.name, spec.channel
            ));
        }
        if !seen_channels.insert(spec.channel.as_str()) {
            return Err(format!(
                "module `{}` declares duplicate listen channel `{}`",
                module.name, spec.channel
            ));
        }
        for target in spec.before.iter().chain(spec.after.iter()) {
            if !valid_module_ref(target) {
                return Err(format!(
                    "module `{}` listen `{}` has invalid ordering target `{target}`",
                    module.name, spec.channel
                ));
            }
        }
    }
    for req in &module.requires {
        if !valid_channel_name(req) {
            return Err(format!(
                "module `{}` has an invalid requires channel `{req}`",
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

/// Where a bundle module runs and what host directories/credentials it receives.
#[derive(Debug, Clone)]
pub struct BundleContext {
    pub bundle_name: String,
    pub module_name: String,
    pub role: NodeRole,
    pub sandbox_dir: std::path::PathBuf,
    pub assets_dir: Option<std::path::PathBuf>,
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
            role: NodeRole::Center,
            sandbox_dir: sandbox_dir.into(),
            assets_dir: None,
            permissions,
            client_auth: None,
            paths: crate::host::RidePaths::default(),
            allow_embedded_takeover: false,
        }
    }

    pub fn with_role(mut self, role: NodeRole) -> Self {
        self.role = role;
        self
    }

    pub fn with_module_name(mut self, module_name: impl Into<String>) -> Self {
        self.module_name = module_name.into();
        self
    }

    pub fn with_assets_dir(mut self, assets_dir: impl Into<std::path::PathBuf>) -> Self {
        self.assets_dir = Some(assets_dir.into());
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
    fn module_permissions_default_to_empty_and_intersect_with_approved() {
        let raw = r#"{
            "name": "demo",
            "version": "0.1.0",
            "protocol": "0.3.0",
            "modules": [
                { "name": "zero", "wasm": "zero.wasm", "permissions": { "dangerous": [] } },
                { "name": "net-only", "wasm": "net.wasm", "permissions": { "dangerous": ["host_net"] } },
                { "name": "omitted", "wasm": "omitted.wasm" }
            ]
        }"#;
        let bundle = BundleManifest::parse(raw).expect("valid bundle");
        let approved = &[DangerousPermission::HostFs, DangerousPermission::HostNet];
        assert!(
            bundle.modules[0]
                .effective_permissions(approved)
                .dangerous
                .is_empty()
        );
        assert_eq!(
            bundle.modules[1].effective_permissions(approved).dangerous,
            vec![DangerousPermission::HostNet]
        );
        assert!(
            bundle.modules[2]
                .effective_permissions(approved)
                .dangerous
                .is_empty()
        );
        let declared = bundle.declared_module_permissions();
        assert_eq!(declared.len(), 1);
        assert_eq!(
            declared.get("net-only"),
            Some(&vec![DangerousPermission::HostNet])
        );
    }

    #[test]
    fn manifest_rejects_unsafe_paths_and_missing_wasm() {
        for bad in [
            serde_json::json!({ "name": "m" }),
            serde_json::json!({ "name": "m", "wasm": "../evil.wasm" }),
            serde_json::json!({ "name": "m", "wasm": "m.wasm", "assets": "/abs/assets" }),
            serde_json::json!({ "name": "m", "wasm": "m.wasm", "capabilities": [""] }),
            serde_json::json!({ "name": "m", "wasm": "m.wasm", "listens": [{ "channel": "bad/chan", "role": "default" }] }),
            serde_json::json!({ "name": "m", "wasm": "m.wasm", "requires": ["bad/req"] }),
        ] {
            let raw = serde_json::json!({
                "name": "bad",
                "version": "0.3.0",
                "protocol": "0.3.0",
                "modules": [bad]
            })
            .to_string();
            assert!(
                BundleManifest::parse(&raw).is_err(),
                "expected error for {raw}"
            );
        }
    }

    #[test]
    fn cross_bundle_channel_approval_rules_match_policy() {
        let mut m = ModuleManifest::new("custom")
            .with_listen("custom::local::chan", ListenRole::Override)
            .with_listen("custom::local::core", ListenRole::Aspect)
            .with_listen("ride-std::ext::prompt-ingest", ListenRole::Aspect)
            .with_listen("ride-std::ext::tool-execute", ListenRole::Default)
            .with_listen("ride-std::ext::tool-catalog", ListenRole::Contributor)
            .with_listen("ride-std::agent::event", ListenRole::Observer)
            .with_listen("ride-std::provider::stream", ListenRole::Aspect)
            .with_listen("ride-std::ext::bash", ListenRole::Override);

        assert_eq!(
            m.required_channel_approvals("custom"),
            vec![
                ChannelApproval::new("ride-std::provider::stream", ListenRole::Aspect),
                ChannelApproval::new("ride-std::ext::bash", ListenRole::Override),
            ]
        );
        m = m.with_listen("ride-std::agent::make-instruction", ListenRole::Override);
        assert_eq!(m.required_channel_approvals("custom").len(), 3);
    }
}
