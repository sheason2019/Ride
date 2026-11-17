//! The module table's lifecycle: mounting at a chosen position, swapping a
//! mounted module for a replacement, and unmounting one — without stopping the
//! bus.
//!
//! A swap runs the replacement's `init` hook first — that hook is the health
//! probe, and its failure leaves the mounted instance serving — then replaces
//! the table entry under the write lock, keeping its onion position. The old
//! instance then drains (its running calls get [`DRAIN_TIMEOUT`] to finish),
//! runs `teardown` (bounded by [`TEARDOWN_TIMEOUT`]), and is dropped, which
//! aborts its store. While a name is mid-`init` or mid-drain the table marks
//! it busy and refuses another lifecycle operation on it, so a hook calling
//! back into the host can neither race its own swap nor deadlock on it.

use super::{
    Bus, BusModule, DRAIN_TIMEOUT, Lifecycle, ModulePhase, Placement, TEARDOWN_TIMEOUT, place,
    validate_module_patterns, validate_onion_declarations,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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
    middlewares: &AtomicUsize,
    placement: Placement,
    module: Arc<dyn BusModule>,
) -> Result<usize, String> {
    let manifest = module.manifest();
    validate_module_patterns(&manifest)?;
    let schema = module.onion_schema();
    validate_onion_declarations(&manifest, &schema)?;
    // Before the probe, not after: a held position must not cost a guest's
    // `init`.
    bus.fits(&module, placement)?;
    let busy = Busy::mark(bus, &manifest.name, Lifecycle::Installing)?;
    if let Some(Err(err)) = module.init(bus).await {
        return Err(format!("module `{}` init failed: {err}", manifest.name));
    }
    let placed = place(
        &mut bus.table.write().expect("orchestrator lock"),
        middlewares,
        module,
        manifest,
        schema,
        placement,
    );
    drop(busy);
    placed
}

/// Replace the entry `name` with `module`, retiring the old instance.
pub(super) async fn swap(
    bus: &Bus,
    middlewares: &AtomicUsize,
    name: &str,
    module: Arc<dyn BusModule>,
) -> Result<(), String> {
    let manifest = module.manifest();
    if manifest.name != name {
        return Err(format!(
            "replacement is named `{}`, not `{name}`",
            manifest.name
        ));
    }
    validate_module_patterns(&manifest)?;
    let schema = module.onion_schema();
    validate_onion_declarations(&manifest, &schema)?;
    {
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
        // The old entry is skipped: a replacement may change its own core
        // exports, but must still fit everything else on the table.
        for existing in table
            .modules
            .iter()
            .filter(|entry| entry.manifest.name != name)
        {
            super::check_onion_compatibility(name, &schema, existing)?;
            if manifest.phase == ModulePhase::Core && existing.manifest.phase == ModulePhase::Core {
                super::check_single_core(name, &schema, existing)?;
            }
        }
    }
    let busy = Busy::mark(bus, name, Lifecycle::Installing)?;
    // The health probe: instantiate the replacement and let `init` speak.
    // Nothing on the table has moved, so a failure here changes nothing.
    if let Some(Err(err)) = module.init(bus).await {
        return Err(format!("module `{name}` init failed: {err}"));
    }
    let permissions = module.permissions();
    let old = {
        let mut table = bus.table.write().expect("orchestrator lock");
        let entry = table
            .modules
            .iter_mut()
            .find(|entry| entry.manifest.name == name)
            .expect("checked mounted under the busy mark");
        let old = entry.module.clone();
        shift_middlewares(middlewares, entry.manifest.phase, manifest.phase);
        entry.module = module;
        entry.manifest = manifest;
        entry.permissions = permissions;
        entry.schema = schema;
        old
    };
    // The swap has happened. Release the installing mark before spawning
    // retirement: retire takes its own draining mark on the same name.
    drop(busy);
    // Retirement must not be skipped even if the caller's future is dropped,
    // so it runs as its own task.
    let bus = bus.clone();
    let name = name.to_string();
    super::host::wasm_executor().spawn(async move { retire(bus, name, old).await });
    Ok(())
}

/// Remove the entry `name` and retire its instance. Its onion position stays
/// a hole; positions are never renumbered.
pub(super) async fn unmount(
    bus: &Bus,
    middlewares: &AtomicUsize,
    name: &str,
) -> Result<(), String> {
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
        if entry.manifest.phase != ModulePhase::Core {
            middlewares.fetch_sub(1, Ordering::AcqRel);
        }
        entry.module
    };
    drop(busy);
    let bus = bus.clone();
    let name = name.to_string();
    super::host::wasm_executor().spawn(async move { retire(bus, name, old).await });
    Ok(())
}

/// Keep the middleware count in step with a table edit. The count is what the
/// typed fast path reads on every call, so it must not take a lock there;
/// mounts and retirements move it in both directions.
fn shift_middlewares(middlewares: &AtomicUsize, old: ModulePhase, new: ModulePhase) {
    match (old != ModulePhase::Core, new != ModulePhase::Core) {
        (false, true) => {
            middlewares.fetch_add(1, Ordering::AcqRel);
        }
        (true, false) => {
            middlewares.fetch_sub(1, Ordering::AcqRel);
        }
        _ => {}
    }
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
    drop(module);
}
