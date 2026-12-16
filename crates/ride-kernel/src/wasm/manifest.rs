//! The host-side `module.json` model (`protocol: "0.4.0"`): unified
//! `1 OCI Package = 1 Module` declaration of canonical identity, optional WASM/
//! assets, provided WIT/bus interfaces, package dependencies, event allowlists,
//! per-subscription role/order constraints, startup dependencies (`requires`),
//! dangerous permissions, and capabilities.

use serde::{Deserialize, Serialize};

use crate::bundle::{
    CanonicalId, KERNEL_ORIGIN, PackageDependency, ProvidedInterface, canonicalize_channel,
    is_ext_channel, parse_channel, parse_interface_target, resolve_channel,
    resolve_channel_pattern, valid_host_module_id,
};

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

/// Declarative per-channel subscription inside `module.json` `listens`.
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

/// Explicit user approval record for an `override` or non-`::ext::` `aspect`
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
        let Some((role_raw, channel_raw)) = raw.split_once(':') else {
            return Err(format!(
                "invalid channel approval `{raw}`; expected `<role>:<channel>` (e.g. `override:ghcr.io/sheason2019/ride-api/provider#stream`)"
            ));
        };
        let role = ListenRole::parse(role_raw)?;
        if !matches!(role, ListenRole::Override | ListenRole::Aspect) {
            return Err(format!(
                "only `override` or `aspect` roles use channel approvals (got `{}`)",
                role.as_str()
            ));
        }
        let channel = canonicalize_channel(channel_raw)
            .map_err(|err| format!("invalid channel `{channel_raw}` in approval `{raw}`: {err}"))?;
        Ok(Self { channel, role })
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

