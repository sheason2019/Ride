//! The host-side `module.json` model (`protocol: "0.1.2"`): unified
//! `1 OCI Package = 1 Module` declaration of canonical identity, optional WASM/
//! assets, provided interface tags, package dependencies, dangerous OS
//! permissions, and shell capabilities.

use serde::{Deserialize, Serialize};

use crate::bundle::{
    CanonicalId, KERNEL_ORIGIN, PackageDependency, ProvidedInterface, is_wildcard_channel,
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
        Ok(manifest)
    }
}

/// Whether a guest WASM module may subscribe to `channel`.
/// Blocks kernel control-plane channels (`egress`, `bundles`, `bundle/publish`,
/// `modules`, `module/stream`, `module/retired`, and any `host/kernel#*` wildcard).
pub(crate) fn is_allowed_guest_subscribe(channel: &str) -> bool {
    let Some(path) = channel.strip_prefix(&format!("{KERNEL_ORIGIN}#")) else {
        return !channel.is_empty();
    };
    matches!(path, "ext/http" | "module/rpc" | "flush")
        || (!is_wildcard_channel(channel)
            && (path.starts_with("link/") || path.starts_with("machine/")))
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
            "protocol": "0.1.2",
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
            "protocol": "0.1.2",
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
            serde_json::json!({ "id": "bare-name", "version": "0.4.0", "protocol": "0.1.2", "wasm": "m.wasm" }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.1.2" }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.1.2", "wasm": "../evil.wasm" }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.1.2", "wasm": "m.wasm", "assets": "/abs/assets" }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.1.2", "wasm": "m.wasm", "capabilities": [""] }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.1.2", "wasm": "m.wasm", "provides": ["not-an-iface@0.1.0"] }),
        ] {
            let raw = bad.to_string();
            assert!(
                ModuleManifest::parse(&raw).is_err(),
                "expected error for {raw}"
            );
        }
    }

    #[test]
    fn guest_subscribe_policy_protects_kernel_control_plane() {
        for allowed in [
            "ghcr.io/alice/custom#ready",
            "ghcr.io/alice/custom#sub/*",
            "host/kernel#ext/http",
            "host/kernel#module/rpc",
            "host/kernel#flush",
            "host/kernel#link/up",
            "host/kernel#machine/join",
        ] {
            assert!(
                is_allowed_guest_subscribe(allowed),
                "expected allowed: {allowed}"
            );
        }
        for denied in [
            "",
            "host/kernel#egress",
            "host/kernel#bundles",
            "host/kernel#bundle/publish",
            "host/kernel#modules",
            "host/kernel#module/stream",
            "host/kernel#module/retired",
            "host/kernel#service/changed",
            "host/kernel#*",
            "host/kernel#link/*",
            "host/kernel#machine/*",
        ] {
            assert!(
                !is_allowed_guest_subscribe(denied),
                "expected denied: {denied}"
            );
        }
    }
}
