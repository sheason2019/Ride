//! The module table's lifecycle: starting, probing, mounting, swapping,
//! draining, and retiring modules without stopping the bus.

use std::sync::Arc;

use super::bus::{DrainingEntry, ModuleEntry, module_key_of, spawn_observer_queue};
use super::{
    Bus, BusModule, DRAIN_TIMEOUT, Lifecycle, ModuleKey, ModuleManifest, TEARDOWN_TIMEOUT,
};

struct Busy<'a> {
    bus: &'a Bus,
    key: ModuleKey,
}

impl<'a> Busy<'a> {
    fn mark(bus: &'a Bus, key: &ModuleKey, stage: Lifecycle) -> Result<Self, String> {
        let mut table = bus.0.table.write().expect("orchestrator lock");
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
            .0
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
    let scoped = bus.scoped_for_module(&key, &manifest.capabilities);
    if let Err(err) = module.start(&scoped).await {
        return Err(format!("module `{key}` start failed: {err}"));
    }
    let placed = insert_entry(bus, module, manifest).await?;
    drop(busy);
    Ok(placed)
}

async fn insert_entry(
    bus: &Bus,
    module: Arc<dyn BusModule>,
    manifest: ModuleManifest,
) -> Result<ModuleKey, String> {
    let key = ModuleKey::new(&manifest.id);
    let permissions = module.permissions();
    let pub_tx = spawn_observer_queue(bus, key.clone(), Arc::clone(&module));
    let zenoh_subs = bus.build_decls_for_async(&key, &module, &pub_tx).await;
    let (retired, _) = tokio::sync::watch::channel(false);
    let mut table = bus.0.table.write().expect("orchestrator lock");
    if table.modules.iter().any(|entry| entry.key == key) {
        return Err(format!("module `{key}` is already mounted"));
    }
    table.modules.push(ModuleEntry {
        key: key.clone(),
        module,
        manifest,
        permissions,
        retired,
        zenoh_subs,
        pub_tx,
    });
    Ok(key)
}

pub(crate) async fn probe(bus: &Bus, module: &Arc<dyn BusModule>) -> Result<(), String> {
    let key = module_key_of(module.as_ref());
    let busy = Busy::mark(bus, &key, Lifecycle::Installing)?;
    let scoped = bus.scoped_for_module(&key, &module.manifest().capabilities);
    if let Err(err) = module.start(&scoped).await {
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
    let placed = insert_entry(bus, module, manifest).await?;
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

async fn replace_entry(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
    busy: Busy<'_>,
) -> Arc<dyn BusModule> {
    let manifest = module.manifest();
    let permissions = module.permissions();
    let new_pub_tx = spawn_observer_queue(bus, key.clone(), Arc::clone(&module));
    let new_subs = bus.build_decls_for_async(key, &module, &new_pub_tx).await;
    let (new_retired, _) = tokio::sync::watch::channel(false);
    let (old, old_retired, old_subs, old_pub_tx) = {
        let mut table = bus.0.table.write().expect("orchestrator lock");
        let entry = table
            .modules
            .iter_mut()
            .find(|entry| entry.key == *key)
            .expect("checked mounted under the busy mark");
        let old = entry.module.clone();
        let old_retired = std::mem::replace(&mut entry.retired, new_retired);
        let old_subs = std::mem::replace(&mut entry.zenoh_subs, new_subs);
        let old_pub_tx = std::mem::replace(&mut entry.pub_tx, new_pub_tx);
        entry.module = module;
        entry.manifest = manifest;
        entry.permissions = permissions;
        (old, old_retired, old_subs, old_pub_tx)
    };
    let pubsub_guards = old_subs
        .into_values()
        .flat_map(|decl| [decl.bcast_sub, decl.node_sub])
        .collect();
    let _ = old_retired.send_replace(true);
    bus.0
        .draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(DrainingEntry {
            module: Arc::clone(&old),
            _pubsub_guards: pubsub_guards,
            _pub_tx: old_pub_tx,
        });
    drop(busy);
    old
}

async fn finish_swap(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
    busy: Busy<'_>,
) -> Result<(), String> {
    let old = replace_entry(bus, key, module, busy).await;
    let bus_retire = bus.clone();
    let module_name = key.to_string();
    crate::zenoh_proto::wasm_executor()
        .spawn(async move { retire(bus_retire, module_name, old).await });
    Ok(())
}

pub(super) async fn swap(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
) -> Result<(), String> {
    check_replacement(bus, key, &module)?;
    let busy = Busy::mark(bus, key, Lifecycle::Installing)?;
    let scoped = bus.scoped_for_module(key, &module.manifest().capabilities);
    if let Err(err) = module.start(&scoped).await {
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
    let removed = {
        let mut table = bus.0.table.write().expect("orchestrator lock");
        let Some(at) = table.modules.iter().position(|entry| entry.key == *key) else {
            return Err(format!("module `{key}` is not mounted"));
        };
        table.modules.remove(at)
    };
    let _ = removed.retired.send_replace(true);
    drop(busy);
    retire(bus.clone(), key.to_string(), removed.module).await;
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
        .0
        .draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(pos) = draining
        .iter()
        .position(|e| Arc::ptr_eq(&e.module, &module))
    {
        draining.remove(pos);
    }
}
