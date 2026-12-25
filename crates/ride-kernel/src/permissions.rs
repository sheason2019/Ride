//! Unified origin-scoped permission model for Ride (`<origin>:<name>`).
//!
//! Both the kernel (`host/kernel`) and every installed module (`<canonical-id>`)
//! declare and consume permissions through this single model:
//! - Providers declare owned permissions in `permissions.defines` (with
//!   description, `install` vs `prompt` approval policy, and optional Bus
//!   channel bindings `#<path>`).
//! - Consumers declare required permissions in `permissions.uses` (strict least
//!   privilege: undeclared permissions are always denied without prompting).
//! - Host persists per-module grants in `state.json` (`permission_grants`).

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use crate::foundation::KERNEL_ORIGIN;
use crate::identity::{
    canonicalize_origin, channel_origin, channel_pattern_matches, resolve_listen_channel,
};

/// Maximum length of a permission `<name>` (after `<origin>:`).
pub const MAX_PERMISSION_NAME_LEN: usize = 128;

/// Built-in kernel permission IDs (`host/kernel:<name>`).
pub const PERM_HOST_FS: &str = "host/kernel:fs";
pub const PERM_HOST_EXEC: &str = "host/kernel:exec";
pub const PERM_HOST_ENV: &str = "host/kernel:env";
pub const PERM_CLIPBOARD_READ: &str = "host/kernel:clipboard/read";
pub const PERM_CLIPBOARD_WRITE: &str = "host/kernel:clipboard/write";
pub const PERM_CONFIG_RELOAD: &str = "host/kernel:config/reload";
pub const PERM_CONFIG_ALL: &str = "host/kernel:config/*";
pub const PERM_STATE_ALL: &str = "host/kernel:state/*";

/// Maximum depth of a cross-module call chain (`A -> B -> C ...`) to prevent
/// accidental or malicious recursion loops.
pub const MAX_CALL_CHAIN_DEPTH: usize = 16;

/// Kernel bus channels for runtime permission approval and grant management.
pub const PERMISSIONS_CHANNEL: &str = "host/kernel#permissions";
pub const PERMISSIONS_PENDING_CHANNEL: &str = "host/kernel#permissions/pending";

/// Canonical `<origin>:<name>` permission identifier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PermissionId(String);

impl PermissionId {
    /// Parses and canonicalizes `<origin>:<name>` (supporting registry hosts
    /// containing `:port`, e.g. `127.0.0.1:5000/org/mod:bash`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let Some((origin_raw, name_raw)) = trimmed.rsplit_once(':') else {
            return Err(format!(
                "permission `{raw}` must be `<origin>:<name>` (missing `:`)"
            ));
        };
        let origin = canonicalize_origin(origin_raw)?;
        validate_permission_name(name_raw, raw, true)?;
        Ok(Self(format!("{origin}:{name_raw}")))
    }

    /// Constructs a canonical permission ID from a validated `owner_origin` and
    /// relative `name` (no wildcards in definitions unless `allow_wildcard`).
    pub fn from_parts(
        owner_origin: &str,
        name: &str,
        allow_wildcard: bool,
    ) -> Result<Self, String> {
        let origin = canonicalize_origin(owner_origin)?;
        let trimmed_name = name.trim();
        validate_permission_name(trimmed_name, name, allow_wildcard)?;
        Ok(Self(format!("{origin}:{trimmed_name}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }

    pub fn origin(&self) -> &str {
        self.0
            .rsplit_once(':')
            .map(|(origin, _)| origin)
            .unwrap_or("")
    }

    pub fn name(&self) -> &str {
        self.0.rsplit_once(':').map(|(_, name)| name).unwrap_or("")
    }

    /// Returns `true` when `granted` covers `self` (exact match or single-segment
    /// `*` wildcard within the same origin, e.g. `host/kernel:config/*` covers
    /// `host/kernel:config/providers`).
    pub fn covered_by(&self, granted: &str) -> bool {
        permission_pattern_matches(granted, &self.0)
    }
}

impl fmt::Display for PermissionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Validates a relative permission `<name>` (e.g. `fs`, `config/providers`,
/// `session/control`). Disallows `:` so `<origin>:<name>` splits unambiguously.
pub fn validate_permission_name(
    name: &str,
    raw_for_err: &str,
    allow_wildcard: bool,
) -> Result<(), String> {
    if name.is_empty()
        || name.len() > MAX_PERMISSION_NAME_LEN
        || name.starts_with('/')
        || name.ends_with('/')
        || name.contains(':')
        || name.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "invalid permission name `{name}` in `{raw_for_err}` (expected 1..={MAX_PERMISSION_NAME_LEN} chars, `/` segments without `:`)"
        ));
    }
    for seg in name.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains("..") {
            return Err(format!(
                "invalid permission segment `{seg}` in `{raw_for_err}`"
            ));
        }
        if seg == "*" {
            if !allow_wildcard {
                return Err(format!(
                    "wildcard `*` is not allowed in permission `{raw_for_err}`"
                ));
            }
            continue;
        }
        if !seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(format!(
                "invalid permission segment `{seg}` in `{raw_for_err}` (allowed: `[a-zA-Z0-9._-]`)"
            ));
        }
    }
    Ok(())
}

