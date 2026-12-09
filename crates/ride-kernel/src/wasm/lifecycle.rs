//! The module table's lifecycle: mounting at a chosen position, swapping a
//! mounted module for a replacement, and unmounting one — without stopping the
//! bus.
//!
//! A swap places an instance whose `init` health probe already ran in the
//! caller (see [`probe`] / [`swap_probed`]) — the probe's failure leaves the
//! mounted instance serving — then replaces the table entry under the write
//! lock, keeping its onion position. The old
//! instance then drains (its running calls get [`DRAIN_TIMEOUT`] to finish),
//! runs `teardown` (bounded by [`TEARDOWN_TIMEOUT`]), and is dropped, which
//! aborts its store. While a name is mid-`init` or mid-drain the table marks
//! it busy and refuses another lifecycle operation on it, so a hook calling
//! back into the host can neither race its own swap nor deadlock on it.

use super::{
    Bus, BusModule, DRAIN_TIMEOUT, Lifecycle, Placement, TEARDOWN_TIMEOUT, place,
    validate_module_patterns,
};
use std::sync::Arc;

/// Marks `name` busy for the duration of a lifecycle operation. Dropping the
/// guard clears the mark even when the operation failed or was cancelled.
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

/// Mount `module` at `placement`, running its `init` hook first as the health
/// probe: an instance that cannot start never reaches the table.
///
/// The two placements differ only in where the entry lands — a re-enable must
/// return to the hole it left, because positions are never renumbered and the
/// end of the onion is a different set of listeners around it. Everything that
/// decides whether it may land at all lives in [`super::place`], so the async
/// and synchronous mounts cannot drift apart.
///
/// A name still draining refuses this the same way any mount does: the old
/// instance has not finished its `teardown`, and mounting over it would race
/// the store it is tearing down. That refusal is the caller's answer, not
/// something this function waits out.
pub(super) async fn mount(
    bus: &Bus,
    placement: Placement,
    module: Arc<dyn BusModule>,
) -> Result<usize, String> {
    let manifest = module.manifest();
    validate_module_patterns(&manifest)?;
    // Before the probe, not after: a held position must not cost a guest's
    // `init`.
    bus.fits(&module, placement)?;
    let busy = Busy::mark(bus, &manifest.name, Lifecycle::Installing)?;
    if let Some(Err(err)) = module.init(bus).await {
        return Err(format!("module `{}` init failed: {err}", manifest.name));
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

/// Run `init` on an instance that is not on the table yet, purely as a health
/// probe. The busy mark covers the init, so a concurrent swap or unmount of the
/// same name is refused while it runs, exactly as for a normal mount.
///
/// The caller owns the probed instance: it must place it with [`mount_probed`]
/// / [`swap_probed`], or tear it down if the probe failed later in the batch.
pub(crate) async fn probe(bus: &Bus, module: &Arc<dyn BusModule>) -> Result<(), String> {
    let manifest = module.manifest();
    validate_module_patterns(&manifest)?;
    let busy = Busy::mark(bus, &manifest.name, Lifecycle::Installing)?;
    if let Some(Err(err)) = module.init(bus).await {
        return Err(format!("module `{}` init failed: {err}", manifest.name));
    }
    drop(busy);
    Ok(())
}

/// Place an instance whose `init` already ran in [`probe`], without probing it
/// a second time. A failed placement leaves the caller holding an instance it
/// must tear down.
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

/// The checks both swap paths share: the replacement must be named `name`,
/// be a legal manifest, and serve this table's target.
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
    if manifest.target != table.target {
        return Err(format!("module `{name}` serves another target"));
    }
    Ok(())
}

/// The table half of a swap. `busy` is the mark the caller took — for a
/// probing swap it covers the `init` as well as this write — and is dropped
/// here before the old instance's retirement is spawned.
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
    // The old instance leaves the table but its in-flight streams still speak
    // to it until the retirement below finishes.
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

/// Replace the entry `name` with `module`, running its `init` first as the
/// health probe. A failure changes nothing on the table.
pub(super) async fn swap(bus: &Bus, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
    check_replacement(bus, name, &module)?;
    let busy = Busy::mark(bus, name, Lifecycle::Installing)?;
    if let Some(Err(err)) = module.init(bus).await {
        return Err(format!("module `{name}` init failed: {err}"));
    }
    let old = replace_entry(bus, name, module, busy);
    spawn_module_retired(bus, &old, name, "module_reloaded");
    let bus_retire = bus.clone();
    let module_name = name.to_string();
    super::host::wasm_executor().spawn(async move { retire(bus_retire, module_name, old).await });
    Ok(())
}

/// Replace the entry with an instance whose `init` already ran in [`probe`],
/// skipping the second health probe.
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

/// Remove the entry `name` and retire its instance. Its onion position stays
/// a hole; positions are never renumbered.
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
    let bus_retire = bus.clone();
    let module_name = name.to_string();
    super::host::wasm_executor().spawn(async move { retire(bus_retire, module_name, old).await });
    Ok(())
}

/// Drain the retired instance's running calls, give its `teardown` hook a
/// bounded turn, then drop it — the drop aborts its store. The busy mark is
/// held throughout, so a fresh mount of the same name waits for the old
/// instance to be fully gone.
async fn retire(bus: Bus, name: String, module: Arc<dyn BusModule>) {
    // Hold the draining mark so a fresh mount/swap of this name waits until
    // the old instance is fully gone. A collision here would mean another
    // lifecycle operation raced in; it cannot happen on the paths above
    // (their marks are dropped before this task spawns), but if it ever
    // does, the instance still retires — only the mark is not ours.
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
