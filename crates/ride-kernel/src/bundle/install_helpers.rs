//! Pure helpers for bundle installation/upgrade: boot-layer partitioning,
//! inherited disabled modules, and permission / channel approval merging.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::state::{BundleSource, BundleState};
use super::{ChannelApprovalMap, ModuleApprovalMap};
use crate::wasm::topology::{ModuleKey, resolve_boot_layers};
use crate::wasm::{BundleManifest, DangerousPermission};

pub(super) type WaitingEntry = (ModuleKey, Arc<dyn crate::wasm::BusModule>, Vec<String>);
pub(super) type PartitionedModules = (Vec<Arc<dyn crate::wasm::BusModule>>, Vec<WaitingEntry>);

pub(super) fn partition_runnable_and_waiting(
    bus: &crate::wasm::Bus,
    staged: &[Arc<dyn crate::wasm::BusModule>],
) -> PartitionedModules {
    let mut all_candidates = Vec::new();
    let mut staged_map: HashMap<ModuleKey, Arc<dyn crate::wasm::BusModule>> = HashMap::new();
    for m in staged {
        let key = ModuleKey::new(m.bundle_name().unwrap_or("host"), m.manifest().name);
        staged_map.insert(key.clone(), Arc::clone(m));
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
                let key = ModuleKey::new(&w.bundle, &w.module);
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

pub(super) fn inherited_disabled_modules(
    manifest: &BundleManifest,
    existing: Option<&BundleState>,
) -> Vec<String> {
    let Some(existing) = existing else {
        return Vec::new();
    };
    let mut disabled: Vec<String> = existing
        .disabled_modules
        .iter()
        .filter(|name| manifest.modules.iter().any(|module| &module.name == *name))
        .cloned()
        .collect();
    disabled.sort();
    disabled.dedup();
    disabled
}

pub(super) fn validate_approval_targets<T>(
    manifest: &BundleManifest,
    approve: &BTreeMap<String, Vec<T>>,
) -> Result<(), String> {
    for module_name in approve.keys() {
        if !manifest.modules.iter().any(|m| &m.name == module_name) {
            return Err(format!(
                "bundle `{}` has no module `{module_name}` to approve",
                manifest.name
            ));
        }
    }
    Ok(())
}

pub(super) fn approved_for(
    manifest: &BundleManifest,
    existing: Option<&BundleState>,
    approve: &ModuleApprovalMap,
    inherit: bool,
) -> ModuleApprovalMap {
    let mut out = BTreeMap::new();
    for module in &manifest.modules {
        let mut approved = if inherit {
            existing
                .and_then(|state| state.module_approvals.get(&module.name))
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Some(extra) = approve.get(&module.name) {
            for permission in extra {
                if module.permissions.dangerous.contains(permission)
                    && !approved.contains(permission)
                {
                    approved.push(*permission);
                }
            }
        }
        approved.retain(|permission| module.permissions.dangerous.contains(permission));
        if !approved.is_empty() {
            out.insert(module.name.clone(), approved);
        }
    }
    out
}

pub(super) fn channel_approvals_for(
    manifest: &BundleManifest,
    existing: Option<&BundleState>,
    approve: &ChannelApprovalMap,
    inherit: bool,
) -> ChannelApprovalMap {
    let mut out = BTreeMap::new();
    for module in &manifest.modules {
        let required = module.required_channel_approvals(&manifest.name);
        let mut approved = if inherit {
            existing
                .and_then(|state| state.channel_approvals.get(&module.name))
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Some(extra) = approve.get(&module.name) {
            for item in extra {
                if required.contains(item) && !approved.contains(item) {
                    approved.push(item.clone());
                }
            }
        }
        approved.retain(|item| required.contains(item));
        if !approved.is_empty() {
            out.insert(module.name.clone(), approved);
        }
    }
    out
}

pub(super) fn names(permissions: &[DangerousPermission]) -> Vec<String> {
    permissions
        .iter()
        .map(|permission| {
            serde_json::to_value(permission)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        })
        .collect()
}