/// Segment-level pattern matching for `<origin>:<name>` where `*` matches one
/// `/`-delimited segment within the same origin.
pub fn permission_pattern_matches(pattern: &str, target: &str) -> bool {
    if pattern == target {
        return true;
    }
    let (Some((p_orig, p_name)), Some((t_orig, t_name))) =
        (pattern.rsplit_once(':'), target.rsplit_once(':'))
    else {
        return false;
    };
    if p_orig != t_orig {
        return false;
    }
    let p_segs: Vec<&str> = p_name.split('/').collect();
    let t_segs: Vec<&str> = t_name.split('/').collect();
    if p_segs.len() != t_segs.len() {
        return false;
    }
    p_segs
        .iter()
        .zip(t_segs.iter())
        .all(|(p, t)| *p == "*" || p == t)
}

/// Canonicalizes a permission ID string (`<origin>:<name>`).
pub fn canonicalize_permission_id(raw: &str) -> Result<String, String> {
    PermissionId::parse(raw).map(PermissionId::into_string)
}

/// Returns the canonical permission ID for reading/writing shared config `section`.
pub fn config_section_permission(section: &str) -> String {
    format!("{KERNEL_ORIGIN}:config/{section}")
}

/// Returns the canonical permission ID for writing peer shared state `key`.
pub fn state_key_permission(key: &str) -> String {
    format!("{KERNEL_ORIGIN}:state/{key}")
}

/// When a permission requires user approval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicy {
    /// Must be approved at install/enable time before the requesting module can run.
    #[default]
    Install,
    /// Module can run immediately; user is prompted at runtime when invoked.
    Prompt,
}

/// Persisted user decision for a `(module, permission)` grant in `state.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecision {
    Allow,
    Ask,
    Deny,
}

/// User response to an interactive runtime approval prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeApprovalDecision {
    AllowOnce,
    AllowAlways,
    DenyOnce,
    DenyAlways,
}

/// One permission defined (owned) by a module in `module.json` (`permissions.defines`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDefinition {
    /// Relative permission name owned by this module (e.g. `"bash"`, `"session/control"`).
    pub name: String,
    /// Human-readable description shown during approval.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Approval timing policy (`install` or `prompt`).
    #[serde(default)]
    pub approval: ApprovalPolicy,
    /// Optional relative Bus channel patterns (`#<path>`, `#prefix/*`, `#prefix/**`)
    /// automatically enforced by the Kernel Bus before delivery.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<String>,
}

