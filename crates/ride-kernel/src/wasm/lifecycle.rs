//! The module table's lifecycle: starting, probing, mounting, swapping,
//! draining, and retiring modules without stopping the bus.

use std::sync::Arc;

use super::bus::module_key_of;
use super::{Bus, BusModule, DRAIN_TIMEOUT, Lifecycle, ModuleKey, TEARDOWN_TIMEOUT, place};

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
    bus.fits(&key)?;
    let busy = Busy::mark(bus, &key, Lifecycle::Installing)?;
    if let Err(err) = module.start(bus).await {
        return Err(format!("module `{key}` start failed: {err}"));
    }
    let placed = place(
        &mut bus.table.write().expect("orchestrator lock"),
        module,
        manifest,
    )?;
    drop(busy);
    Ok(placed)
}

pub(crate) async fn probe(bus: &Bus, module: &Arc<dyn BusModule>) -> Result<(), String> {
    let key = module_key_of(module.as_ref());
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
    bus.fits(&key)?;
    let busy = Busy::mark(bus, &key, Lifecycle::Installing)?;
    let placed = place(
        &mut bus.table.write().expect("orchestrator lock"),
        module,
        manifest,
    )?;
    drop(busy);
    Ok(placed)
}

fn check_replacement(
    bus: &Bus,
    key: &ModuleKey,
    module: &Arc<dyn BusModule>,
) -> Result<(), String> {
    let candidate_key = module_key_of(module.as_ref());
    if candidate_key != *key {
        return Err(format!(
            "replacement is named `{candidate_key}`, not `{key}`"
        ));
    }
    if !bus.is_mounted(key.as_str()) {
        return Err(format!("module `{key}` is not mounted"));
    }
    Ok(())
}

fn replace_entry(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
    busy: Busy<'_>,
) -> Arc<dyn BusModule> {
    let manifest = module.manifest();
    let permissions = module.permissions();
    let old = {
        let mut table = bus.table.write().expect("orchestrator lock");
        let entry = table
            .modules
            .iter_mut()
            .find(|entry| entry.key == *key)
            .expect("checked mounted under the busy mark");
        let old = entry.module.clone();
        entry.module = module;
        entry.manifest = manifest;
        entry.permissions = permissions;
        old
    };
    bus.draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(Arc::clone(&old));
    drop(busy);
    old
}

fn finish_swap(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
    busy: Busy<'_>,
) -> Result<(), String> {
    let old = replace_entry(bus, key, module, busy);
    bus.notify_module_retired(&key.0, "module_reloaded");
    let bus_retire = bus.clone();
    let module_name = key.to_string();
    super::host::wasm_executor().spawn(async move { retire(bus_retire, module_name, old).await });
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
    finish_swap(bus, key, module, busy)
}

pub(crate) async fn swap_probed(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
) -> Result<(), String> {
    check_replacement(bus, key, &module)?;
    let busy = Busy::mark(bus, key, Lifecycle::Installing)?;
    finish_swap(bus, key, module, busy)
}

pub(super) async fn unmount(bus: &Bus, key: &ModuleKey) -> Result<(), String> {
    let busy = Busy::mark(bus, key, Lifecycle::Draining)?;
    let old = {
        let mut table = bus.table.write().expect("orchestrator lock");
        let Some(at) = table.modules.iter().position(|entry| entry.key == *key) else {
            return Err(format!("module `{key}` is not mounted"));
        };
        table.modules.remove(at).module
    };
    drop(busy);
    bus.notify_module_retired(&key.0, "module_unmounted");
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
        Ok(_) => {}
        Err(_) => {
            eprintln!(
                "module `{name}` did not tear down within {TEARDOWN_TIMEOUT:?}; dropping store"
            );
        }
    }
    let mut draining = bus
        .draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(pos) = draining.iter().position(|m| Arc::ptr_eq(m, &module)) {
        draining.remove(pos);
    }
}
