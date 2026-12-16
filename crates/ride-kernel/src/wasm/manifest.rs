//! The host-side `module.json` model (`protocol: "0.4.0"`): unified
//! `1 OCI Package = 1 Module` declaration of canonical identity, optional WASM/
//! assets, provided WIT/bus interfaces, package dependencies, event allowlists,
//! per-subscription visibility/order constraints, startup dependencies (`requires`),
//! dangerous permissions, and capabilities.

use serde::{Deserialize, Deserializer, Serialize};

use crate::bundle::{
    CanonicalId, KERNEL_ORIGIN, PackageDependency, ProvidedInterface, channel_origin,
    channel_pattern_matches, is_ext_channel, is_wildcard_channel, parse_channel,
    parse_channel_pattern, parse_interface_target, resolve_channel, resolve_listen_channel,
    same_publisher, valid_host_module_id,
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

/// Listener-declared access policy for a bus subscription.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ChannelVisibility {
    /// Only the owning listener module itself and host-native callers may invoke it.
    #[default]
    Private,
    /// Cross-module callers require explicit user approval (`ChannelApproval`).
    Protect,
    /// Any mounted module may invoke this listener on the channel.
    Public,
}

impl ChannelVisibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Protect => "protect",
            Self::Public => "public",
        }
    }
}

fn is_private(vis: &ChannelVisibility) -> bool {
    *vis == ChannelVisibility::Private
}

fn is_zero(priority: &i32) -> bool {
    *priority == 0
}

/// Declarative per-channel subscription inside `module.json` `listens`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ListenSpec {
    pub channel: String,
    #[serde(default, skip_serializing_if = "is_private")]
    pub visibility: ChannelVisibility,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub priority: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
}

