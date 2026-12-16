//! The module table's lifecycle: starting, probing, mounting, swapping,
//! waiting dependency activation, and retiring modules without stopping the bus.

use std::sync::Arc;

use super::bus::{module_key_of, recompute_table_routes};
use super::topology::validate_table_routes;
use super::{
    Bus, BusModule, DRAIN_TIMEOUT, Lifecycle, ListenRole, ModuleKey, ModuleManifest,
    SERVICE_CHANGED_CHANNEL, TEARDOWN_TIMEOUT, place, validate_module_patterns,
};

struct Busy<'a> {
    bus: &'a Bus,
    key: ModuleKey,
}

impl<'a> Busy<'a> {
    fn mark(bus: &'a Bus, key: &ModuleKey, stage: Lifecycle) -> Result<Self, String> {
        let mut table = bus.table.write().expect("orchestrator lock");
        if let Some(stage) = table.lifecycle.get(key) {
            let what = match stage {
                Lifecycle::Installing => "installing",
                Lifecycle::Draining => "draining",
            };
            return Err(format!(
                "module `{key}` is {what}; try again when it settles"
            ));
        }
        table.lifecycle.insert(key.clone(), stage);
        Ok(Self {
            bus,
            key: key.clone(),
        })
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.bus
            .table
            .write()
            .expect("orchestrator lock")
            .lifecycle
            .remove(&self.key);
    }
}

pub(super) async fn mount(bus: &Bus, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
    let manifest = module.manifest();
    let key = module_key_of(module.as_ref());
    validate_module_patterns(&manifest)?;
    bus.fits(&module)?;
    let busy = Busy::mark(bus, &key, Lifecycle::Installing)?;
    if let Err(err) = module.start(bus).await {
        return Err(format!("module `{key}` start failed: {err}"));
    }
    let placed = place(
        &mut bus.table.write().expect("orchestrator lock"),
        module,
        manifest.clone(),
    )?;
    drop(busy);
    bus.mark_started(&placed);
    emit_service_changed(bus, &placed, &manifest, "ready").await;
    activate_waiting(bus).await;
    Ok(placed)
}

pub(crate) async fn probe(bus: &Bus, module: &Arc<dyn BusModule>) -> Result<(), String> {
    let manifest = module.manifest();
    let key = module_key_of(module.as_ref());
    validate_module_patterns(&manifest)?;
    let busy = Busy::mark(bus, &key, Lifecycle::Installing)?;
    if let Err(err) = module.start(bus).await {
        return Err(format!("module `{key}` start failed: {err}"));
    }
    drop(busy);
    Ok(())
}

pub(crate) async fn mount_probed(
    bus: &Bus,
    module: Arc<dyn BusModule>,
) -> Result<ModuleKey, String> {
    let manifest = module.manifest();
    let key = module_key_of(module.as_ref());
    validate_module_patterns(&manifest)?;
    bus.fits(&module)?;
    let busy = Busy::mark(bus, &key, Lifecycle::Installing)?;
    let placed = place(
        &mut bus.table.write().expect("orchestrator lock"),
        module,
        manifest.clone(),
    )?;
    drop(busy);
    bus.mark_started(&placed);
    emit_service_changed(bus, &placed, &manifest, "ready").await;
    activate_waiting(bus).await;
    Ok(placed)
}

fn check_replacement(
    bus: &Bus,
    key: &ModuleKey,
    module: &Arc<dyn BusModule>,
) -> Result<(), String> {
    let manifest = module.manifest();
    let candidate_key = module_key_of(module.as_ref());
    if candidate_key != *key {
        return Err(format!(
            "replacement is named `{candidate_key}`, not `{key}`"
        ));
    }
    validate_module_patterns(&manifest)?;
    let table = bus.table.read().expect("orchestrator lock");
    let Some(pos) = table.modules.iter().position(|entry| entry.key == *key) else {
        return Err(format!("module `{key}` is not mounted"));
    };
    let mut pairs: Vec<(ModuleKey, ModuleManifest)> = table
        .modules
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            if i == pos {
                (key.clone(), manifest.clone())
            } else {
                (entry.key.clone(), entry.manifest.clone())
            }
        })
        .collect();
    pairs.shrink_to_fit();
    validate_table_routes(&pairs, &table.bus_orders).map(drop)
}

