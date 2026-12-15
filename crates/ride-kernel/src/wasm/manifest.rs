//! The host-side `bundle.json` model (`protocol: "0.2.0"`): minimal,
//! shell-agnostic declaration of each isomorphic module's identity, assets,
//! event allowlists, dangerous permissions, and capabilities.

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

/// Deterministic onion execution phase: `intercept` -> `extension` -> `core`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModulePhase {
    Intercept,
    #[default]
    Extension,
    Core,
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
    #[serde(default)]
    pub phase: ModulePhase,
    /// Relative `.wasm` / `.wat` path inside the bundle; `None` only for kernel-native modules.
    #[serde(default)]
    pub wasm: Option<String>,
    /// Optional relative directory inside the bundle unpacked to `/assets` in the sandbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<String>,
    /// Outbound channels or WIT interfaces this module is permitted to emit/import.
    #[serde(default)]
    pub emits: Vec<String>,
    /// Bus channels this module is permitted to call `subscribe()` on at runtime.
    #[serde(default)]
    pub listens: Vec<String>,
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
            phase: ModulePhase::Extension,
            wasm: None,
            assets: None,
            emits: Vec::new(),
            listens: Vec::new(),
            permissions: BundlePermissions::default(),
            capabilities: Vec::new(),
        }
    }

    pub fn with_phase(mut self, phase: ModulePhase) -> Self {
        self.phase = phase;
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

    /// Declare one network channel this module may subscribe to.
    pub fn with_listen(mut self, channel: impl Into<String>) -> Self {
        self.listens.push(channel.into());
        self
    }

    /// Whether `listens` permits subscribing to `channel`.
    pub fn allows_listen_channel(&self, channel: &str) -> bool {
        !channel.is_empty() && self.listens.iter().any(|pattern| pattern == channel)
    }

    /// Whether `emits` permits emitting a bus message onto `channel`.
    /// WIT interface entries (containing `/`, e.g. `ride:kernel/bus@0.2.0`)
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

pub(crate) fn validate_module_patterns(module: &ModuleManifest) -> Result<(), String> {
    for entry in &module.emits {
        if !valid_wit_interface(entry) && !valid_channel_pattern(entry) {
            return Err(format!(
                "module `{}` has an invalid emit declaration `{entry}`",
                module.name
            ));
        }
    }
    for ch in &module.listens {
        if ch.is_empty()
            || ch.contains('/')
            || ch.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(format!(
                "module `{}` has an invalid listen channel `{ch}`",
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
            "protocol": "0.2.0",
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
            serde_json::json!({ "name": "m", "wasm": "m.wasm", "listens": ["bad/chan"] }),
        ] {
            let raw = serde_json::json!({
                "name": "bad",
                "version": "0.2.0",
                "protocol": "0.2.0",
                "modules": [bad]
            })
            .to_string();
            assert!(
                BundleManifest::parse(&raw).is_err(),
                "expected error for {raw}"
            );
        }
    }
}
