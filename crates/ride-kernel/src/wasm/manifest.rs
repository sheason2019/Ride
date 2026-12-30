//! The host-side `module.json` model (`protocol: "0.1.2"`): unified
//! `1 OCI Package = 1 Module` declaration of canonical identity, optional WASM/
//! assets, meta-package `packages` preset list, and embedded AsyncAPI 3.0 contract.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::asyncapi::{AsyncApiSpec, CompiledAsyncApi};
use crate::foundation::{NodeRole, PROTOCOL_VERSION, default_protocol};
use crate::identity::{CanonicalId, PackageDependency, version_satisfies};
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
    /// Optional declarative shell compatibility constraints (`shell_id -> SemVerReq`),
    /// e.g. `{ "tauri": "^0.1.0", "ratatui": "^0.1.0" }`. Used for gentle warnings only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shells: BTreeMap<String, String>,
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
        // Intentionally omits `deny_unknown_fields` so older hosts stay forward-compatible
        // when future manifests add additive top-level metadata (see `docs/compatibility.md`).
        #[derive(Deserialize)]
        struct RawManifest {
            id: String,
            #[serde(default = "default_protocol")]
            version: String,
            #[serde(default = "default_protocol")]
            protocol: String,
            #[serde(default)]
            shells: BTreeMap<String, String>,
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
            shells: raw.shells,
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
            && self.shells == other.shells
            && self.essential == other.essential
            && self.wasm == other.wasm
            && self.assets == other.assets
            && self.packages == other.packages
            && self.asyncapi == other.asyncapi
    }
}

impl Eq for ModuleManifest {}

/// Known top-level JSON fields recognized by `ModuleManifest`.
/// Runtime parsing intentionally ignores unknown keys for forward compatibility,
/// while authoring tools (`ride module check`) warn on keys outside this list.
const KNOWN_TOP_LEVEL_FIELDS: &[&str] = &[
    "id",
    "version",
    "protocol",
    "shells",
    "essential",
    "wasm",
    "assets",
    "packages",
    "asyncapi",
];

impl ModuleManifest {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            version: PROTOCOL_VERSION.to_string(),
            protocol: PROTOCOL_VERSION.to_string(),
            shells: BTreeMap::new(),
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

    /// Returns sorted non-blocking warnings for top-level JSON keys in `raw_json`
    /// that are not recognized by this kernel version (catching typos in authoring
    /// tools without rejecting future additive metadata at runtime).
    pub fn unknown_top_level_field_warnings(raw_json: &str) -> Vec<String> {
        let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(raw_json)
        else {
            return Vec::new();
        };
        let mut unknown: Vec<&str> = map
            .keys()
            .map(String::as_str)
            .filter(|k| !KNOWN_TOP_LEVEL_FIELDS.contains(k))
            .collect();
        unknown.sort_unstable();
        unknown
            .into_iter()
            .map(|key| {
                format!(
                    "unknown top-level field `{key}` in module.json (ignored at runtime for forward compatibility)"
                )
            })
            .collect()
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
        manifest.protocol = manifest.protocol.trim().to_string();
        validate_protocol_requirement(&manifest.id, &manifest.protocol)?;
        if !version_satisfies(PROTOCOL_VERSION, &manifest.protocol) {
            return Err(format!(
                "module `{}` targets kernel protocol `{}`, incompatible with `{PROTOCOL_VERSION}`",
                manifest.id, manifest.protocol
            ));
        }
        validate_shell_requirements(&manifest.id, &mut manifest.shells)?;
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

pub(crate) fn validate_protocol_requirement(module_id: &str, raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("module `{module_id}` has an empty `protocol`"));
    }
    let req = semver::VersionReq::parse(trimmed).map_err(|err| {
        format!("module `{module_id}` has invalid `protocol` requirement `{raw}`: {err}")
    })?;
    if req.comparators.iter().any(|c| !c.pre.is_empty()) {
        return Err(format!(
            "module `{module_id}` `protocol` `{raw}` must not contain pre-release tags"
        ));
    }
    Ok(())
}

pub(crate) fn validate_shell_requirements(
    module_id: &str,
    shells: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let mut normalized = BTreeMap::new();
    for (raw_id, raw_req) in std::mem::take(shells) {
        let shell_id = raw_id.trim().to_ascii_lowercase();
        if shell_id.is_empty()
            || !shell_id.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-')
            })
        {
            return Err(format!(
                "module `{module_id}` has invalid shell id `{raw_id}` in `shells`"
            ));
        }
        let req = raw_req.trim().to_string();
        if req.is_empty() {
            return Err(format!(
                "module `{module_id}` has an empty version constraint for shell `{shell_id}`"
            ));
        }
        if req != "*" {
            semver::VersionReq::parse(&req).map_err(|err| {
                format!(
                    "module `{module_id}` has invalid SemVer requirement `{raw_req}` for shell `{shell_id}`: {err}"
                )
            })?;
        }
        normalized.insert(shell_id, req);
    }
    *shells = normalized;
    Ok(())
}

/// Returns a human-readable warning when a remote kernel's `PROTOCOL_VERSION`
/// differs from `local_protocol`.
pub fn kernel_protocol_mismatch_warning(
    remote_protocol: &str,
    local_protocol: &str,
) -> Option<String> {
    let remote = remote_protocol.trim();
    let local = local_protocol.trim();
    (remote != local).then(|| format!("local kernel speaks {local}"))
}

