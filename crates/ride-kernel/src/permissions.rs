//! Channel-scoped permission model for Ride.
//!
//! All permissions live directly on AsyncAPI 3.0 channels (`x-default-permissions`
//! + `x-allow-list`), including virtual kernel capability channels (`kernel/host/*`,
//!   `kernel/clipboard/*`). Host persists per-module user overrides in `state.json`
//!   (`permission_grants`), keyed by normalized channel address or pattern.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use crate::asyncapi::{DefaultPermission, OperationMode};
pub use crate::foundation::{
    KERNEL_PERMISSIONS_CHANNEL as PERMISSIONS_CHANNEL,
    KERNEL_PERMISSIONS_ENSURE_CHANNEL as PERMISSIONS_ENSURE_CHANNEL,
    KERNEL_PERMISSIONS_GUIDE_CHANNEL as PERMISSIONS_GUIDE_CHANNEL,
    KERNEL_PERMISSIONS_PENDING_CHANNEL as PERMISSIONS_PENDING_CHANNEL, VIRTUAL_CLIPBOARD_READ,
    VIRTUAL_CLIPBOARD_WRITE, VIRTUAL_HOST_EXEC, VIRTUAL_HOST_FS,
};
use crate::identity::{channel_pattern_matches, pattern_specificity_key};

/// Maximum depth of a cross-module call chain (`A -> B -> C ...`) to prevent
/// accidental or malicious recursion loops.
pub const MAX_CALL_CHAIN_DEPTH: usize = 16;

/// Persisted user decision for a `(module, channel)` grant in `state.json`.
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

/// Per-module persisted user grant overrides keyed by channel address/pattern.
pub type PermissionGrants = BTreeMap<String, PermissionDecision>;

/// Returns whether persisted `grants` explicitly allow `channel`.
pub fn grants_allow(grants: &PermissionGrants, channel: &str) -> bool {
    lookup_grant(grants, channel) == Some(PermissionDecision::Allow)
}

/// Looks up the most specific persisted grant matching `channel`.
pub fn lookup_grant(grants: &PermissionGrants, channel: &str) -> Option<PermissionDecision> {
    if let Some(exact) = grants.get(channel) {
        return Some(*exact);
    }
    let mut best: Option<(&str, PermissionDecision)> = None;
    for (pat, decision) in grants {
        if !channel_pattern_matches(pat, channel) {
            continue;
        }
        match best {
            None => best = Some((pat.as_str(), *decision)),
            Some((prev_pat, _)) => {
                if pattern_specificity_key(pat) < pattern_specificity_key(prev_pat) {
                    best = Some((pat.as_str(), *decision));
                }
            }
        }
    }
    best.map(|(_, d)| d)
}

/// View of one authoritative channel policy exposed by a module or kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDefinitionView {
    /// Channel pattern or address (e.g. `"peer/session/control"`, `"kernel/host/fs"`).
    pub id: String,
    /// Authoritative provider (`CanonicalId` or `"host/kernel"`).
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub default_permission: DefaultPermission,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_list: Vec<String>,
    pub mode: OperationMode,
}

/// View of one external channel access requested by a module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionGrantView {
    /// Channel address or pattern requested by this module.
    pub permission: String,
    pub provider: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub reason: String,
    pub default_permission: DefaultPermission,
    #[serde(default)]
    pub in_allow_list: bool,
    #[serde(default)]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<PermissionDecision>,
}

/// Evaluation mode for `kernel/permissions/ensure`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnsureMode {
    /// Pure non-blocking status check without prompting the user.
    Check,
    /// Check permission and trigger interactive runtime approval when promptable.
    #[default]
    Ensure,
}

/// Outcome returned by `kernel/permissions/ensure`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionEnsureStatus {
    /// Permission is currently granted (either persistently or for this call).
    Granted,
    /// Permission can be requested interactively at runtime (`mode = check`).
    Promptable,
    /// User declined the runtime approval prompt once (or prompt timed out).
    Denied,
    /// User must enable this permission in Host module settings (WASI sandbox capability
    /// or permanently denied / authority-rejected channel).
    NeedsSettings,
    /// Calling module did not declare this permission in its `module.json` AsyncAPI contract.
    Undeclared,
}

/// Request payload for `kernel/permissions/ensure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionEnsureRequest {
    pub permission: String,
    #[serde(default)]
    pub mode: EnsureMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// When `true` and status resolves to `needs_settings`, emit a non-blocking
    /// host settings guidance notice so shells can offer a one-click jump.
    #[serde(default)]
    pub guide: bool,
}

