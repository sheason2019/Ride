//! The host-side `module.json` model (`protocol: "0.1.2"`): unified
//! `1 OCI Package = 1 Module` declaration of canonical identity, optional WASM/
//! assets, package dependencies, and unified origin-scoped permissions.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::foundation::{NodeRole, PROTOCOL_VERSION, default_protocol};
use crate::identity::{CanonicalId, KERNEL_ORIGIN, PackageDependency, is_wildcard_channel};
use crate::permissions::{ModulePermissions, PermissionGrants, effective_grants, grants_allow};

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
    /// Package dependencies declared by this module or meta-package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<PackageDependency>,
    /// Unified permissions declared by this module (`defines` + `uses`).
    #[serde(default)]
    pub permissions: ModulePermissions,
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
            dependencies: Vec::new(),
            permissions: ModulePermissions::default(),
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

    pub fn with_dependency(mut self, dep: PackageDependency) -> Self {
        self.dependencies.push(dep);
        self
    }

    /// Whether this package is a zero-WASM meta-package (preset of dependencies).
    pub fn is_meta_package(&self) -> bool {
        self.wasm.is_none() && !self.dependencies.is_empty()
    }

    /// Declare the unified permissions (`defines` / `uses`) for this module.
    pub fn with_permissions(mut self, permissions: ModulePermissions) -> Self {
        self.permissions = permissions;
        self
    }

    /// Computes effective grants for this module by intersecting declared `uses`
    /// with persisted `grants`.
    pub fn effective_grants(&self, grants: &PermissionGrants) -> PermissionGrants {
        effective_grants(&self.permissions, grants)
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
        for dep in &manifest.dependencies {
            dep.validate()?;
        }
        let mut seen_defs = HashSet::new();
        for def in &mut manifest.permissions.defines {
            let canonical_def = def.validate_for_owner(&manifest.id)?;
            if !seen_defs.insert(canonical_def.clone()) {
                return Err(format!(
                    "module `{}` declares duplicate permission definition `{canonical_def}`",
                    manifest.id
                ));
            }
        }
        let mut seen_uses = HashSet::new();
        for u in &mut manifest.permissions.uses {
            u.validate_and_normalize()?;
            if !seen_uses.insert(u.permission.clone()) {
                return Err(format!(
                    "module `{}` declares duplicate permission use `{}`",
                    manifest.id, u.permission
                ));
            }
        }
        Ok(manifest)
    }
}

fn is_public_live_channel(path: &str) -> bool {
    path == "live"
        || path.starts_with("live/")
        || path.ends_with("/live")
        || path.contains("/live/")
}

/// Channels that carry host/owner broadcast notifications only and must never
/// accept guest `gather` queries or expose gather queryables.
pub(crate) fn is_pub_only_channel(channel: &str) -> bool {
    let Some((origin, path)) = channel.split_once('#') else {
        return false;
    };
    if origin == KERNEL_ORIGIN {
        return matches!(path, "config/changed" | "state/changed") || path.starts_with("link/");
    }
    is_public_live_channel(path)
}

/// Whether guest module `caller` may subscribe to resolved `channel`.
///
/// - Own origin (`<caller>#*`): always allowed.
/// - Kernel origin (`host/kernel#*`): explicit allowlist (`flush`, `config/changed`,
///   `config/schema`, `state/changed`, non-wildcard `link/*`, and own `config/apply/<caller>`).
/// - Cross-origin extension points (`<other>#ext/*`): allowed when non-wildcard, with
///   `#ext/tool-execute/<id>` restricted to `<caller>`.
/// - Cross-origin public live broadcasts (`<other>#.../live` or `#.../live/...`): allowed
///   when non-wildcard.
/// - All other cross-origin subscriptions (private endpoints or wildcards): denied.
pub(crate) fn is_allowed_guest_subscribe(caller: &str, channel: &str) -> bool {
    let Some((origin, path)) = channel.split_once('#') else {
        return false;
    };
    if origin.is_empty() || path.is_empty() {
        return false;
    }
    if origin == caller {
        return true;
    }
    if origin == KERNEL_ORIGIN {
        return matches!(
            path,
            "flush" | "config/changed" | "config/schema" | "state/changed"
        ) || (!is_wildcard_channel(channel)
            && (path.starts_with("link/") || path == format!("config/apply/{caller}")));
    }
    if is_wildcard_channel(channel) {
        return false;
    }
    if let Some(target_id) = path.strip_prefix("ext/tool-execute/") {
        return target_id == caller;
    }
    path.starts_with("ext/") || is_public_live_channel(path)
}

