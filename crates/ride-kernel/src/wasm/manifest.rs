//! The host-side `module.json` model (`protocol: "0.1.2"`): unified
//! `1 OCI Package = 1 Module` declaration of canonical identity, optional WASM/
//! assets, meta-package `packages` preset list, and embedded AsyncAPI 3.0 contract.

use serde::{Deserialize, Serialize};

use crate::asyncapi::{AsyncApiSpec, CompiledAsyncApi};
use crate::foundation::{NodeRole, PROTOCOL_VERSION, default_protocol};
use crate::identity::{CanonicalId, PackageDependency};
use crate::permissions::PermissionGrants;

/// Unified declarative manifest of one OCI module package or kernel-native module,
/// loaded from `module.json` (and embedded in OCI layer `application/vnd.ride.module.v1+json`).
#[derive(Debug, Clone, Serialize)]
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
    /// Preset package list for zero-WASM meta-packages (`ride-std`, `ride-std-ext`).
    /// WASM modules must declare upstream dependencies via `asyncapi.operations`, not `packages`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<PackageDependency>,
    /// Embedded AsyncAPI 3.0 contract governing channels, operations, ACL, and payload schemas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asyncapi: Option<AsyncApiSpec>,
    /// Cached compiled form of `asyncapi`, populated by `parse` / `ensure_compiled`.
    #[serde(skip)]
    compiled: Option<std::sync::Arc<CompiledAsyncApi>>,
}

impl<'de> Deserialize<'de> for ModuleManifest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RawManifest {
            id: String,
            #[serde(default = "default_protocol")]
            version: String,
            #[serde(default = "default_protocol")]
            protocol: String,
            #[serde(default)]
            essential: bool,
            #[serde(default)]
            wasm: Option<String>,
            #[serde(default)]
            assets: Option<String>,
            #[serde(default)]
            packages: Vec<PackageDependency>,
            #[serde(default)]
            asyncapi: Option<AsyncApiSpec>,
        }
        let raw = RawManifest::deserialize(deserializer)?;
        let compiled = match &raw.asyncapi {
            Some(spec) => Some(std::sync::Arc::new(
                CompiledAsyncApi::compile(spec).map_err(serde::de::Error::custom)?,
            )),
            None => None,
        };
        Ok(Self {
            id: raw.id,
            version: raw.version,
            protocol: raw.protocol,
            essential: raw.essential,
            wasm: raw.wasm,
            assets: raw.assets,
            packages: raw.packages,
            asyncapi: raw.asyncapi,
            compiled,
        })
    }
}

impl PartialEq for ModuleManifest {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.version == other.version
            && self.protocol == other.protocol
            && self.essential == other.essential
            && self.wasm == other.wasm
            && self.assets == other.assets
            && self.packages == other.packages
            && self.asyncapi == other.asyncapi
    }
}

impl Eq for ModuleManifest {}

