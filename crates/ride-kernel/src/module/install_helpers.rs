//! Helpers for module installation/upgrade: permission grant merging and OCI digests.

use super::state::{ModuleSource, ModuleState};
use crate::permissions::{PermissionDecision, PermissionGrants};
use crate::wasm::ModuleManifest;

pub(super) fn existing_oci_digest(existing: Option<&ModuleState>) -> Option<String> {
    match existing.map(|state| &state.source) {
        Some(ModuleSource::Oci { digest, .. }) => Some(digest.clone()),
        _ => None,
    }
}

/// Computes merged persisted `PermissionGrants` for an install/upgrade.
///
/// When `inherit` is `true`, retains existing decisions for permissions still
/// declared in `manifest.permissions.uses`. Any permission explicitly listed in
/// `approve` that matches a declared `use` is set to `PermissionDecision::Allow`.
pub(super) fn grants_for(
    manifest: &ModuleManifest,
    existing: Option<&ModuleState>,
    approve: &[String],
    inherit: bool,
) -> PermissionGrants {
    let mut grants = if inherit {
        existing
            .map(|state| manifest.effective_grants(&state.permission_grants))
            .unwrap_or_default()
    } else {
        PermissionGrants::new()
    };
    for perm in approve {
        if manifest.permissions.declares_use(perm) {
            grants.insert(perm.clone(), PermissionDecision::Allow);
        }
    }
    grants
}