/// Whether guest module `caller` may issue `bus::gather` on resolved `channel`.
///
/// - Own origin (`<caller>#*`) when non-wildcard and non-pub-only: allowed.
/// - Kernel origin (`host/kernel#*`): only `host/kernel#config/schema`.
/// - Cross-origin extension seams (`<other>#ext/*`) when non-wildcard and non-pub-only: allowed.
/// - All pub-only live broadcasts and kernel notifications: denied.
pub(crate) fn is_allowed_guest_gather(caller: &str, channel: &str) -> bool {
    let Some((origin, path)) = channel.split_once('#') else {
        return false;
    };
    if origin.is_empty() || path.is_empty() || is_wildcard_channel(channel) {
        return false;
    }
    if is_pub_only_channel(channel) {
        return false;
    }
    if origin == caller {
        return true;
    }
    if origin == KERNEL_ORIGIN {
        return path == "config/schema";
    }
    crate::identity::is_ext_channel(channel)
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
    let (Some((base_a, version_a)), Some((base_b, version_b))) =
        (a.split_once('@'), b.split_once('@'))
    else {
        return false;
    };
    if base_a != base_b {
        return false;
    }
    let (Ok(va), Ok(vb)) = (
        semver::Version::parse(version_a),
        semver::Version::parse(version_b),
    ) else {
        return false;
    };
    if va.major == 0 || vb.major == 0 {
        va.major == 0 && vb.major == 0 && va.minor == vb.minor
    } else {
        va.major == vb.major
    }
}

/// Where a module runs and what host directories/grants it receives.
#[derive(Debug, Clone)]
pub struct ModuleContext {
    pub module_id: String,
    pub role: NodeRole,
    pub sandbox_dir: std::path::PathBuf,
    pub assets_dir: Option<std::path::PathBuf>,
    pub grants: PermissionGrants,
    pub paths: crate::host::RidePaths,
}

