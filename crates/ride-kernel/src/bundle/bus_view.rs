//! The install surface's view of the table, as `impl` blocks on [`Bus`] and
//! [`Orchestrator`].
//!
//! These are inherent impls, so they must name the types `wasm.rs` defines —
//! which is why they read `self.table` and `self.middlewares` directly instead
//! of going through getters that would then live here too. `wasm.rs` includes
//! this file with `#[path]`, so the file counts against `bundle/`'s budget
//! rather than the frozen file's, while the code stays where it can see the
//! table.
//!
//! Two of these are read-only questions a caller cannot answer for itself
//! (`mounted_order`, `lifecycle_busy`); the rest are the lifecycle's async
//! operations, re-exposed on the bus so the install surface — which holds a
//! `Bus`, never an `Orchestrator` — can drive them.

use super::*;

/// Where a mounting module takes its onion position.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// The next free position. A fresh mount, and the only thing a module
    /// mounted for the first time can want.
    Fresh,
    /// The position the module held before it was disabled. Positions are never
    /// renumbered, so a bundle that comes back must come back to its own hole:
    /// at the end of the chain it would see a different set of listeners around
    /// it.
    At(usize),
}

/// Put `module` on `table` at `placement`, running every check that decides
/// whether it may be there at all.
///
/// This is the only place an entry reaches the table — a fresh mount, a
/// re-enable, and a swap all end here, which is why the checks cannot drift
/// apart between them. `count_middleware` moves the counter the typed fast path
/// reads without a lock. Two modules may not share a name: network channel
/// uniqueness rests on that plus each module's `listens` declaration.
pub(crate) fn place(
    table: &mut RoutingTable,
    middlewares: &AtomicUsize,
    module: Arc<dyn BusModule>,
    manifest: ModuleManifest,
    placement: Placement,
) -> Result<usize, String> {
    if manifest.target != table.target {
        return Err(format!("module `{}` serves another target", manifest.name));
    }
    if table
        .modules
        .iter()
        .any(|entry| entry.manifest.name == manifest.name)
    {
        return Err(format!("module `{}` is already mounted", manifest.name));
    }
    let order = match placement {
        Placement::At(order) => {
            if let Some(taken) = table.modules.iter().find(|entry| entry.order == order) {
                return Err(format!(
                    "position {order} is held by module `{}`",
                    taken.manifest.name
                ));
            }
            // Reserve it, so a later fresh mount cannot take the same number.
            table.next_order = table.next_order.max(order + 1);
            order
        }
        Placement::Fresh => {
            let order = table.next_order;
            table.next_order += 1;
            order
        }
    };
    if manifest.phase != ModulePhase::Core {
        middlewares.fetch_add(1, Ordering::AcqRel);
    }
    let permissions = module.permissions();
    table.modules.push(ModuleEntry {
        module,
        manifest,
        permissions,
        order,
    });
    Ok(order)
}

impl Orchestrator {
    /// Give this orchestrator the install surface: every bus it hands out can
    /// then install, enable, and remove code bundles.
    pub fn with_loader(mut self, loader: Arc<crate::bundle::ModuleLoader>) -> Self {
        self.loader = Some(loader);
        self
    }
}

impl Bus {
    /// The install surface's driver, when this bus can install bundles.
    pub fn loader(&self) -> Option<Arc<crate::bundle::ModuleLoader>> {
        self.loader.clone()
    }

    /// Which engine this bus is serving, when one is mounted: the first
    /// mounted module that names an engine. `/api/version` reads this — the
    /// one place that can tell a caller what is actually running, because
    /// the table is where the swap happened. A module names an engine only
    /// when the host prepared it as one, so any module may answer, and a
    /// bundle whose modules stop all being the engine needs no rename here.
    pub fn running_engine(&self) -> Option<EngineIdentity> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find_map(|entry| entry.module.engine_identity())
    }

    /// Whether `module` could take `placement` right now, without touching the
    /// table. The async mounts ask this *before* a guest's `init` runs: an
    /// `init` that only leads to "this position is taken" is a probe spent on
    /// nothing, and a bundle's `init` is where real work happens.
    pub(crate) fn fits(
        &self,
        module: &Arc<dyn BusModule>,
        placement: Placement,
    ) -> Result<(), String> {
        let manifest = module.manifest();
        let table = self.table.read().expect("orchestrator lock");
        if manifest.target != table.target {
            return Err(format!("module `{}` serves another target", manifest.name));
        }
        if let Placement::At(order) = placement
            && let Some(taken) = table.modules.iter().find(|entry| entry.order == order)
        {
            return Err(format!(
                "position {order} is held by module `{}`",
                taken.manifest.name
            ));
        }
        if table
            .modules
            .iter()
            .any(|entry| entry.manifest.name == manifest.name)
        {
            return Err(format!("module `{}` is already mounted", manifest.name));
        }
        Ok(())
    }

    /// Whether `name` is mid-`init` or mid-drain: the window in which any
    /// lifecycle operation on it is refused. A caller that has just returned
    /// from a swap cannot assume this is false.
    pub fn lifecycle_busy(&self, name: &str) -> bool {
        self.table
            .read()
            .expect("orchestrator lock")
            .lifecycle
            .contains_key(name)
    }

    /// The onion position a mounted module holds, for a bundle that has to
    /// come back to where it was.
    pub fn mounted_order(&self, name: &str) -> Option<usize> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.manifest.name == name)
            .map(|entry| entry.order)
    }

    /// The mounted module names, in onion order: what a `bundle` resource
    /// answers, and what the install surface asks before it decides whether a
    /// code bundle's dependencies are satisfied.
    pub fn mounted_modules(&self) -> Vec<String> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| entry.manifest.name.clone())
            .collect()
    }

    /// The mounted modules themselves, in onion order: what a graceful close
    /// says goodbye to.
    pub fn running_modules(&self) -> Vec<Arc<dyn BusModule>> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| Arc::clone(&entry.module))
            .collect()
    }

    /// Put `module` on the table without running its `init` hook, at
    /// `placement`. This is the synchronous mount, and the kernel boot is its
    /// only caller: a boot never ran a guest's `init` before, and the client
    /// orchestrator (which boots from a lazily initialised static) has no
    /// install surface at all.
    pub fn mount_local(
        &self,
        placement: Placement,
        module: Arc<dyn BusModule>,
    ) -> Result<usize, String> {
        let manifest = module.manifest();
        place(
            &mut self.table.write().expect("orchestrator lock"),
            &self.middlewares,
            module,
            manifest,
            placement,
        )
    }

    /// Mount `module` at `placement` with its `init` hook as the health probe,
    /// for everything that happens while the daemon runs: an install, a
    /// re-enable. Answers the position it landed at.
    pub async fn mount(
        &self,
        placement: Placement,
        module: Arc<dyn BusModule>,
    ) -> Result<usize, String> {
        lifecycle::mount(self, &self.middlewares, placement, module).await
    }

    /// Replace the mounted module `name` with `module`: its `init` runs first
    /// and a failure keeps the old instance serving, which is what makes an
    /// upgrade safe to attempt.
    pub async fn swap(&self, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        lifecycle::swap(self, &self.middlewares, name, module).await
    }

    /// Unmount `name`: its routes answer not-found from here on, and the
    /// instance retires in the background. Its onion position stays a hole.
    pub async fn unmount(&self, name: &str) -> Result<(), String> {
        lifecycle::unmount(self, &self.middlewares, name).await
    }
}
