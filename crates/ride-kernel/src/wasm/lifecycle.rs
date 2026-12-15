//! The module table's lifecycle: starting, probing, mounting, swapping, and
//! retiring modules without stopping the bus.

use super::{
    Bus, BusModule, DRAIN_TIMEOUT, Lifecycle, Placement, TEARDOWN_TIMEOUT, place,
    validate_module_patterns,
};
use std::sync::Arc;

struct Busy<'a> {
    bus: &'a Bus,
    name: String,
}

impl<'a> Busy<'a> {
    fn mark(bus: &'a Bus, name: &str, stage: Lifecycle) -> Result<Self, String> {
        let mut table = bus.table.write().expect("orchestrator lock");
        if let Some(stage) = table.lifecycle.get(name) {
            let what = match stage {
                Lifecycle::Installing => "installing",
                Lifecycle::Draining => "draining",
            };
            return Err(format!(
                "module `{name}` is {what}; try again when it settles"
            ));
        }
        table.lifecycle.insert(name.to_string(), stage);
        Ok(Self {
            bus,
            name: name.to_string(),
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
            .remove(&self.name);
    }
}

pub(super) async fn mount(
    bus: &Bus,
    placement: Placement,
    module: Arc<dyn BusModule>,
) -> Result<usize, String> {
    let manifest = module.manifest();
    validate_module_patterns(&manifest)?;
    bus.fits(&module, placement)?;
    let busy = Busy::mark(bus, &manifest.name, Lifecycle::Installing)?;
    if let Err(err) = module.start(bus).await {
        return Err(format!("module `{}` start failed: {err}", manifest.name));
    }
    let placed = place(
        &mut bus.table.write().expect("orchestrator lock"),
        module,
        manifest,
        placement,
    );
    drop(busy);
    placed
}

pub(crate) async fn probe(bus: &Bus, module: &Arc<dyn BusModule>) -> Result<(), String> {
    let manifest = module.manifest();
    validate_module_patterns(&manifest)?;
    let busy = Busy::mark(bus, &manifest.name, Lifecycle::Installing)?;
    if let Err(err) = module.start(bus).await {
        return Err(format!("module `{}` start failed: {err}", manifest.name));
    }
    drop(busy);
    Ok(())
}

pub(crate) fn mount_probed(
    bus: &Bus,
    placement: Placement,
    module: Arc<dyn BusModule>,
) -> Result<usize, String> {
    let manifest = module.manifest();
    validate_module_patterns(&manifest)?;
    bus.fits(&module, placement)?;
    let busy = Busy::mark(bus, &manifest.name, Lifecycle::Installing)?;
    let placed = place(
        &mut bus.table.write().expect("orchestrator lock"),
        module,
        manifest,
        placement,
    );
    drop(busy);
    placed
}

fn check_replacement(bus: &Bus, name: &str, module: &Arc<dyn BusModule>) -> Result<(), String> {
    let manifest = module.manifest();
    if manifest.name != name {
        return Err(format!(
            "replacement is named `{}`, not `{name}`",
            manifest.name
        ));
    }
    validate_module_patterns(&manifest)?;
    let table = bus.table.read().expect("orchestrator lock");
    if !table
        .modules
        .iter()
        .any(|entry| entry.manifest.name == name)
    {
        return Err(format!("module `{name}` is not mounted"));
    }
    Ok(())
}

fn replace_entry(
    bus: &Bus,
    name: &str,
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
            .find(|entry| entry.manifest.name == name)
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

fn spawn_module_retired(bus: &Bus, old: &Arc<dyn BusModule>, name: &str, reason: &str) {
    if bus.connections().is_some()
        && let Some(bundle) = old.bundle_name().map(str::to_string)
    {
        let bus = bus.clone();
        let name = name.to_string();
        let reason = reason.to_string();
        super::host::wasm_executor().spawn(async move {
            bus.broadcast(
                crate::module_channel::MODULE_RETIRED_CHANNEL,
                "",
                serde_json::json!({
                    "bundle": bundle,
                    "module": name,
                    "reason": reason,
                })
                .to_string(),
            )
            .await;
        });
    }
}

pub(super) async fn swap(bus: &Bus, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
    check_replacement(bus, name, &module)?;
    let busy = Busy::mark(bus, name, Lifecycle::Installing)?;
    if let Err(err) = module.start(bus).await {
        return Err(format!("module `{name}` start failed: {err}"));
    }
    let old = replace_entry(bus, name, module, busy);
    spawn_module_retired(bus, &old, name, "module_reloaded");
    let bus_retire = bus.clone();
    let module_name = name.to_string();
    super::host::wasm_executor().spawn(async move { retire(bus_retire, module_name, old).await });
    Ok(())
}

pub(crate) async fn swap_probed(
    bus: &Bus,
    name: &str,
    module: Arc<dyn BusModule>,
) -> Result<(), String> {
    check_replacement(bus, name, &module)?;
    let busy = Busy::mark(bus, name, Lifecycle::Installing)?;
    let old = replace_entry(bus, name, module, busy);
    spawn_module_retired(bus, &old, name, "module_reloaded");
    let bus_retire = bus.clone();
    let module_name = name.to_string();
    super::host::wasm_executor().spawn(async move { retire(bus_retire, module_name, old).await });
    Ok(())
}

pub(super) async fn unmount(bus: &Bus, name: &str) -> Result<(), String> {
    let busy = Busy::mark(bus, name, Lifecycle::Draining)?;
    let old = {
        let mut table = bus.table.write().expect("orchestrator lock");
        let Some(at) = table
            .modules
            .iter()
            .position(|entry| entry.manifest.name == name)
        else {
            return Err(format!("module `{name}` is not mounted"));
        };
        let entry = table.modules.remove(at);
        entry.module
    };
    drop(busy);
    spawn_module_retired(bus, &old, name, "module_unmounted");
    retire(bus.clone(), name.to_string(), old).await;
    Ok(())
}

async fn retire(bus: Bus, name: String, module: Arc<dyn BusModule>) {
    let _busy = Busy::mark(&bus, &name, Lifecycle::Draining).ok();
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