impl PermissionDefinition {
    /// Validates and normalizes `channels` against `owner_origin` (must be relative
    /// `#<path>` patterns belonging strictly to `owner_origin`).
    pub fn validate_for_owner(&mut self, owner_origin: &str) -> Result<String, String> {
        let trimmed_name = self.name.trim().to_string();
        let canonical = PermissionId::from_parts(owner_origin, &trimmed_name, false)?;
        self.name = trimmed_name;
        let mut normalized_channels = Vec::with_capacity(self.channels.len());
        for raw_ch in &self.channels {
            let trimmed = raw_ch.trim();
            if !trimmed.starts_with('#') {
                return Err(format!(
                    "permission `{}` channel `{raw_ch}` must be a relative `#<path>` pattern owned by `{owner_origin}`",
                    canonical
                ));
            }
            let resolved = resolve_listen_channel(trimmed, owner_origin)?;
            if channel_origin(&resolved) != Some(owner_origin) {
                return Err(format!(
                    "permission `{}` cannot bind channel `{resolved}` outside its own origin `{owner_origin}`",
                    canonical
                ));
            }
            normalized_channels.push(trimmed.to_string());
        }
        self.channels = normalized_channels;
        Ok(canonical.into_string())
    }

    /// Returns resolved absolute `<owner_origin>#<path>` channel patterns.
    pub fn resolved_channels(&self, owner_origin: &str) -> Vec<String> {
        self.channels
            .iter()
            .filter_map(|raw| resolve_listen_channel(raw, owner_origin).ok())
            .collect()
    }

    /// Whether this definition binds `absolute_channel`.
    pub fn matches_channel(&self, owner_origin: &str, absolute_channel: &str) -> bool {
        if channel_origin(absolute_channel) != Some(owner_origin) {
            return false;
        }
        self.resolved_channels(owner_origin)
            .iter()
            .any(|pat| channel_pattern_matches(pat, absolute_channel))
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// One permission requested by a module in `module.json` (`permissions.uses`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PermissionUse {
    /// Canonical `<origin>:<name>` permission ID.
    pub permission: String,
    /// Optional human-readable reason explaining why this module needs the permission.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// Optional permissions never block module activation when unapproved.
    #[serde(default, skip_serializing_if = "is_false")]
    pub optional: bool,
}

impl PermissionUse {
    pub fn required(permission: impl Into<String>) -> Self {
        Self {
            permission: permission.into(),
            reason: String::new(),
            optional: false,
        }
    }

    pub fn validate_and_normalize(&mut self) -> Result<(), String> {
        self.permission = canonicalize_permission_id(&self.permission)?;
        Ok(())
    }
}

impl<'de> Deserialize<'de> for PermissionUse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawUse {
            Shorthand(String),
            Full {
                permission: String,
                #[serde(default)]
                reason: String,
                #[serde(default)]
                optional: bool,
            },
        }
        match RawUse::deserialize(deserializer)? {
            RawUse::Shorthand(permission) => Ok(Self {
                permission,
                reason: String::new(),
                optional: false,
            }),
            RawUse::Full {
                permission,
                reason,
                optional,
            } => Ok(Self {
                permission,
                reason,
                optional,
            }),
        }
    }
}

/// Unified permission block in `module.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModulePermissions {
    /// Permissions defined (owned) by this module for other modules to request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defines: Vec<PermissionDefinition>,
    /// Permissions requested by this module from `host/kernel` or other modules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<PermissionUse>,
}