impl ModuleContext {
    pub fn new(
        module_id: impl Into<String>,
        sandbox_dir: impl Into<std::path::PathBuf>,
        grants: PermissionGrants,
    ) -> Self {
        Self {
            module_id: module_id.into(),
            role: NodeRole::Central,
            sandbox_dir: sandbox_dir.into(),
            assets_dir: None,
            grants,
            paths: crate::host::RidePaths::default(),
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

    pub fn allows(&self, perm_id: &str) -> bool {
        grants_allow(&self.grants, perm_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::{ApprovalPolicy, PERM_HOST_ENV, PERM_HOST_FS, PermissionDecision};

    #[test]
    fn module_permissions_parse_defines_and_uses_and_intersect_with_grants() {
        let raw = r##"{
            "id": "ghcr.io/sheason2019/env-only",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "env.wasm",
            "permissions": {
                "defines": [
                    {
                        "name": "secrets/read",
                        "description": "Read env secrets",
                        "approval": "prompt",
                        "channels": ["#secrets/**"]
                    }
                ],
                "uses": ["host/kernel:env"]
            }
        }"##;
        let module = ModuleManifest::parse(raw).expect("valid module");
        assert_eq!(module.permissions.defines.len(), 1);
        assert_eq!(
            module.permissions.defines[0].approval,
            ApprovalPolicy::Prompt
        );
        let mut grants = PermissionGrants::new();
        grants.insert(PERM_HOST_FS.into(), PermissionDecision::Allow);
        grants.insert(PERM_HOST_ENV.into(), PermissionDecision::Allow);
        let effective = module.effective_grants(&grants);
        assert!(grants_allow(&effective, PERM_HOST_ENV));
        assert!(!grants_allow(&effective, PERM_HOST_FS));
    }

    #[test]
    fn manifest_rejects_foreign_channels_and_invalid_permissions() {
        for bad in [
            serde_json::json!({
                "id": "local/m",
                "version": "0.4.0",
                "protocol": "0.1.2",
                "wasm": "m.wasm",
                "permissions": {
                    "defines": [{ "name": "a", "channels": ["local/other#secret"] }]
                }
            }),
            serde_json::json!({
                "id": "local/m",
                "version": "0.4.0",
                "protocol": "0.1.2",
                "wasm": "m.wasm",
                "permissions": {
                    "defines": [{ "name": "host/kernel:fs" }]
                }
            }),
            serde_json::json!({
                "id": "local/m",
                "version": "0.4.0",
                "protocol": "0.1.2",
                "wasm": "m.wasm",
                "permissions": {
                    "uses": ["not-a-perm"]
                }
            }),
        ] {
            let raw = bad.to_string();
            assert!(
                ModuleManifest::parse(&raw).is_err(),
                "expected error for {raw}"
            );
        }
    }

    #[test]
    fn meta_package_without_wasm_parses_when_dependencies_declared() {
        let raw = r#"{
            "id": "ghcr.io/sheason2019/ride-coding-agent",
            "version": "0.4.0",
            "protocol": "0.1.2",
            "dependencies": [
                { "package": "ghcr.io/sheason2019/ride-std-agent", "version": "^0.1" }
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
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.1.2", "wasm": "m.wasm", "permissions": { "uses": ["invalid-no-colon"] } }),
            serde_json::json!({ "id": "local/m", "version": "0.4.0", "protocol": "0.1.2", "wasm": "m.wasm", "dependencies": [{ "package": "not-a-pkg", "version": "0.1.0" }] }),
        ] {
            let raw = bad.to_string();
            assert!(
                ModuleManifest::parse(&raw).is_err(),
                "expected error for {raw}"
            );
        }
    }

    #[test]
    fn guest_subscribe_policy_enforces_origin_ownership_and_kernel_boundaries() {
        let caller = "ghcr.io/alice/custom";
        for allowed in [
            "ghcr.io/alice/custom#ready",
            "ghcr.io/alice/custom#sub/*",
            "ghcr.io/alice/custom#**",
            "host/kernel#flush",
            "host/kernel#config/changed",
            "host/kernel#config/schema",
            "host/kernel#state/changed",
            "host/kernel#link/up",
            "host/kernel#config/apply/ghcr.io/alice/custom",
            "ghcr.io/sheason2019/ride-std-agent#ext/tool-catalog",
            "ghcr.io/sheason2019/ride-std-agent#ext/tool-execute/ghcr.io/alice/custom",
            "ghcr.io/sheason2019/ride-std-agent#agents/live",
            "ghcr.io/sheason2019/ride-std-provider#models/live",
            "ghcr.io/sheason2019/ride-std-agent#events/live/agent-1",
            "host/tauri#ext/entries",
        ] {
            assert!(
                is_allowed_guest_subscribe(caller, allowed),
                "expected allowed: {allowed}"
            );
        }
        for denied in [
            "",
            "no-hash",
            "host/kernel#module/rpc",
            "host/kernel#ext/http",
            "host/kernel#modules",
            "host/kernel#modules/install",
            "host/kernel#permissions",
            "host/kernel#permissions/pending",
            "host/kernel#*",
            "host/kernel#link/*",
            "host/kernel#config/apply/ghcr.io/bob/victim",
            "host/kernel#machine/*",
            "host/kernel#machines/*",
            "ghcr.io/sheason2019/ride-std-agent#api",
            "ghcr.io/sheason2019/ride-std-agent#**",
            "ghcr.io/sheason2019/ride-std-agent#ext/*",
            "ghcr.io/sheason2019/ride-std-agent#ext/tool-execute/ghcr.io/bob/victim",
            "ghcr.io/sheason2019/ride-std-provider#providers",
            "ghcr.io/sheason2019/ride-std-provider#stream",
            "ghcr.io/sheason2019/ride-std-ext-dispatch#execute",
            "ghcr.io/sheason2019/ride-std-agent#events/live/*",
        ] {
            assert!(
                !is_allowed_guest_subscribe(caller, denied),
                "expected denied: {denied}"
            );
        }
    }

    #[test]
    fn guest_gather_policy_blocks_pub_only_and_kernel_notifications() {
        let caller = "ghcr.io/alice/custom";
        for allowed in [
            "ghcr.io/alice/custom#query",
            "host/kernel#config/schema",
            "ghcr.io/sheason2019/ride-std-peer#ext/paste",
            "host/tauri#ext/entries",
        ] {
            assert!(
                is_allowed_guest_gather(caller, allowed),
                "expected gather allowed: {allowed}"
            );
        }
        for denied in [
            "",
            "host/kernel#config/changed",
            "host/kernel#state/changed",
            "host/kernel#link/up",
            "host/kernel#flush",
            "host/kernel#modules",
            "ghcr.io/sheason2019/ride-std-provider#models/live",
            "ghcr.io/sheason2019/ride-std-agent#events/live",
            "ghcr.io/sheason2019/ride-std-agent#events/live/agent-1",
            "ghcr.io/alice/custom#events/live",
            "ghcr.io/sheason2019/ride-std-agent#api",
            "ghcr.io/sheason2019/ride-std-agent#ext/*",
        ] {
            assert!(
                !is_allowed_guest_gather(caller, denied),
                "expected gather denied: {denied}"
            );
        }
    }
}