fn replace_entry(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
    busy: Busy<'_>,
) -> Result<(Arc<dyn BusModule>, ModuleManifest), String> {
    let manifest = module.manifest();
    let permissions = module.permissions();
    let old = {
        let mut table = bus.table.write().expect("orchestrator lock");
        let pairs: Vec<(ModuleKey, ModuleManifest)> = table
            .modules
            .iter()
            .map(|entry| {
                if entry.key == *key {
                    (key.clone(), manifest.clone())
                } else {
                    (entry.key.clone(), entry.manifest.clone())
                }
            })
            .collect();
        let resolved = validate_table_routes(&pairs, &table.bus_orders)?;
        let entry = table
            .modules
            .iter_mut()
            .find(|entry| entry.key == *key)
            .expect("checked mounted under the busy mark");
        let old = entry.module.clone();
        entry.module = module;
        entry.manifest = manifest.clone();
        entry.permissions = permissions;
        table.resolved = resolved;
        old
    };
    bus.draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(Arc::clone(&old));
    drop(busy);
    Ok((old, manifest))
}

fn spawn_module_retired(bus: &Bus, old: &Arc<dyn BusModule>, name: &str, reason: &str) {
    if bus.connections().is_some()
        && let Some(bundle) = old.bundle_name().map(str::to_string)
    {
        let bus = bus.clone();
        let name = name.to_string();
        let reason = reason.to_string();
        super::host::wasm_executor().spawn(async move {
            let payload = serde_json::json!({
                "bundle": bundle,
                "module": name,
                "reason": reason,
            })
            .to_string()
            .into_bytes();
            let _ = bus
                .publish(
                    crate::module_channel::MODULE_RETIRED_CHANNEL,
                    None,
                    payload,
                    None,
                )
                .await;
        });
    }
}

pub(crate) async fn emit_service_changed(
    bus: &Bus,
    key: &ModuleKey,
    manifest: &ModuleManifest,
    status: &str,
) {
    for spec in &manifest.listens {
        if matches!(spec.role, ListenRole::Default | ListenRole::Override)
            && spec.channel != SERVICE_CHANGED_CHANNEL
        {
            let payload = serde_json::json!({
                "channel": spec.channel,
                "bundle": key.bundle,
                "module": key.module,
                "status": status,
            })
            .to_string()
            .into_bytes();
            let _ = bus
                .publish(SERVICE_CHANGED_CHANNEL, None, payload, Some(&spec.channel))
                .await;
        }
    }
}

/// Starts and mounts any waiting modules whose `requires` are now satisfied.
pub(crate) async fn activate_waiting(bus: &Bus) {
    loop {
        let ready_candidate: Option<(ModuleKey, Arc<dyn BusModule>)> = {
            let mut table = bus.table.write().expect("orchestrator lock");
            let mut found = None;
            let keys: Vec<ModuleKey> = table.waiting.keys().cloned().collect();
            for key in keys {
                let Some(entry) = table.waiting.get(&key) else {
                    continue;
                };
                let manifest = entry.module.manifest();
                let missing: Vec<String> = manifest
                    .requires
                    .iter()
                    .filter(|req| {
                        !table.modules.iter().any(|m| {
                            m.key != key
                                && table.started.contains(&m.key)
                                && m.manifest.listen_spec(req).is_some_and(|spec| {
                                    matches!(spec.role, ListenRole::Default | ListenRole::Override)
                                })
                        })
                    })
                    .cloned()
                    .collect();
                if missing.is_empty() {
                    let removed = table.waiting.remove(&key).unwrap();
                    found = Some((key, removed.module));
                    break;
                } else if let Some(mut_entry) = table.waiting.get_mut(&key) {
                    mut_entry.missing_requires = missing;
                }
            }
            found
        };

        let Some((key, module)) = ready_candidate else {
            break;
        };

        let manifest = module.manifest();
        if let Err(err) = bus.fits(&module) {
            eprintln!("waiting module `{key}` route conflict: {err}");
            if let Some(loader) = bus.loader()
                && key.bundle != "host"
            {
                loader.record_bundle_error(&key.bundle, Some(err));
            }
            continue;
        }
        let Ok(busy) = Busy::mark(bus, &key, Lifecycle::Installing) else {
            continue;
        };
        if let Err(err) = module.start(bus).await {
            let msg = format!("module `{key}` start failed: {err}");
            eprintln!("{msg}");
            if let Some(loader) = bus.loader()
                && key.bundle != "host"
            {
                loader.record_bundle_error(&key.bundle, Some(msg));
            }
            continue;
        }
        if let Err(err) = place(
            &mut bus.table.write().expect("orchestrator lock"),
            module,
            manifest.clone(),
        ) {
            eprintln!("waiting module `{key}` place failed: {err}");
            continue;
        }
        drop(busy);
        bus.mark_started(&key);
        emit_service_changed(bus, &key, &manifest, "ready").await;
    }
}