/// Response payload for `kernel/permissions/ensure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionEnsureResponse {
    pub granted: bool,
    pub status: PermissionEnsureStatus,
    pub permission: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<PermissionDecision>,
    pub default_permission: DefaultPermission,
    pub settings_route: String,
}

/// Non-blocking guidance broadcast when a module hits `needs_settings` with `guide: true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionGuideNotice {
    pub caller: String,
    pub permission: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub settings_route: String,
    pub created_at_ms: u64,
}

/// Builds the canonical host deep-link route to a module's permission settings page.
pub fn module_permission_settings_route(module_id: &str, permission: Option<&str>) -> String {
    let encoded_id = encode_uri_component(module_id);
    match permission.map(str::trim).filter(|p| !p.is_empty()) {
        Some(perm) => format!(
            "/central/modules/{encoded_id}?permission={}",
            encode_uri_component(perm)
        ),
        None => format!("/central/modules/{encoded_id}"),
    }
}

fn encode_uri_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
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

/// Built-in kernel/host channel definitions.
pub fn builtin_kernel_definitions() -> Vec<PermissionDefinitionView> {
    crate::asyncapi::kernel_spec::builtin_kernel_rules()
        .into_iter()
        .map(|r| PermissionDefinitionView {
            id: r.pattern,
            provider: crate::asyncapi::kernel_spec::builtin_provider_name().to_string(),
            description: r.description,
            default_permission: r.default_permission,
            allow_list: r.allow_list,
            mode: r.mode,
        })
        .collect()
}

/// Finds the most specific authority definition governing `channel`.
pub fn resolve_channel_definition(
    channel: &str,
    all_defs: &[PermissionDefinitionView],
) -> Option<PermissionDefinitionView> {
    let mut best: Option<&PermissionDefinitionView> = None;
    for def in all_defs {
        if !channel_pattern_matches(&def.id, channel) {
            continue;
        }
        match best {
            None => best = Some(def),
            Some(prev) => {
                if pattern_specificity_key(&def.id) < pattern_specificity_key(&prev.id) {
                    best = Some(def);
                }
            }
        }
    }
    best.cloned()
}

/// Evaluates whether `caller` is allowed by policy `(user_decision, allow_list, default)`.
pub fn is_channel_allowed(
    caller: &str,
    def: &PermissionDefinitionView,
    grants: &PermissionGrants,
    channel: &str,
) -> bool {
    if let Some(decision) = lookup_grant(grants, channel) {
        return decision == PermissionDecision::Allow;
    }
    if def.allow_list.iter().any(|allowed| allowed == caller) {
        return true;
    }
    def.default_permission == DefaultPermission::Allow
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grant_lookup_prefers_exact_over_wildcard() {
        let mut grants = PermissionGrants::new();
        grants.insert("kernel/config/*".to_string(), PermissionDecision::Allow);
        grants.insert(
            "kernel/config/providers".to_string(),
            PermissionDecision::Deny,
        );
        assert_eq!(
            lookup_grant(&grants, "kernel/config/mcp"),
            Some(PermissionDecision::Allow)
        );
        assert_eq!(
            lookup_grant(&grants, "kernel/config/providers"),
            Some(PermissionDecision::Deny)
        );
        assert_eq!(lookup_grant(&grants, "peer/session/read"), None);
    }

    #[test]
    fn channel_policy_respects_user_override_then_allow_list_then_default() {
        let def = PermissionDefinitionView {
            id: "peer/session/control".to_string(),
            provider: "ghcr.io/sheason2019/ride-std-peer".to_string(),
            description: String::new(),
            default_permission: DefaultPermission::Approve,
            allow_list: vec!["ghcr.io/sheason2019/ride-std-chat".to_string()],
            mode: OperationMode::Request,
        };
        let empty = PermissionGrants::new();
        assert!(is_channel_allowed(
            "ghcr.io/sheason2019/ride-std-chat",
            &def,
            &empty,
            "peer/session/control"
        ));
        assert!(!is_channel_allowed(
            "ghcr.io/alice/custom",
            &def,
            &empty,
            "peer/session/control"
        ));

        let mut deny_chat = PermissionGrants::new();
        deny_chat.insert("peer/session/control".to_string(), PermissionDecision::Deny);
        assert!(!is_channel_allowed(
            "ghcr.io/sheason2019/ride-std-chat",
            &def,
            &deny_chat,
            "peer/session/control"
        ));

        let mut allow_alice = PermissionGrants::new();
        allow_alice.insert(
            "peer/session/control".to_string(),
            PermissionDecision::Allow,
        );
        assert!(is_channel_allowed(
            "ghcr.io/alice/custom",
            &def,
            &allow_alice,
            "peer/session/control"
        ));
    }
}