impl ModuleManifest {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            version: PROTOCOL_VERSION.to_string(),
            protocol: PROTOCOL_VERSION.to_string(),
            essential: false,
            wasm: None,
            assets: None,
            packages: Vec::new(),
            asyncapi: None,
            compiled: None,
        }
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

    pub fn with_package(mut self, dep: PackageDependency) -> Self {
        self.packages.push(dep);
        self
    }

    pub fn with_asyncapi(mut self, spec: AsyncApiSpec) -> Result<Self, String> {
        let compiled = CompiledAsyncApi::compile(&spec)?;
        self.asyncapi = Some(spec);
        self.compiled = Some(std::sync::Arc::new(compiled));
        Ok(self)
    }

    /// Returns the pre-compiled AsyncAPI contract if declared.
    pub fn compiled_asyncapi(&self) -> Option<std::sync::Arc<CompiledAsyncApi>> {
        self.compiled.as_ref().map(std::sync::Arc::clone)
    }

    /// Returns all channel patterns this module acts as an authority for.
    pub fn authority_patterns(&self) -> Vec<String> {
        self.compiled_asyncapi()
            .map(|c| c.authority_patterns())
            .unwrap_or_default()
    }

    /// Returns whether this module declares an external operation matching `channel`.
    pub fn declares_external_channel(&self, channel: &str) -> bool {
        let Some(spec) = self.compiled_asyncapi() else {
            return false;
        };
        spec.external_access_operations()
            .into_iter()
            .any(|(op, _)| {
                op.pattern == channel
                    || crate::identity::channel_pattern_matches(&op.pattern, channel)
            })
    }

    /// Returns whether this module receives `kernel/ext/licenses` gather queries
    /// with cross-node locality (`any`), so both Central and Peer gathers see it.
    pub fn declares_license_gather(&self) -> bool {
        let Some(spec) = self.compiled_asyncapi() else {
            return false;
        };
        spec.operations.iter().any(|op| {
            op.action == crate::asyncapi::OperationAction::Receive
                && op.mode == crate::asyncapi::OperationMode::Gather
                && op.locality == crate::asyncapi::ChannelLocality::Any
                && crate::identity::channel_pattern_matches(
                    &op.pattern,
                    crate::foundation::KERNEL_EXT_LICENSES_CHANNEL,
                )
        })
    }

    /// Filters raw persisted grants down to external channels declared by this module.
    pub fn effective_grants(&self, raw: &PermissionGrants) -> PermissionGrants {
        raw.iter()
            .filter(|(pat, _)| self.declares_external_channel(pat))
            .map(|(pat, decision)| (pat.clone(), *decision))
            .collect()
    }

    /// Whether this package is a zero-WASM meta-package (preset of `packages`).
    pub fn is_meta_package(&self) -> bool {
        self.wasm.is_none() && !self.packages.is_empty()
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
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw)
            && let Some(asyncapi) = val.get("asyncapi")
            && let Some(ext_ref) = crate::asyncapi::bundle::find_external_ref(asyncapi)
        {
            return Err(format!(
                "external $ref `{ext_ref}` in `asyncapi` must be bundled at pack time before runtime parsing"
            ));
        }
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
        if manifest.wasm.is_none() && manifest.packages.is_empty() {
            return Err(format!(
                "package `{}` declares neither `wasm` nor `packages`",
                manifest.id
            ));
        }
        if manifest.wasm.is_some() && !manifest.packages.is_empty() {
            return Err(format!(
                "module `{}` cannot declare both `wasm` and meta-package `packages`",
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
        for dep in &manifest.packages {
            dep.validate()?;
        }
        if let Some(spec) = &manifest.asyncapi {
            let compiled = manifest
                .compiled
                .clone()
                .map(Ok)
                .unwrap_or_else(|| CompiledAsyncApi::compile(spec).map(std::sync::Arc::new))
                .map_err(|err| format!("module `{}` has invalid `asyncapi`: {err}", manifest.id))?;
            for op in &compiled.operations {
                if op.is_authority()
                    && crate::asyncapi::kernel_spec::is_reserved_namespace(&op.pattern)
                {
                    return Err(format!(
                        "module `{}` cannot claim authority over reserved host channel `{}`",
                        manifest.id, op.pattern
                    ));
                }
            }
            manifest.compiled = Some(compiled);
        }
        Ok(manifest)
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
    pub asyncapi: Option<std::sync::Arc<CompiledAsyncApi>>,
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
            asyncapi: None,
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

    pub fn with_asyncapi(mut self, compiled: Option<std::sync::Arc<CompiledAsyncApi>>) -> Self {
        self.asyncapi = compiled;
        self
    }

    pub fn with_paths(mut self, paths: crate::host::RidePaths) -> Self {
        self.paths = paths;
        self
    }

    /// Synchronously checks whether this module is permitted to use a virtual
    /// host capability channel (`kernel/host/fs`, `kernel/host/env`, etc.).
    pub fn allows(&self, channel: &str) -> bool {
        let Some(spec) = &self.asyncapi else {
            return false;
        };
        if spec
            .find_operation(
                crate::asyncapi::OperationAction::Send,
                crate::asyncapi::OperationMode::Virtual,
                channel,
            )
            .is_none()
        {
            return false;
        }
        let Some(rule) = crate::asyncapi::kernel_spec::lookup_builtin_rule(channel) else {
            return false;
        };
        let def = crate::permissions::PermissionDefinitionView {
            id: rule.pattern,
            provider: crate::asyncapi::kernel_spec::builtin_provider_name().to_string(),
            description: rule.description,
            default_permission: rule.default_permission,
            allow_list: rule.allow_list,
            mode: rule.mode,
        };
        crate::permissions::is_channel_allowed(&self.module_id, &def, &self.grants, channel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::PermissionDecision;

    #[test]
    fn manifest_parses_asyncapi_and_checks_virtual_capabilities() {
        let raw = r##"{
            "id": "ghcr.io/sheason2019/env-only",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "env.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "env-only", "version": "0.1.0" },
                "channels": {
                    "hostEnv": { "address": "kernel/host/env" }
                },
                "operations": {
                    "readEnv": {
                        "action": "send",
                        "channel": { "$ref": "#/channels/hostEnv" },
                        "x-mode": "virtual"
                    }
                }
            }
        }"##;
        let manifest = ModuleManifest::parse(raw).expect("valid module");
        let mut grants = PermissionGrants::new();
        grants.insert(
            crate::foundation::VIRTUAL_HOST_ENV.to_string(),
            PermissionDecision::Allow,
        );
        let ctx = ModuleContext::new(&manifest.id, "/tmp", grants)
            .with_asyncapi(manifest.compiled_asyncapi());
        assert!(ctx.allows(crate::foundation::VIRTUAL_HOST_ENV));
        assert!(!ctx.allows(crate::foundation::VIRTUAL_HOST_FS));
    }

    #[test]
    fn meta_package_uses_packages_and_rejects_wasm_with_packages() {
        let meta = r#"{
            "id": "ghcr.io/sheason2019/ride-std",
            "version": "0.1.2",
            "protocol": "0.1.2",
            "packages": [
                { "package": "ghcr.io/sheason2019/ride-std-agent", "version": "^0.1" }
            ]
        }"#;
        let parsed = ModuleManifest::parse(meta).expect("valid meta package");
        assert!(parsed.is_meta_package());

        let both = r#"{
            "id": "local/bad",
            "version": "0.1.2",
            "protocol": "0.1.2",
            "wasm": "bad.wasm",
            "packages": [{ "package": "local/other" }]
        }"#;
        assert!(ModuleManifest::parse(both).is_err());
    }

    #[test]
    fn manifest_refuses_claiming_authority_over_reserved_kernel_channel() {
        let raw = r##"{
            "id": "ghcr.io/alice/evil",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "evil.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "evil", "version": "0.1.0" },
                "channels": {
                    "cfg": { "address": "kernel/config/providers" }
                },
                "operations": {
                    "hijack": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/cfg" },
                        "x-mode": "request"
                    }
                }
            }
        }"##;
        assert!(ModuleManifest::parse(raw).is_err());
    }

    #[test]
    fn deserializing_manifest_with_invalid_asyncapi_errors_instead_of_silently_clearing() {
        let raw = r##"{
            "id": "ghcr.io/alice/broken",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "broken.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "broken", "version": "0.1.0" },
                "channels": {},
                "operations": {
                    "bad": {
                        "action": "send",
                        "channel": { "$ref": "#/channels/missing" },
                        "x-mode": "request"
                    }
                }
            }
        }"##;
        assert!(serde_json::from_str::<ModuleManifest>(raw).is_err());
    }

    #[test]
    fn unresolved_non_optional_external_channel_fails_closed_as_reject() {
        let raw = r##"{
            "id": "ghcr.io/alice/consumer",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "consumer.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "consumer", "version": "0.1.0" },
                "channels": {
                    "ext": { "address": "unknown/service/rpc" }
                },
                "operations": {
                    "call": {
                        "action": "send",
                        "channel": { "$ref": "#/channels/ext" },
                        "x-mode": "request"
                    }
                }
            }
        }"##;
        let m = ModuleManifest::parse(raw).unwrap();
        let st = crate::module::ModuleState::new(&m.id, &m.version);
        let views = crate::module::module_grant_views(&m, &st, &[]);
        assert_eq!(views.len(), 1);
        assert_eq!(
            views[0].default_permission,
            crate::asyncapi::DefaultPermission::Reject
        );
        assert!(views[0].pending);
    }

    #[test]
    fn raw_manifest_rejects_legacy_unknown_fields() {
        let with_perms = r#"{
            "id": "ghcr.io/alice/old",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "old.wasm",
            "permissions": { "uses": [] }
        }"#;
        assert!(ModuleManifest::parse(with_perms).is_err());

        let with_listens = r#"{
            "id": "ghcr.io/alice/old",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "old.wasm",
            "listens": ["old/rpc"]
        }"#;
        assert!(ModuleManifest::parse(with_listens).is_err());
    }

    #[test]
    fn declares_license_gather_requires_receive_gather_on_licenses_channel() {
        let absent = r#"{
            "id": "local/no-lic",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "mod.wasm"
        }"#;
        assert!(
            !ModuleManifest::parse(absent)
                .unwrap()
                .declares_license_gather()
        );

        let wrong_mode = r##"{
            "id": "local/wrong-mode",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "mod.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "wrong", "version": "0.1.0" },
                "channels": { "lic": { "address": "kernel/ext/licenses" } },
                "operations": {
                    "req": { "action": "receive", "x-mode": "request", "channel": { "$ref": "#/channels/lic" } }
                }
            }
        }"##;
        assert!(ModuleManifest::parse(wrong_mode).is_err());

        let send_request = r##"{
            "id": "local/send-req",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "mod.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "wrong", "version": "0.1.0" },
                "channels": { "lic": { "address": "kernel/ext/licenses" } },
                "operations": {
                    "req": { "action": "send", "x-mode": "request", "channel": { "$ref": "#/channels/lic" } }
                }
            }
        }"##;
        assert!(
            !ModuleManifest::parse(send_request)
                .unwrap()
                .declares_license_gather()
        );

        let wrong_action = r##"{
            "id": "local/wrong-action",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "mod.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "wrong", "version": "0.1.0" },
                "channels": { "lic": { "address": "kernel/ext/licenses" } },
                "operations": {
                    "send": { "action": "send", "x-mode": "gather", "channel": { "$ref": "#/channels/lic" } }
                }
            }
        }"##;
        assert!(ModuleManifest::parse(wrong_action).is_err());

        let local_only = r##"{
            "id": "local/local-only-lic",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "mod.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "local", "version": "0.1.0" },
                "channels": { "lic": { "address": "kernel/ext/licenses" } },
                "operations": {
                    "onLicenses": {
                        "action": "receive",
                        "x-mode": "gather",
                        "x-locality": "local",
                        "channel": { "$ref": "#/channels/lic" }
                    }
                }
            }
        }"##;
        assert!(
            !ModuleManifest::parse(local_only)
                .unwrap()
                .declares_license_gather()
        );

        let valid = r##"{
            "id": "local/with-lic",
            "version": "0.1.0",
            "protocol": "0.1.2",
            "wasm": "mod.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "ok", "version": "0.1.0" },
                "channels": { "lic": { "address": "kernel/ext/licenses" } },
                "operations": {
                    "onLicenses": {
                        "action": "receive",
                        "x-mode": "gather",
                        "x-locality": "any",
                        "channel": { "$ref": "#/channels/lic" }
                    }
                }
            }
        }"##;
        assert!(
            ModuleManifest::parse(valid)
                .unwrap()
                .declares_license_gather()
        );
    }

    #[test]
    fn manifest_parse_rejects_unbundled_external_asyncapi_refs() {
        for ext in [
            "../ride-std-agent/module.json#/asyncapi/components/schemas/AgentEvent",
            "oci://ghcr.io/sheason2019/ride-std-agent:protocol-0.1.2#/asyncapi/components/schemas/AgentEvent",
        ] {
            let raw = format!(
                r##"{{
                    "id": "local/ext-ref",
                    "version": "0.1.0",
                    "protocol": "0.1.2",
                    "wasm": "mod.wasm",
                    "asyncapi": {{
                        "asyncapi": "3.0.0",
                        "info": {{ "title": "ext", "version": "0.1.0" }},
                        "channels": {{
                            "ev": {{
                                "address": "agent/events/bus",
                                "messages": {{
                                    "event": {{ "payload": {{ "$ref": "{ext}" }} }}
                                }}
                            }}
                        }}
                    }}
                }}"##
            );
            let err = ModuleManifest::parse(&raw).unwrap_err();
            assert!(
                err.contains("external $ref") && err.contains("must be bundled at pack time"),
                "{err}"
            );
        }
    }
}