impl ModulePermissions {
    pub fn with_uses(uses: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            defines: Vec::new(),
            uses: uses.into_iter().map(PermissionUse::required).collect(),
        }
    }

    /// Returns `true` when this module declared `perm_id` (or a wildcard covering
    /// it) in `permissions.uses`.
    pub fn declares_use(&self, perm_id: &str) -> bool {
        self.uses
            .iter()
            .any(|u| permission_pattern_matches(&u.permission, perm_id))
    }

    /// Returns the `PermissionUse` entry matching `perm_id`, if declared.
    pub fn find_use(&self, perm_id: &str) -> Option<&PermissionUse> {
        self.uses
            .iter()
            .find(|u| permission_pattern_matches(&u.permission, perm_id))
    }

    /// Finds a permission defined by this module by relative name.
    pub fn find_definition(&self, relative_name: &str) -> Option<&PermissionDefinition> {
        self.defines.iter().find(|d| d.name == relative_name)
    }

    /// All canonical permission IDs declared in `uses`.
    pub fn used_ids(&self) -> Vec<String> {
        self.uses.iter().map(|u| u.permission.clone()).collect()
    }
}

/// Per-module persisted or effective grant table (`<origin>:<name>` -> decision).
pub type PermissionGrants = BTreeMap<String, PermissionDecision>;

/// Looks up the effective decision for `perm_id` in `grants`, preferring exact
/// matches over wildcard grants (e.g. `host/kernel:config/*`).
pub fn lookup_grant(grants: &PermissionGrants, perm_id: &str) -> Option<PermissionDecision> {
    if let Some(&exact) = grants.get(perm_id) {
        return Some(exact);
    }
    grants
        .iter()
        .find(|(pat, _)| permission_pattern_matches(pat, perm_id))
        .map(|(_, &decision)| decision)
}

/// Returns `true` when `grants` explicitly allows `perm_id`.
pub fn grants_allow(grants: &PermissionGrants, perm_id: &str) -> bool {
    lookup_grant(grants, perm_id) == Some(PermissionDecision::Allow)
}

/// Intersects declared `uses` with `grants`, keeping only decisions for
/// permissions actually declared by the module (including narrower exact
/// overrides covered by a declared wildcard).
pub fn effective_grants(
    permissions: &ModulePermissions,
    grants: &PermissionGrants,
) -> PermissionGrants {
    let mut out = PermissionGrants::new();
    for u in &permissions.uses {
        if let Some(decision) = lookup_grant(grants, &u.permission) {
            out.insert(u.permission.clone(), decision);
        }
    }
    for (perm_id, &decision) in grants {
        if permissions.declares_use(perm_id) {
            out.entry(perm_id.clone()).or_insert(decision);
        }
    }
    out
}

/// Whether changing a permission requires restarting a running WASM instance
/// (WASI preopens and environment variables are baked at store instantiation).
pub fn requires_wasi_reinstantiate(perm_id: &str) -> bool {
    matches!(perm_id, PERM_HOST_FS | PERM_HOST_ENV)
}

/// Human-readable view of one permission definition (kernel built-in or module-defined).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDefinitionView {
    /// Canonical `<origin>:<name>` ID.
    pub id: String,
    /// Relative name (e.g. `"fs"`, `"bash"`).
    pub name: String,
    /// Defining origin (`host/kernel` or `<canonical-id>`).
    pub provider: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub approval: ApprovalPolicy,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<String>,
}

/// Human-readable view of one permission requested by a module and its current grant state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionGrantView {
    pub permission: String,
    pub provider: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub approval: ApprovalPolicy,
    #[serde(default)]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<PermissionDecision>,
    /// True when this permission currently blocks module activation.
    #[serde(default)]
    pub pending: bool,
}

/// One live runtime approval prompt awaiting a user decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingApprovalRequest {
    pub request_id: String,
    pub caller: String,
    pub provider: String,
    pub permission: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

