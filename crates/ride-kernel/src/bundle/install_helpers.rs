//! Pure helpers for module installation/upgrade: boot-layer partitioning and
//! permission / channel approval merging.

use std::collections::HashMap;
use std::sync::Arc;

use super::permission_name;
use super::state::{BundleSource, BundleState};
use crate::wasm::topology::{ModuleKey, resolve_boot_layers};
use crate::wasm::{ChannelApproval, DangerousPermission, ModuleManifest};

pub(super) type WaitingEntry = (ModuleKey, Arc<dyn crate::wasm::BusModule>, Vec<String>);
pub(super) type PartitionedModules = (Vec<Arc<dyn crate::wasm::BusModule>>, Vec<WaitingEntry>);

pub(super) fn partition_runnable_and_waiting(
    bus: &crate::wasm::Bus,
    staged: &[Arc<dyn crate::wasm::BusModule>],
) -> PartitionedModules {
    let mut all_candidates = Vec::new();
    let mut staged_map: HashMap<ModuleKey, Arc<dyn crate::wasm::BusModule>> = HashMap::new();
    for m in staged {
        let key = ModuleKey::new(m.manifest().id);
        staged_map.insert(key, Arc::clone(m));
    }
    for (key, m) in bus.running_module_keys() {
        if !staged_map.contains_key(&key) {
            all_candidates.push((key, m.manifest()));
        }
    }
    for (key, m) in &staged_map {
        all_candidates.push((key.clone(), m.manifest()));
    }
    let refs: Vec<(ModuleKey, &_)> = all_candidates.iter().map(|(k, m)| (k.clone(), m)).collect();
    match resolve_boot_layers(&refs) {
        Ok(plan) => {
            let mut runnable = Vec::new();
            for layer in plan.layers {
                for key in layer {
                    if let Some(m) = staged_map.remove(&key) {
                        runnable.push(m);
                    }
                }
            }
            let mut waiting = Vec::new();
            for w in plan.waiting {
                let key = ModuleKey::new(&w.id);
                if let Some(m) = staged_map.remove(&key) {
                    waiting.push((key, m, w.missing_requires));
                }
            }
            (runnable, waiting)
        }
        Err(_) => (staged.to_vec(), Vec::new()),
    }
}

pub(super) fn existing_oci_digest(existing: Option<&BundleState>) -> Option<String> {
    match existing.map(|state| &state.source) {
        Some(BundleSource::Oci { digest, .. }) => Some(digest.clone()),
        _ => None,
    }
}

pub(super) fn approved_permissions_for(
    manifest: &ModuleManifest,
    existing: Option<&BundleState>,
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

pub(super) fn approved_channels_for(
    manifest: &ModuleManifest,
    existing: Option<&BundleState>,
    approve_channels: &[ChannelApproval],
    inherit: bool,
) -> Vec<ChannelApproval> {
    let required = manifest.required_channel_approvals();
    let mut approved: Vec<ChannelApproval> = if inherit {
        existing
            .map(|state| {
                required
                    .iter()
                    .filter(|item| state.approved_channels.contains(item))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    for item in approve_channels {
        if required.contains(item) && !approved.contains(item) {
            approved.push(item.clone());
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