/// Unified declarative manifest of one OCI module package or kernel-native module,
/// loaded from `module.json` (and embedded in OCI layer `application/vnd.ride.module.v1+json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleManifest {
    pub id: String,
    #[serde(default = "default_protocol")]
    pub version: String,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    /// Essential platform packages stay enabled and shells refuse disable/remove.
    #[serde(default)]
    pub essential: bool,
    /// Relative `.wasm` / `.wat` path inside the package; `None` for kernel-native modules or meta-packages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm: Option<String>,
    /// Optional relative directory inside the package unpacked to `/assets` in the sandbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<String>,
    /// Interface URIs with SemVer satisfied by this implementation (`<interface_url>@<semver>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,
    /// Package or interface dependencies declared by this module or meta-package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<PackageDependency>,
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
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            version: PROTOCOL_VERSION.to_string(),
            protocol: PROTOCOL_VERSION.to_string(),
            essential: false,
            wasm: None,
            assets: None,
            provides: Vec::new(),
            dependencies: Vec::new(),
            requires: Vec::new(),
            emits: Vec::new(),
            listens: Vec::new(),
            permissions: BundlePermissions::default(),
            capabilities: Vec::new(),
        }
    }

    pub fn host(name: impl AsRef<str>) -> Self {
        Self::new(format!("host/{}", name.as_ref()))
    }

    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    pub fn with_wasm(mut self, wasm: impl Into<String>) -> Self {
        self.wasm = Some(wasm.into());
        self
    }

    pub fn with_assets(mut self, assets: impl Into<String>) -> Self {
        self.assets = Some(assets.into());
        self
    }

    pub fn with_provides(mut self, iface: impl Into<String>) -> Self {
        self.provides.push(iface.into());
        self
    }

    pub fn with_dependency(mut self, dep: PackageDependency) -> Self {
        self.dependencies.push(dep);
        self
    }

    pub fn with_require(mut self, channel: impl Into<String>) -> Self {
        let raw = channel.into();
        let resolved = if !self.id.is_empty() {
            resolve_channel(&raw, &self.id).unwrap_or(raw)
        } else {
            raw
        };
        self.requires.push(resolved);
        self
    }

    pub fn with_emit(mut self, pattern: impl Into<String>) -> Self {
        let raw = pattern.into();
        let resolved = if !valid_wit_interface(&raw) && !self.id.is_empty() {
            resolve_channel_pattern(&raw, &self.id).unwrap_or(raw)
        } else {
            raw
        };
        self.emits.push(resolved);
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
    pub fn with_listen(self, channel: impl Into<String>, role: ListenRole) -> Self {
        self.with_listen_spec(ListenSpec::new(channel, role))
    }

    /// Declare a full subscription spec including priority/before/after constraints.
    pub fn with_listen_spec(mut self, mut spec: ListenSpec) -> Self {
        if !self.id.is_empty() {
            spec.channel = resolve_channel(&spec.channel, &self.id).unwrap_or(spec.channel);
        }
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

    /// Whether this package is a zero-WASM meta-package (preset of dependencies).
    pub fn is_meta_package(&self) -> bool {
        self.wasm.is_none() && !self.dependencies.is_empty()
    }

    /// Parse all declared `provides` entries into structured `(interface, version)` pairs.
    pub fn provided_interfaces(&self) -> Vec<ProvidedInterface> {
        self.provides
            .iter()
            .filter_map(|raw| ProvidedInterface::parse(raw).ok())
            .collect()
    }

    /// Whether this module declares that it provides `interface_id` (without version).
    pub fn provides_interface(&self, interface_id: &str) -> bool {
        self.provided_interfaces()
            .iter()
            .any(|p| p.interface == interface_id)
    }

    /// Subscriptions requiring explicit user approval before mounting:
    ///
    /// - Any `override` subscription requires approval (replacing another handler).
    /// - Any `aspect` subscription outside `<origin>#ext/*` extension seams requires approval.
    /// - `<origin>#ext/*` extension seam aspects, `contributor`, `observer`, `projector`,
    ///   and `default` do not block installation.
    pub fn required_channel_approvals(&self) -> Vec<ChannelApproval> {
        let mut out = Vec::new();
        for spec in &self.listens {
            let needs = match spec.role {
                ListenRole::Override => true,
                ListenRole::Aspect => !is_ext_channel(&spec.channel),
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
    /// WIT interface entries (containing `/`, e.g. `ride:kernel/bus@0.4.0`)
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

    /// Parse and strictly validate a packaged `module.json` manifest.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let mut manifest: Self = serde_json::from_str(raw).map_err(|err| err.to_string())?;
        let canonical = CanonicalId::parse(&manifest.id)?;
        manifest.id = canonical.into_string();
        if manifest.protocol != PROTOCOL_VERSION {
            return Err(format!(
                "module `{}` targets kernel protocol `{}`, expected `{PROTOCOL_VERSION}`",
                manifest.id, manifest.protocol
            ));
        }
        if manifest.version.trim().is_empty() {
            return Err(format!("module `{}` has an empty version", manifest.id));
        }
        if manifest.wasm.is_none() && manifest.dependencies.is_empty() {
            return Err(format!(
                "package `{}` declares neither `wasm` nor `dependencies`",
                manifest.id
            ));
        }
        if let Some(wasm) = manifest.wasm.as_deref() {
            let trimmed = wasm.trim();
            if trimmed.is_empty() || !is_safe_manifest_rel(&trimmed.replace('\\', "/")) {
                return Err(format!(
                    "module `{}` has an unsafe wasm path `{wasm}`",
                    manifest.id
                ));
            }
        }
        if let Some(assets) = &manifest.assets {
            let normalized = assets.trim().replace('\\', "/");
            if !is_safe_manifest_rel(&normalized) {
                return Err(format!(
                    "module `{}` has an unsafe assets path `{assets}`",
                    manifest.id
                ));
            }
        }
        for provided in &manifest.provides {
            ProvidedInterface::parse(provided)?;
        }
        for dep in &manifest.dependencies {
            dep.validate()?;
        }
        for cap in &manifest.capabilities {
            if cap.trim().is_empty() || cap.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(format!(
                    "module `{}` has an invalid capability `{cap}`",
                    manifest.id
                ));
            }
        }
        for spec in &mut manifest.listens {
            spec.channel = resolve_channel(&spec.channel, &manifest.id).map_err(|err| {
                format!(
                    "module `{}` has an invalid listen channel `{}`: {err}",
                    manifest.id, spec.channel
                )
            })?;
        }
        for req in &mut manifest.requires {
            *req = resolve_channel(req, &manifest.id).map_err(|err| {
                format!(
                    "module `{}` has an invalid requires channel `{req}`: {err}",
                    manifest.id
                )
            })?;
        }
        for emit in &mut manifest.emits {
            if !valid_wit_interface(emit) {
                *emit = resolve_channel_pattern(emit, &manifest.id).map_err(|err| {
                    format!(
                        "module `{}` has an invalid emit declaration `{emit}`: {err}",
                        manifest.id
                    )
                })?;
            }
        }
        validate_module_patterns(&manifest)?;
        Ok(manifest)
    }
}

pub(crate) fn valid_channel_name(ch: &str) -> bool {
    parse_channel(ch).is_ok()
}

fn valid_module_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    CanonicalId::parse(trimmed).is_ok()
        || valid_host_module_id(trimmed)
        || parse_interface_target(trimmed).is_some()
}

pub(crate) fn validate_module_patterns(module: &ModuleManifest) -> Result<(), String> {
    for entry in &module.emits {
        if !valid_wit_interface(entry) && !valid_channel_pattern(entry) {
            return Err(format!(
                "module `{}` has an invalid emit declaration `{entry}`",
                module.id
            ));
        }
    }
    let mut seen_channels = std::collections::HashSet::new();
    for spec in &module.listens {
        if !valid_channel_name(&spec.channel) {
            return Err(format!(
                "module `{}` has an invalid listen channel `{}`",
                module.id, spec.channel
            ));
        }
        if !seen_channels.insert(spec.channel.as_str()) {
            return Err(format!(
                "module `{}` declares duplicate listen channel `{}`",
                module.id, spec.channel
            ));
        }
        if !module.id.starts_with("host/")
            && let Some(path) = spec.channel.strip_prefix(&format!("{KERNEL_ORIGIN}#"))
        {
            let allowed = match path {
                "ext/http" | "module/rpc" | "flush" => true,
                p if p.starts_with("link/") || p.starts_with("machine/") => {
                    matches!(spec.role, ListenRole::Projector | ListenRole::Observer)
                }
                _ => false,
            };
            if !allowed {
                return Err(format!(
                    "module `{}` cannot listen on reserved kernel channel `{}` as `{}`",
                    module.id,
                    spec.channel,
                    spec.role.as_str()
                ));
            }
        }
        for target in spec.before.iter().chain(spec.after.iter()) {
            if !valid_module_ref(target) {
                return Err(format!(
                    "module `{}` listen `{}` has invalid ordering target `{target}`",
                    module.id, spec.channel
                ));
            }
        }
    }
    for req in &module.requires {
        if !valid_channel_name(req) {
            return Err(format!(
                "module `{}` has an invalid requires channel `{req}`",
                module.id
            ));
        }
    }
    Ok(())
}

fn valid_channel_pattern(pattern: &str) -> bool {
    if let Some((origin, pat)) = pattern.split_once('#') {
        resolve_channel_pattern(pattern, origin).is_ok() && !pat.is_empty()
    } else {
        false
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

/// Where a module runs and what host directories/credentials it receives.
#[derive(Debug, Clone)]
pub struct BundleContext {
    pub module_id: String,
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
        module_id: impl Into<String>,
        sandbox_dir: impl Into<std::path::PathBuf>,
        permissions: BundlePermissions,
    ) -> Self {
        Self {
            module_id: module_id.into(),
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
            "id": "ghcr.io/sheason2019/net-only",
            "version": "0.1.0",
            "protocol": "0.4.0",
            "wasm": "net.wasm",
            "permissions": { "dangerous": ["host_net"] }
        }"#;
        let module = ModuleManifest::parse(raw).expect("valid module");
        let approved = &[DangerousPermission::HostFs, DangerousPermission::HostNet];
        assert_eq!(
            module.effective_permissions(approved).dangerous,
            vec![DangerousPermission::HostNet]
        );
    }

    #[test]
    fn meta_package_without_wasm_parses_when_dependencies_declared() {
        let raw = r#"{
            "id": "ghcr.io/sheason2019/ride-coding-agent",
            "version": "0.4.0",
            "protocol": "0.4.0",
            "dependencies": [
                { "interface": "ghcr.io/sheason2019/ride-api/agent", "version": "^0.1" }
            ]
        }"#;
        let manifest = ModuleManifest::parse(raw).expect("valid meta-package");
        assert!(manifest.is_meta_package());
        assert!(manifest.wasm.is_none());
    }

    #[test]
    fn manifest_rejects_unsafe_paths_bad_ids_and_empty_packages() {
        for bad in [
            serde_json::json!({ "id": "bare-name", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm" }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0" }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "../evil.wasm" }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "assets": "/abs/assets" }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "capabilities": [""] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "listens": [{ "channel": "bad/chan", "role": "default" }] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "requires": ["bad/req"] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "provides": ["not-an-iface@0.1.0"] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "listens": [{ "channel": "#ok", "role": "aspect", "before": ["bare"] }] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "listens": [{ "channel": "host/kernel#egress", "role": "default" }] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "listens": [{ "channel": "host/kernel#bundles", "role": "default" }] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "listens": [{ "channel": "host/kernel#link/up", "role": "default" }] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "emits": ["*"] }),
        ] {
            let raw = bad.to_string();
            assert!(
                ModuleManifest::parse(&raw).is_err(),
                "expected error for {raw}"
            );
        }
    }

    #[test]
    fn manifest_normalizes_relative_channels_and_allows_kernel_broadcast_projectors() {
        let raw = r##"{
            "id": "GHCR.IO/alice/custom",
            "version": "0.1.0",
            "protocol": "0.4.0",
            "wasm": "m.wasm",
            "emits": ["#*", "ghcr.io/sheason2019/ride-api/agent#ext/*"],
            "requires": ["#ready"],
            "listens": [
                { "channel": "#ready", "role": "default" },
                { "channel": "host/kernel#link/up", "role": "projector" },
                { "channel": "host/kernel#ext/http", "role": "default" }
            ]
        }"##;
        let m = ModuleManifest::parse(raw).expect("valid normalized manifest");
        assert_eq!(m.id, "ghcr.io/alice/custom");
        assert_eq!(
            m.emits,
            vec![
                "ghcr.io/alice/custom#*",
                "ghcr.io/sheason2019/ride-api/agent#ext/*"
            ]
        );
        assert_eq!(m.requires, vec!["ghcr.io/alice/custom#ready"]);
        assert_eq!(m.listens[0].channel, "ghcr.io/alice/custom#ready");
        assert!(m.allows_emit_channel("ghcr.io/alice/custom#anything"));
        assert!(!m.allows_emit_channel("ghcr.io/alice/custom-other#anything"));
    }

    #[test]
    fn cross_module_channel_approval_rules_match_policy() {
        let m = ModuleManifest::new("ghcr.io/alice/custom")
            .with_listen(
                "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest",
                ListenRole::Aspect,
            )
            .with_listen(
                "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute",
                ListenRole::Default,
            )
            .with_listen(
                "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog",
                ListenRole::Contributor,
            )
            .with_listen(
                "ghcr.io/sheason2019/ride-api/agent#event",
                ListenRole::Observer,
            )
            .with_listen(
                "ghcr.io/sheason2019/ride-api/provider#stream",
                ListenRole::Aspect,
            )
            .with_listen(
                "ghcr.io/sheason2019/ride-api/agent#ext/bash",
                ListenRole::Override,
            )
            .with_listen(
                "ghcr.io/sheason2019/ride-api/agent#make-instruction",
                ListenRole::Override,
            );

        assert_eq!(
            m.required_channel_approvals(),
            vec![
                ChannelApproval::new(
                    "ghcr.io/sheason2019/ride-api/provider#stream",
                    ListenRole::Aspect
                ),
                ChannelApproval::new(
                    "ghcr.io/sheason2019/ride-api/agent#ext/bash",
                    ListenRole::Override
                ),
                ChannelApproval::new(
                    "ghcr.io/sheason2019/ride-api/agent#make-instruction",
                    ListenRole::Override
                ),
            ]
        );
    }
}