/// Built-in permission definitions owned by `host/kernel`.
pub fn builtin_kernel_definitions() -> Vec<PermissionDefinitionView> {
    vec![
        PermissionDefinitionView {
            id: PERM_HOST_FS.to_string(),
            name: "fs".to_string(),
            provider: KERNEL_ORIGIN.to_string(),
            description: "Read and write the host filesystem (mounted at /host)".to_string(),
            approval: ApprovalPolicy::Install,
            channels: Vec::new(),
        },
        PermissionDefinitionView {
            id: PERM_HOST_EXEC.to_string(),
            name: "exec".to_string(),
            provider: KERNEL_ORIGIN.to_string(),
            description: "Run host processes (process.spawn)".to_string(),
            approval: ApprovalPolicy::Install,
            channels: Vec::new(),
        },
        PermissionDefinitionView {
            id: PERM_HOST_ENV.to_string(),
            name: "env".to_string(),
            provider: KERNEL_ORIGIN.to_string(),
            description: "Read host environment variables and working directory".to_string(),
            approval: ApprovalPolicy::Install,
            channels: Vec::new(),
        },
        PermissionDefinitionView {
            id: PERM_CLIPBOARD_READ.to_string(),
            name: "clipboard/read".to_string(),
            provider: KERNEL_ORIGIN.to_string(),
            description: "Read text or images from the system clipboard".to_string(),
            approval: ApprovalPolicy::Install,
            channels: Vec::new(),
        },
        PermissionDefinitionView {
            id: PERM_CLIPBOARD_WRITE.to_string(),
            name: "clipboard/write".to_string(),
            provider: KERNEL_ORIGIN.to_string(),
            description: "Write text to the system clipboard".to_string(),
            approval: ApprovalPolicy::Install,
            channels: Vec::new(),
        },
        PermissionDefinitionView {
            id: PERM_CONFIG_RELOAD.to_string(),
            name: "config/reload".to_string(),
            provider: KERNEL_ORIGIN.to_string(),
            description: "Reload shared central configuration from disk".to_string(),
            approval: ApprovalPolicy::Install,
            channels: Vec::new(),
        },
        PermissionDefinitionView {
            id: PERM_CONFIG_ALL.to_string(),
            name: "config/*".to_string(),
            provider: KERNEL_ORIGIN.to_string(),
            description: "Read and write a shared configuration section".to_string(),
            approval: ApprovalPolicy::Install,
            channels: Vec::new(),
        },
        PermissionDefinitionView {
            id: PERM_STATE_ALL.to_string(),
            name: "state/*".to_string(),
            provider: KERNEL_ORIGIN.to_string(),
            description: "Write peer shared application state".to_string(),
            approval: ApprovalPolicy::Install,
            channels: Vec::new(),
        },
    ]
}

/// Looks up a built-in kernel permission definition (exact or wildcard template).
pub fn lookup_builtin_kernel_definition(perm_id: &str) -> Option<PermissionDefinitionView> {
    let builtins = builtin_kernel_definitions();
    if let Some(exact) = builtins.iter().find(|d| d.id == perm_id) {
        return Some(exact.clone());
    }
    if let Some(section) = perm_id.strip_prefix("host/kernel:config/") {
        return Some(PermissionDefinitionView {
            id: perm_id.to_string(),
            name: format!("config/{section}"),
            provider: KERNEL_ORIGIN.to_string(),
            description: format!("Read and write shared config section `{section}`"),
            approval: ApprovalPolicy::Install,
            channels: Vec::new(),
        });
    }
    if let Some(key) = perm_id.strip_prefix("host/kernel:state/") {
        return Some(PermissionDefinitionView {
            id: perm_id.to_string(),
            name: format!("state/{key}"),
            provider: KERNEL_ORIGIN.to_string(),
            description: format!("Write shared peer state key `{key}`"),
            approval: ApprovalPolicy::Install,
            channels: Vec::new(),
        });
    }
    None
}