async fn finish_swap(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
    busy: Busy<'_>,
) -> Result<(), String> {
    let (old, manifest) = replace_entry(bus, key, module, busy)?;
    bus.mark_started(key);
    spawn_module_retired(bus, &old, &key.module, "module_reloaded");
    emit_service_changed(bus, key, &manifest, "ready").await;
    let bus_retire = bus.clone();
    let module_name = key.to_string();
    super::host::wasm_executor().spawn(async move { retire(bus_retire, module_name, old).await });
    activate_waiting(bus).await;
    Ok(())
}

pub(super) async fn swap(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
) -> Result<(), String> {
    check_replacement(bus, key, &module)?;
    let busy = Busy::mark(bus, key, Lifecycle::Installing)?;
    if let Err(err) = module.start(bus).await {
        return Err(format!("module `{key}` start failed: {err}"));
    }
    finish_swap(bus, key, module, busy).await
}

pub(crate) async fn swap_probed(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
) -> Result<(), String> {
    check_replacement(bus, key, &module)?;
    let busy = Busy::mark(bus, key, Lifecycle::Installing)?;
    finish_swap(bus, key, module, busy).await
}

pub(super) async fn unmount(bus: &Bus, key: &ModuleKey) -> Result<(), String> {
    let busy = Busy::mark(bus, key, Lifecycle::Draining)?;
    let (old, old_manifest) = {
        let mut table = bus.table.write().expect("orchestrator lock");
        let Some(at) = table.modules.iter().position(|entry| entry.key == *key) else {
            return Err(format!("module `{key}` is not mounted"));
        };
        let entry = table.modules.remove(at);
        table.started.remove(key);
        if let Ok(resolved) = recompute_table_routes(&table) {
            table.resolved = resolved;
        }
        (entry.module, entry.manifest)
    };
    drop(busy);
    spawn_module_retired(bus, &old, &key.module, "module_unmounted");
    emit_service_changed(bus, key, &old_manifest, "retired").await;
    retire(bus.clone(), key.to_string(), old).await;
    Ok(())
}

async fn retire(bus: Bus, name: String, module: Arc<dyn BusModule>) {
    let key = module_key_of(module.as_ref());
    let _busy = Busy::mark(&bus, &key, Lifecycle::Draining).ok();
    if tokio::time::timeout(DRAIN_TIMEOUT, module.drain())
        .await
        .is_err()
    {
        eprintln!("module `{name}` did not drain within {DRAIN_TIMEOUT:?}; aborting its calls");
    }
    match tokio::time::timeout(TEARDOWN_TIMEOUT, module.teardown()).await {
        Ok(Some(Err(err))) => eprintln!("module `{name}` teardown failed: {err}"),
        Err(_) => eprintln!("module `{name}` teardown timed out after {TEARDOWN_TIMEOUT:?}"),
        _ => {}
    }
    bus.draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .retain(|draining| !Arc::ptr_eq(draining, &module));
    drop(module);
}