impl ListenSpec {
    pub fn new(channel: impl Into<String>, visibility: ChannelVisibility) -> Self {
        Self {
            channel: channel.into(),
            visibility,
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

#[derive(Deserialize)]
#[serde(untagged)]
enum ListenSpecInput {
    Uri(String),
    Spec(ListenSpec),
}

fn deserialize_listens<'de, D>(deserializer: D) -> Result<Vec<ListenSpec>, D::Error>
where
    D: Deserializer<'de>,
{
    let items = Vec::<ListenSpecInput>::deserialize(deserializer)?;
    Ok(items
        .into_iter()
        .map(|item| match item {
            ListenSpecInput::Uri(channel) => ListenSpec::new(channel, ChannelVisibility::Private),
            ListenSpecInput::Spec(spec) => spec,
        })
        .collect())
}

/// Explicit user approval record granting access to a `protect`ed channel or
/// allowing a cross-publisher listener on a non-`#ext/*` channel.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChannelApproval(pub String);

impl ChannelApproval {
    pub fn new(channel: impl Into<String>) -> Self {
        Self(channel.into())
    }

    pub fn parse_spec(raw: &str) -> Result<Self, String> {
        let canonical = parse_channel_pattern(raw)
            .map_err(|err| format!("invalid channel approval `{raw}`: {err}"))?;
        Ok(Self(canonical))
    }

    pub fn format_spec(&self) -> String {
        self.0.clone()
    }

    pub fn matches(&self, channel: &str) -> bool {
        channel_pattern_matches(&self.0, channel)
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
    /// Bus channels and visibility policies this module is permitted to `subscribe()` on.
    #[serde(default, deserialize_with = "deserialize_listens")]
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

    /// Declare one network channel and visibility this module may subscribe to.
    pub fn with_listen(self, channel: impl Into<String>, visibility: ChannelVisibility) -> Self {
        self.with_listen_spec(ListenSpec::new(channel, visibility))
    }

    /// Declare a full subscription spec including priority/before/after constraints.
    pub fn with_listen_spec(mut self, mut spec: ListenSpec) -> Self {
        if !self.id.is_empty() {
            spec.channel = resolve_listen_channel(&spec.channel, &self.id).unwrap_or(spec.channel);
        }
        self.listens.push(spec);
        self
    }

    /// Whether this module owns `origin` (matching its own ID, a host module,
    /// or providing `origin` under the same OCI publisher).
    pub fn owns_channel_origin(&self, origin: &str) -> bool {
        self.id == origin
            || self.id.starts_with("host/")
            || (self.provides_interface(origin) && same_publisher(&self.id, origin))
    }

    pub fn listen_spec(&self, channel: &str) -> Option<&ListenSpec> {
        self.listens.iter().find(|spec| spec.channel == channel)
    }

    /// Whether listening on `channel` requires explicit install-time user approval
    /// (cross-publisher subscriptions outside `#ext/*` and `host/kernel#*`).
    pub fn requires_listen_approval(&self, channel: &str) -> bool {
        let Some(origin) = channel_origin(channel) else {
            return false;
        };
        !(self.owns_channel_origin(origin)
            || origin == KERNEL_ORIGIN
            || same_publisher(&self.id, origin)
            || is_ext_channel(channel))
    }

    /// Whether this module may subscribe to `channel` at runtime.
    pub fn can_subscribe(&self, channel: &str) -> bool {
        !channel.is_empty()
            && (self.id.starts_with("host/") || !is_reserved_kernel_channel(channel))
            && (!self.requires_listen_approval(channel) || self.listen_spec(channel).is_some())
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

    /// Subscriptions requiring explicit user approval before mounting:
    ///
    /// - Listening to own origin, same-publisher channels, `host/kernel#*`, or
    ///   `<origin>#ext/*` extension seams requires no approval.
    /// - Cross-publisher subscriptions outside `#ext/*` require user approval.
    pub fn required_channel_approvals(&self) -> Vec<ChannelApproval> {
        self.listens
            .iter()
            .filter(|spec| self.requires_listen_approval(&spec.channel))
            .map(|spec| ChannelApproval::new(spec.channel.clone()))
            .collect()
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
            spec.channel = resolve_listen_channel(&spec.channel, &manifest.id).map_err(|err| {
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

fn is_reserved_kernel_channel(channel: &str) -> bool {
    let Some(path) = channel.strip_prefix(&format!("{KERNEL_ORIGIN}#")) else {
        return false;
    };
    !(matches!(
        path,
        "ext/http" | "module/rpc" | "flush" | "service/changed"
    ) || (!is_wildcard_channel(channel)
        && (path.starts_with("link/") || path.starts_with("machine/"))))
}

pub(crate) fn validate_module_patterns(module: &ModuleManifest) -> Result<(), String> {
    let mut seen_channels = std::collections::HashSet::new();
    for spec in &module.listens {
        if resolve_listen_channel(&spec.channel, &module.id).is_err() {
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
        if !module.id.starts_with("host/") && is_reserved_kernel_channel(&spec.channel) {
            return Err(format!(
                "module `{}` cannot listen on reserved kernel channel `{}`",
                module.id, spec.channel
            ));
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
    pub approved_channels: Vec<ChannelApproval>,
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
            approved_channels: Vec::new(),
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

    pub fn with_approved_channels(mut self, channels: Vec<ChannelApproval>) -> Self {
        self.approved_channels = channels;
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
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "listens": [{ "channel": "bad/chan" }] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "requires": ["bad/req"] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "provides": ["not-an-iface@0.1.0"] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "listens": [{ "channel": "#ok", "before": ["bare"] }] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "listens": ["host/kernel#egress"] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "listens": ["host/kernel#bundles"] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.4.0", "wasm": "m.wasm", "listens": ["host/kernel#link/*"] }),
        ] {
            let raw = bad.to_string();
            assert!(
                ModuleManifest::parse(&raw).is_err(),
                "expected error for {raw}"
            );
        }
    }

    #[test]
    fn manifest_normalizes_relative_channels_and_allows_kernel_broadcast_listeners() {
        let raw = r##"{
            "id": "GHCR.IO/alice/custom",
            "version": "0.1.0",
            "protocol": "0.4.0",
            "wasm": "m.wasm",
            "requires": ["#ready"],
            "listens": [
                "#ready",
                { "channel": "#svc", "visibility": "public" },
                { "channel": "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self", "visibility": "protect" },
                "host/kernel#link/up",
                "host/kernel#ext/http"
            ]
        }"##;
        let m = ModuleManifest::parse(raw).expect("valid normalized manifest");
        assert_eq!(m.id, "ghcr.io/alice/custom");
        assert_eq!(m.requires, vec!["ghcr.io/alice/custom#ready"]);
        assert_eq!(m.listens[0].channel, "ghcr.io/alice/custom#ready");
        assert_eq!(m.listens[0].visibility, ChannelVisibility::Private);
        assert_eq!(m.listens[1].visibility, ChannelVisibility::Public);
        assert_eq!(
            m.listens[2].channel,
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/ghcr.io/alice/custom"
        );
        assert_eq!(m.listens[2].visibility, ChannelVisibility::Protect);
        let parsed = ChannelApproval::parse_spec("GHCR.IO/sheason2019/ride-api/provider#stream/*")
            .expect("valid approval spec");
        assert_eq!(
            parsed.format_spec(),
            "ghcr.io/sheason2019/ride-api/provider#stream/*"
        );
        assert!(parsed.matches("ghcr.io/sheason2019/ride-api/provider#stream/chat"));
    }

    #[test]
    fn cross_module_channel_approval_rules_match_policy() {
        let m = ModuleManifest::new("ghcr.io/alice/custom")
            .with_listen(
                "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest",
                ChannelVisibility::Public,
            )
            .with_listen(
                "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self",
                ChannelVisibility::Public,
            )
            .with_listen(
                "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog",
                ChannelVisibility::Public,
            )
            .with_listen(
                "ghcr.io/sheason2019/ride-api/provider#stream",
                ChannelVisibility::Public,
            )
            .with_listen(
                "ghcr.io/sheason2019/ride-api/agent#make-instruction",
                ChannelVisibility::Public,
            );

        assert_eq!(
            m.required_channel_approvals(),
            vec![
                ChannelApproval::new("ghcr.io/sheason2019/ride-api/provider#stream"),
                ChannelApproval::new("ghcr.io/sheason2019/ride-api/agent#make-instruction"),
            ]
        );
    }
}