/// Looks up metadata (`PermissionDefinitionView`) for `perm_id` across built-in
/// kernel permissions and a supplied list of module definitions.
pub fn resolve_permission_definition(
    perm_id: &str,
    all_defs: &[PermissionDefinitionView],
) -> PermissionDefinitionView {
    if let Some(exact) = all_defs.iter().find(|d| d.id == perm_id) {
        return exact.clone();
    }
    if let Some(builtin) = lookup_builtin_kernel_definition(perm_id) {
        return builtin;
    }
    if let Some(matched) = all_defs
        .iter()
        .find(|d| permission_pattern_matches(&d.id, perm_id))
    {
        return matched.clone();
    }
    let (provider, name) = perm_id
        .rsplit_once(':')
        .map(|(p, n)| (p.to_string(), n.to_string()))
        .unwrap_or_else(|| (String::new(), perm_id.to_string()));
    PermissionDefinitionView {
        id: perm_id.to_string(),
        name,
        provider,
        description: String::new(),
        approval: ApprovalPolicy::Install,
        channels: Vec::new(),
    }
}

/// Builds `PermissionDefinitionView` entries for all permissions defined by one module.
pub fn definitions_for_module(
    module_id: &str,
    permissions: &ModulePermissions,
) -> Vec<PermissionDefinitionView> {
    permissions
        .defines
        .iter()
        .map(|def| PermissionDefinitionView {
            id: format!("{module_id}:{}", def.name),
            name: def.name.clone(),
            provider: module_id.to_string(),
            description: def.description.clone(),
            approval: def.approval,
            channels: def.resolved_channels(module_id),
        })
        .collect()
}

/// Computes the install-time pending permission IDs for a module given the known
/// permission definitions catalog and persisted grants.
///
/// Only non-optional `uses` whose resolved `ApprovalPolicy` is `Install` block
/// activation when not yet `Allow`. `Prompt` permissions and `optional: true`
/// uses never block startup.
pub fn compute_pending_permissions(
    permissions: &ModulePermissions,
    grants: &PermissionGrants,
    all_defs: &[PermissionDefinitionView],
) -> Vec<String> {
    let mut pending = Vec::new();
    for u in &permissions.uses {
        if u.optional {
            continue;
        }
        let def = resolve_permission_definition(&u.permission, all_defs);
        if def.approval == ApprovalPolicy::Prompt {
            continue;
        }
        if !grants_allow(grants, &u.permission) && !pending.contains(&u.permission) {
            pending.push(u.permission.clone());
        }
    }
    pending
}

