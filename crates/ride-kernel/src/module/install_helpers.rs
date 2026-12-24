//! Helpers for module installation/upgrade: permission merging and OCI digests.

use super::permission_name;
use super::state::{ModuleSource, ModuleState};
use crate::wasm::{DangerousPermission, ModuleManifest};

pub(super) fn existing_oci_digest(existing: Option<&ModuleState>) -> Option<String> {
    match existing.map(|state| &state.source) {
        Some(ModuleSource::Oci { digest, .. }) => Some(digest.clone()),
        _ => None,
    }
}

pub(super) fn approved_permissions_for(
    manifest: &ModuleManifest,
    existing: Option<&ModuleState>,
    approve: &[DangerousPermission],
    inherit: bool,
) -> Vec<DangerousPermission> {
    let mut approved = if inherit {
        existing
            .map(|state| {
                manifest
                    .effective_permissions(&state.approved_permissions)
                    .dangerous
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    for permission in approve {
        if manifest.permissions.dangerous.contains(permission) && !approved.contains(permission) {
            approved.push(*permission);
        }
    }
    approved
}

pub(super) fn names(permissions: &[DangerousPermission]) -> Vec<String> {
    permissions
        .iter()
        .map(|permission| permission_name(*permission).to_string())
        .collect()
}