/// Evaluates a module's declared `protocol` requirement and `shells` map against
/// `local_protocol` and `local_version` for the given `shell_ids`, returning
/// non-blocking compatibility warnings (empty when satisfied).
pub fn module_compatibility_warnings<'a>(
    protocol: Option<&str>,
    shells: impl IntoIterator<Item = (&'a str, &'a str)>,
    local_protocol: &str,
    shell_ids: &[&str],
    local_version: &str,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Some(mod_proto) = protocol.map(str::trim).filter(|s| !s.is_empty())
        && !version_satisfies(local_protocol, mod_proto)
    {
        warnings.push(format!(
            "declares protocol `{mod_proto}`, current kernel is `{local_protocol}`"
        ));
    }
    for (shell_id, req) in shells {
        if shell_ids.contains(&shell_id) && !version_satisfies(local_version, req) {
            warnings.push(format!(
                "declares shell `{shell_id}` `{req}`, current `{shell_id}` is `{local_version}`"
            ));
        }
    }
    warnings
}

/// Whether a `provided` WIT interface satisfies a `required` WIT interface
/// under directional SemVer compatibility (`provided >= required` on the same
/// `0.x` minor track or `>=1.x` major track).
pub fn wit_interface_matches(provided: &str, required: &str) -> bool {
    if provided == required {
        return true;
    }
    let (Some((base_p, ver_p)), Some((base_r, ver_r))) =
        (provided.split_once('@'), required.split_once('@'))
    else {
        return false;
    };
    if base_p != base_r {
        return false;
    }
    let (Ok(vp), Ok(vr)) = (semver::Version::parse(ver_p), semver::Version::parse(ver_r)) else {
        return false;
    };
    if vp.major == 0 || vr.major == 0 {
        vp.major == 0 && vr.major == 0 && vp.minor == vr.minor && vp >= vr
    } else {
        vp.major == vr.major && vp >= vr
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
    fn manifest_accepts_semver_protocol_range_shells_and_future_top_level_fields() {
        let raw = r#"{
            "id": "ghcr.io/alice/future-mod",
            "version": "0.2.0",
            "protocol": ">=0.1.0, <0.2.0",
            "shells": {
                "tauri": "^0.1.0",
                "ratatui": "^0.1.2"
            },
            "homepage": "https://example.com/future-mod",
            "wasm": "mod.wasm"
        }"#;
        let parsed = ModuleManifest::parse(raw).expect("forward-compatible manifest parses");
        assert_eq!(parsed.protocol, ">=0.1.0, <0.2.0");
        assert_eq!(
            parsed.shells.get("tauri").map(String::as_str),
            Some("^0.1.0")
        );
        let shells_iter = || parsed.shells.iter().map(|(k, v)| (k.as_str(), v.as_str()));
        assert!(
            module_compatibility_warnings(
                Some(&parsed.protocol),
                shells_iter(),
                "0.1.2",
                &["tauri"],
                "0.1.2-rc.2",
            )
            .is_empty()
        );
        assert!(
            module_compatibility_warnings(
                Some(&parsed.protocol),
                shells_iter(),
                "0.1.2",
                &["ratatui"],
                "0.1.2",
            )
            .is_empty()
        );
        // Strict Cargo SemVer: pre-release 0.1.2-rc.2 precedes release 0.1.2.
        let ratatui_warns = module_compatibility_warnings(
            Some(&parsed.protocol),
            shells_iter(),
            "0.1.2",
            &["ratatui"],
            "0.1.2-rc.2",
        );
        assert_eq!(ratatui_warns.len(), 1);
        assert!(ratatui_warns[0].contains("ratatui") && ratatui_warns[0].contains("^0.1.2"));
        assert!(
            module_compatibility_warnings(
                Some(&parsed.protocol),
                shells_iter(),
                "0.1.2",
                &["cli"],
                "0.1.2-rc.2",
            )
            .is_empty()
        );
        assert!(kernel_protocol_mismatch_warning("0.1.2", "0.1.2").is_none());
        assert!(
            kernel_protocol_mismatch_warning("0.2.0", "0.1.2").is_some_and(|w| w.contains("0.1.2"))
        );
        let unknown = ModuleManifest::unknown_top_level_field_warnings(raw);
        assert_eq!(unknown.len(), 1);
        assert!(unknown[0].contains("`homepage`"));

        let bad_proto = r#"{
            "id": "ghcr.io/alice/too-new",
            "version": "0.2.0",
            "protocol": "^0.2.0",
            "wasm": "mod.wasm"
        }"#;
        assert!(ModuleManifest::parse(bad_proto).is_err());

        let pre_proto = r#"{
            "id": "ghcr.io/alice/bad-pre",
            "version": "0.2.0",
            "protocol": "0.1.2-rc.2",
            "wasm": "mod.wasm"
        }"#;
        assert!(ModuleManifest::parse(pre_proto).is_err());

        let bad_shell = r#"{
            "id": "ghcr.io/alice/bad-shell",
            "version": "0.2.0",
            "protocol": "0.1.2",
            "shells": { "tauri": "not-semver" },
            "wasm": "mod.wasm"
        }"#;
        assert!(ModuleManifest::parse(bad_shell).is_err());

        // Serializing a manifest with no `shells` omits the `"shells"` key so
        // pre-cutover (`<= v0.1.2-rc.2`) hosts with `deny_unknown_fields` stay wire-compatible.
        let minimal = ModuleManifest::new("local/wire-safe").with_wasm("mod.wasm");
        let serialized = serde_json::to_value(&minimal).unwrap();
        assert!(
            serialized.get("shells").is_none(),
            "empty shells must be omitted on the wire: {serialized}"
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