/// Builds per-use grant views for UI/CLI/TUI rendering.
pub fn build_grant_views(
    permissions: &ModulePermissions,
    grants: &PermissionGrants,
    all_defs: &[PermissionDefinitionView],
) -> Vec<PermissionGrantView> {
    permissions
        .uses
        .iter()
        .map(|u| {
            let def = resolve_permission_definition(&u.permission, all_defs);
            let decision = lookup_grant(grants, &u.permission);
            let pending = !u.optional
                && def.approval == ApprovalPolicy::Install
                && decision != Some(PermissionDecision::Allow);
            PermissionGrantView {
                permission: u.permission.clone(),
                provider: def.provider,
                description: def.description,
                reason: u.reason.clone(),
                approval: def.approval,
                optional: u.optional,
                decision,
                pending,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_id_parses_kernel_oci_and_port_registries() {
        assert_eq!(
            PermissionId::parse("host/kernel:fs").unwrap().as_str(),
            "host/kernel:fs"
        );
        assert_eq!(
            PermissionId::parse("GHCR.IO/sheason2019/ride-std-peer:session/control")
                .unwrap()
                .as_str(),
            "ghcr.io/sheason2019/ride-std-peer:session/control"
        );
        let with_port = PermissionId::parse("127.0.0.1:5000/org/mod:exec/bash").unwrap();
        assert_eq!(with_port.origin(), "127.0.0.1:5000/org/mod");
        assert_eq!(with_port.name(), "exec/bash");

        for bad in [
            "",
            "host_fs",
            "host/kernel:",
            "host/kernel:foo:bar",
            "127.0.0.1:5000/org/mod",
            "local/a/b:perm",
            "ghcr.io/org/mod:/leading",
            "ghcr.io/org/mod:../escape",
        ] {
            assert!(
                PermissionId::parse(bad).is_err(),
                "expected parse error for `{bad}`"
            );
        }
    }

    #[test]
    fn wildcard_matching_covers_single_segment_within_same_origin() {
        assert!(permission_pattern_matches(
            "host/kernel:config/*",
            "host/kernel:config/providers"
        ));
        assert!(!permission_pattern_matches(
            "host/kernel:config/*",
            "host/kernel:config/a/b"
        ));
        assert!(!permission_pattern_matches(
            "host/kernel:config/*",
            "local/mod:config/providers"
        ));
    }

    #[test]
    fn permission_use_deserializes_shorthand_and_full_object() {
        let uses: Vec<PermissionUse> = serde_json::from_str(
            r#"[
                "host/kernel:fs",
                { "permission": "local/mod:bash", "reason": "run git", "optional": true }
            ]"#,
        )
        .unwrap();
        assert_eq!(uses.len(), 2);
        assert_eq!(uses[0], PermissionUse::required("host/kernel:fs"));
        assert_eq!(uses[1].permission, "local/mod:bash");
        assert_eq!(uses[1].reason, "run git");
        assert!(uses[1].optional);
    }

    #[test]
    fn pending_permissions_skips_prompt_and_optional_uses() {
        let defs = vec![PermissionDefinitionView {
            id: "local/exec:bash".into(),
            name: "bash".into(),
            provider: "local/exec".into(),
            description: "Run bash".into(),
            approval: ApprovalPolicy::Prompt,
            channels: vec!["local/exec#bash".into()],
        }];
        let perms = ModulePermissions {
            defines: Vec::new(),
            uses: vec![
                PermissionUse::required("host/kernel:fs"),
                PermissionUse::required("local/exec:bash"),
                PermissionUse {
                    permission: "host/kernel:env".into(),
                    reason: String::new(),
                    optional: true,
                },
            ],
        };
        let pending = compute_pending_permissions(&perms, &PermissionGrants::new(), &defs);
        assert_eq!(pending, vec!["host/kernel:fs"]);
    }

    #[test]
    fn effective_grants_preserves_narrower_wildcard_overrides() {
        let perms = ModulePermissions {
            defines: Vec::new(),
            uses: vec![PermissionUse::required("host/kernel:config/*")],
        };
        let mut grants = PermissionGrants::new();
        grants.insert("host/kernel:config/*".into(), PermissionDecision::Allow);
        grants.insert(
            "host/kernel:config/providers".into(),
            PermissionDecision::Deny,
        );
        grants.insert("host/kernel:exec".into(), PermissionDecision::Allow);

        let eff = effective_grants(&perms, &grants);
        assert_eq!(
            lookup_grant(&eff, "host/kernel:config/mcp"),
            Some(PermissionDecision::Allow)
        );
        assert_eq!(
            lookup_grant(&eff, "host/kernel:config/providers"),
            Some(PermissionDecision::Deny)
        );
        assert_eq!(lookup_grant(&eff, "host/kernel:exec"), None);
    }

    #[test]
    fn ride_std_peer_manifest_guards_stream_and_media_with_session_read() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../ride-std/ride-std-peer/module.json");
        let raw = std::fs::read_to_string(&path).expect("read ride-std-peer/module.json");
        let manifest = crate::wasm::ModuleManifest::parse(&raw).expect("parse ride-std-peer");
        let orch = crate::wasm::Orchestrator::default();
        crate::wasm::tests::mount_stub_manifest(&orch, manifest, PermissionGrants::new());
        assert_eq!(
            orch.bus()
                .channel_required_permissions("ghcr.io/sheason2019/ride-std-peer#stream"),
            vec!["ghcr.io/sheason2019/ride-std-peer:session/read"]
        );
        assert_eq!(
            orch.bus()
                .channel_required_permissions("ghcr.io/sheason2019/ride-std-peer#media"),
            vec!["ghcr.io/sheason2019/ride-std-peer:session/read"]
        );
    }
}
