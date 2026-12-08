//! The module table, the orchestrator that owns it, and the bus it hands out:
//! what is mounted, in what onion order, which names are mid-lifecycle, the
//! network hub every chain runs through, and the install surface's driver.
//!
//! A [`Bus`] is a clone of what an [`Orchestrator`] holds, so a module given
//! one speaks to the same table, the same chains, and the same draining list
//! the orchestrator does — a swap is visible to every clone at once.
//!
//! The install surface's operations live here too: they are inherent `impl`
//! blocks on these two types, so they must name the fields this file defines,
//! and reading them here is what keeps `bundle/` from reaching into a table it
//! does not own.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use super::*;

#[derive(Clone)]
pub(crate) struct ModuleEntry {
    pub(super) module: Arc<dyn BusModule>,
    pub(super) manifest: ModuleManifest,
    pub(super) permissions: BundlePermissions,
    pub(super) order: usize,
}

/// A module name mid-`init` or mid-drain: while it is in this set the host
/// refuses another swap or unmount of it, so a hook can never race the table
/// change it belongs to (or call back into its own retirement).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lifecycle {
    Installing,
    Draining,
}

#[derive(Default)]
pub(crate) struct RoutingTable {
    pub(super) target: ModuleTarget,
    pub(super) modules: Vec<ModuleEntry>,
    /// The next stable onion position. Mounts take one, swaps keep theirs,
    /// removals leave a hole: positions are never renumbered.
    pub(super) next_order: usize,
    pub(super) lifecycle: HashMap<String, Lifecycle>,
}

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
/// apart between them. Two modules may not share a name: network channel
/// uniqueness rests on that plus each module's `listens` declaration.
pub(crate) fn place(
    table: &mut RoutingTable,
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
        // The far end of the bundle channel needs a loader to do anything, so
        // it mounts with one. A loader-less orchestrator (a unit test's) has
        // no disk to answer from, and no channel to answer on.
        self.mount_module(Arc::new(crate::bundle::KernelBundleModule));
        self
    }

    /// The client's end of the bundle channel, when this orchestrator has one.
    pub fn bundle_channel(&self) -> Option<crate::bundle::channel::BundleChannel> {
        self.bundles
            .as_ref()
            .map(|state| crate::bundle::channel::BundleChannel::new(self.bus(), Arc::clone(state)))
    }

    /// The client's end of the generic scoped module dispatch channel.
    pub fn module_dispatch_channel(&self) -> Option<crate::module_channel::ModuleDispatchChannel> {
        self.module_dispatch.as_ref().map(|state| {
            crate::module_channel::ModuleDispatchChannel::new(self.bus(), Arc::clone(state))
        })
    }
}

impl Bus {
    /// The install surface's driver, when this bus can install bundles.
    pub fn loader(&self) -> Option<Arc<crate::bundle::ModuleLoader>> {
        self.loader.clone()
    }

    /// Which engine this bus is serving, when one is mounted: the first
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

    /// Runs every mounted module's `init` hook after a cold boot. The
    /// synchronous mount does not run hooks, so this is where a freshly booted
    /// daemon lets each module open what it serves — the same hook a swap
    /// runs as its health probe. An error refuses the boot.
    pub async fn init_all(&self) -> Result<(), String> {
        for module in self.running_modules() {
            if let Some(Err(err)) = module.init(self).await {
                return Err(format!(
                    "module `{}` init failed: {err}",
                    module.manifest().name
                ));
            }
        }
        Ok(())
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
        lifecycle::mount(self, placement, module).await
    }

    /// Run a not-yet-mounted module's `init` as a health probe. Used by a staged
    /// install, which places the same instance afterwards without probing twice.
    pub(crate) async fn probe(&self, module: &Arc<dyn BusModule>) -> Result<(), String> {
        lifecycle::probe(self, module).await
    }

    /// Place an instance whose `init` already ran in [`Self::probe`].
    pub(crate) fn mount_probed(
        &self,
        placement: Placement,
        module: Arc<dyn BusModule>,
    ) -> Result<usize, String> {
        lifecycle::mount_probed(self, placement, module)
    }

    /// Replace the mounted module `name` with `module`: its `init` runs first
    /// and a failure keeps the old instance serving.
    pub async fn swap(&self, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        lifecycle::swap(self, name, module).await
    }

    /// Replace an instance with one whose `init` already ran in [`Self::probe`].
    pub(crate) async fn swap_probed(
        &self,
        name: &str,
        module: Arc<dyn BusModule>,
    ) -> Result<(), String> {
        lifecycle::swap_probed(self, name, module).await
    }

    /// Unmount `name`: its routes answer not-found from here on, and the
    /// instance retires in the background. Its onion position stays a hole.
    pub async fn unmount(&self, name: &str) -> Result<(), String> {
        lifecycle::unmount(self, name).await
    }
}

/// The pure microkernel orchestrator.
#[derive(Clone, Default)]
pub struct Orchestrator {
    table: Arc<RwLock<RoutingTable>>,
    connections: Arc<std::sync::Mutex<Option<crate::hub::ConnectionHub>>>,
    network: Arc<NetworkHub>,
    loader: Option<Arc<crate::bundle::ModuleLoader>>,
    /// The client's end of the bundle channel, when this orchestrator is a
    /// client's: the watch a screen draws and the pending RPCs.
    bundles: Option<Arc<crate::bundle::channel::BundleChannelState>>,
    /// The client's end of the generic scoped module dispatch channel.
    module_dispatch: Option<Arc<crate::module_channel::ModuleDispatchState>>,
    /// Modules swapped out but still draining, shared by every [`Bus`] this
    /// orchestrator hands out (see `Bus::draining`).
    draining: Arc<std::sync::Mutex<Vec<Arc<dyn BusModule>>>>,
}

/// Handle to the [`Orchestrator`]'s message and stream bus.
#[derive(Clone)]
pub struct Bus {
    pub(super) table: Arc<RwLock<RoutingTable>>,
    pub(super) connections: Arc<std::sync::Mutex<Option<crate::hub::ConnectionHub>>>,
    pub(super) network: Arc<NetworkHub>,
    /// The install surface's driver; absent on a bus nobody may install from.
    pub(super) loader: Option<Arc<crate::bundle::ModuleLoader>>,
    /// Modules swapped out but still draining. They are off the table — new
    /// business goes to the replacement — but a callback chain (one whose
    /// emitter marked it so, see `open_network`) still reaches them: the
    /// stream a turn opened before the swap is the drain's own business, and
    /// its packets name the instance that owns them. Shared with the
    /// orchestrator, so every bus clone sees the same list.
    pub(super) draining: Arc<std::sync::Mutex<Vec<Arc<dyn BusModule>>>>,
}

impl Orchestrator {
    pub fn new() -> Self {
        Self::for_target(ModuleTarget::Kernel)
    }

    pub fn for_client() -> Self {
        Self::for_target(ModuleTarget::Client)
    }

    pub fn for_target(target: ModuleTarget) -> Self {
        let mut orchestrator = Self {
            table: Arc::new(RwLock::new(RoutingTable {
                target,
                ..RoutingTable::default()
            })),
            connections: Arc::default(),
            network: Arc::default(),
            loader: None,
            bundles: None,
            module_dispatch: None,
            draining: Arc::default(),
        };
        // The host owns the sockets in either subject, so every orchestrator
        // carries the transport that writes a guest's frames to them.
        orchestrator.mount_module(Arc::new(crate::transport::SocketTransport::for_target(
            target,
        )));
        match target {
            ModuleTarget::Kernel => {
                orchestrator
                    .mount_module(Arc::new(crate::module_channel::KernelModuleDispatch::new()));
            }
            ModuleTarget::Client => {
                // A client owns the near end of the bundle and module dispatch channels.
                let state = Arc::new(crate::bundle::channel::BundleChannelState::new());
                orchestrator.mount_module(Arc::new(crate::bundle::ClientBundleModule::new(
                    Arc::clone(&state),
                )));
                orchestrator.bundles = Some(state);

                let dispatch_state = Arc::new(crate::module_channel::ModuleDispatchState::new());
                orchestrator.mount_module(Arc::new(
                    crate::module_channel::ClientModuleDispatch::new(Arc::clone(&dispatch_state)),
                ));
                orchestrator.module_dispatch = Some(dispatch_state);
            }
        }
        orchestrator
    }

    pub fn target(&self) -> ModuleTarget {
        self.table.read().expect("orchestrator lock").target
    }

    pub fn with_module(self, module: impl BusModule) -> Self {
        self.mount_module(Arc::new(module));
        self
    }

    pub fn mount_module(&self, module: Arc<dyn BusModule>) {
        if let Err(err) = self.try_mount_module(module) {
            panic!("{err}");
        }
    }

    pub fn try_mount_module(&self, module: Arc<dyn BusModule>) -> Result<(), String> {
        // A module aimed at the other target is not this table's business: it
        // mounts on its own, and skipping it here is not a failure.
        let manifest = module.manifest();
        if manifest.target != self.target() {
            return Ok(());
        }
        let mut table = self.table.write().expect("orchestrator lock");
        place(&mut table, module, manifest, Placement::Fresh).map(drop)
    }

    /// Replace the mounted module `name` with `module`: run the replacement's
    /// `init` first (its failure keeps the old instance serving), swap the
    /// table entry atomically in place, then drain, `teardown`, and abort the
    /// old instance in the background.
    pub async fn swap_module(&self, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        let bus = self.bus();
        lifecycle::swap(&bus, name, module).await
    }

    /// Remove the mounted module `name` from the table at once — its routes
    /// answer not-found from here on — then drain, `teardown`, and abort the
    /// instance in the background. Its onion position stays a hole.
    pub async fn unmount_module(&self, name: &str) -> Result<(), String> {
        let bus = self.bus();
        lifecycle::unmount(&bus, name).await
    }

    pub fn bus(&self) -> Bus {
        Bus {
            table: Arc::clone(&self.table),
            connections: Arc::clone(&self.connections),
            network: Arc::clone(&self.network),
            loader: self.loader.clone(),
            draining: Arc::clone(&self.draining),
        }
    }

    /// The host sandbox a mounted module's `/bundle` mount resolves to.
    pub fn bundle_sandbox_for(&self, module_name: &str) -> Option<std::path::PathBuf> {
        self.bus().bundle_sandbox_for(module_name)
    }

    /// The host sandbox a specific `(bundle, module)` resolves to.
    pub fn module_sandbox_for(&self, bundle: &str, module: &str) -> Option<std::path::PathBuf> {
        self.bus().module_sandbox_for(bundle, module)
    }

    /// Create the shared connection hub up front, before any module has
    /// instantiated. A client must be able to dial its daemon even with no
    /// bundle installed yet (it may need the link to fetch one), so the hub
    /// cannot depend on the first Wasm instantiation to come into existence.
    /// The same `get_or_insert_with` as the store's host context is used, so a
    /// later instantiation keeps this exact hub and its registered links.
    pub(crate) fn init_connections(
        &self,
        auth: Option<crate::auth::ClientCredential>,
        takeover: Option<crate::host::RidePaths>,
    ) -> crate::hub::ConnectionHub {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| crate::hub::ConnectionHub::new(auth, takeover))
            .clone()
    }

    /// The shared connection hub once the core module has instantiated.
    pub fn connections(&self) -> Option<crate::hub::ConnectionHub> {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

pub(crate) fn phase_rank(phase: ModulePhase) -> u8 {
    match phase {
        ModulePhase::Intercept => 0,
        ModulePhase::Extension => 1,
        ModulePhase::Core => 2,
    }
}

impl Bus {
    /// Run the chain one inbound socket request opens: every listener that
    /// declared `channel` sees `peer` and the request's text in its context.
    /// The chain's final bytes come back with the result — a host-side
    /// observer reads what the listeners wrote (a lifecycle hook's proof).
    pub async fn deliver(
        &self,
        channel: &str,
        peer: &str,
        value: String,
    ) -> Result<HashMap<String, Vec<u8>>, String> {
        self.deliver_with(channel, peer, value, None).await
    }

    /// Deliver a request directly to one addressed `(bundle, module)` without
    /// allowing unrelated modules to intercept `channel`.
    pub async fn deliver_to_module(
        &self,
        bundle: &str,
        module: &str,
        channel: &str,
        peer: &str,
        value: String,
    ) -> Result<HashMap<String, Vec<u8>>, String> {
        self.deliver_inner(channel, peer, value, None, None, Some((bundle, module)))
            .await
    }

    /// Deliver a request directly to `(target_bundle, target_module)` while
    /// stamping `(caller_bundle, caller_module)` onto the chain unforgeably.
    #[allow(
        clippy::too_many_arguments,
        reason = "scoped bus delivery pairs caller and target addresses with channel payload"
    )]
    pub async fn deliver_scoped(
        &self,
        caller_bundle: &str,
        caller_module: &str,
        target_bundle: &str,
        target_module: &str,
        channel: &str,
        peer: &str,
        value: String,
        bytes: Option<Vec<u8>>,
    ) -> Result<HashMap<String, Vec<u8>>, String> {
        self.deliver_inner(
            channel,
            peer,
            value,
            bytes,
            Some((caller_bundle, caller_module)),
            Some((target_bundle, target_module)),
        )
        .await
    }

    /// `deliver` with an optional raw byte value carried alongside the request.
    async fn deliver_with(
        &self,
        channel: &str,
        peer: &str,
        value: String,
        bytes: Option<Vec<u8>>,
    ) -> Result<HashMap<String, Vec<u8>>, String> {
        self.deliver_inner(channel, peer, value, bytes, None, None)
            .await
    }

    async fn deliver_inner(
        &self,
        channel: &str,
        peer: &str,
        value: String,
        bytes: Option<Vec<u8>>,
        caller: Option<(&str, &str)>,
        target: Option<(&str, &str)>,
    ) -> Result<HashMap<String, Vec<u8>>, String> {
        let chain = self.network.open();
        let (caller_bundle, caller_module) = caller.unwrap_or(("host", "host"));
        self.network.set(
            chain,
            CHAIN_CALLER_BUNDLE.to_string(),
            caller_bundle.as_bytes().to_vec(),
        );
        self.network.set(
            chain,
            CHAIN_CALLER_MODULE.to_string(),
            caller_module.as_bytes().to_vec(),
        );
        if let Some((bundle, module)) = target {
            self.network.set(
                chain,
                CHAIN_TARGET_BUNDLE.to_string(),
                bundle.as_bytes().to_vec(),
            );
            self.network.set(
                chain,
                CHAIN_TARGET_MODULE.to_string(),
                module.as_bytes().to_vec(),
            );
        }
        self.network
            .set(chain, CHAIN_PEER.to_string(), peer.as_bytes().to_vec());
        self.network
            .set(chain, CHAIN_REQUEST.to_string(), value.into_bytes());
        if let Some(bytes) = bytes {
            self.network.set(chain, CHAIN_BYTES.to_string(), bytes);
        }
        let out = match self.open_network(chain, channel) {
            Ok(()) => self.run_network(chain, 0).await,
            Err(err) => Err(err),
        };
        self.network.retire(chain);
        let bytes = self
            .network
            .chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&chain)
            .map(|live| std::mem::take(&mut live.kv))
            .unwrap_or_default();
        self.network.close(chain);
        out.map(|()| bytes)
    }

    /// Fan a host-side lifecycle event out to *every* listener that declared
    /// `channel`, draining instances included. A connection event is an
    /// announcement, not a request: one listener declining to call `ctx.next()`
    /// must not keep the others from hearing it. Each listener runs to its own
    /// completion, so a single failure is ignored rather than propagated.
    pub async fn broadcast(&self, channel: &str, peer: &str, value: String) {
        let chain = self.network.open();
        self.network
            .set(chain, CHAIN_CALLER_BUNDLE.to_string(), b"host".to_vec());
        self.network
            .set(chain, CHAIN_CALLER_MODULE.to_string(), b"host".to_vec());
        self.network
            .set(chain, CHAIN_PEER.to_string(), peer.as_bytes().to_vec());
        self.network
            .set(chain, CHAIN_REQUEST.to_string(), value.into_bytes());
        self.network
            .set(chain, CHAIN_CALLBACK.to_string(), b"1".to_vec());
        let steps = match self.network_steps(channel, true) {
            Ok(steps) => steps,
            Err(_) => {
                self.network.retire(chain);
                self.network.close(chain);
                return;
            }
        };
        for module in steps {
            let _ = module
                .invoke_listener(
                    self,
                    ListenerInvocation {
                        channel: channel.to_string(),
                        chain_id: chain,
                    },
                )
                .await;
        }
        self.network.retire(chain);
        self.network.close(chain);
    }

    /// Call a guest slice by channel: serialize the request into the chain's
    /// request value, deliver it, and decode the listener's `response` write-back.
    pub async fn slice_call<Req, Resp>(&self, channel: &str, req: &Req) -> Result<Resp, KernelError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        self.slice_call_with_bytes(channel, req, None)
            .await
            .map(|(response, _)| response)
    }

    /// `slice_call` with a raw byte channel alongside the JSON request. Used for
    /// zip/blobs that must not be written through a temp file in the host's
    /// filesystem just to cross the guest boundary.
    pub async fn slice_call_with_bytes<Req, Resp>(
        &self,
        channel: &str,
        req: &Req,
        bytes: Option<Vec<u8>>,
    ) -> Result<(Resp, Option<Vec<u8>>), KernelError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        let request = serde_json::to_vec(req).map_err(|e| KernelError::internal(e.to_string()))?;
        let request =
            String::from_utf8(request).map_err(|e| KernelError::internal(e.to_string()))?;
        let mut kv = self
            .deliver_with(channel, "peer", request, bytes)
            .await
            .map_err(KernelError::internal)?;
        let raw = kv.remove("response").ok_or_else(|| {
            KernelError::internal(format!("channel `{channel}` wrote no response"))
        })?;
        let response =
            serde_json::from_slice(&raw).map_err(|e| KernelError::internal(e.to_string()))?;
        Ok((response, kv.remove(CHAIN_BYTES)))
    }

    /// What a chain holds under `key`: how a native listener reads the bytes a
    /// guest wrote before entering it.
    pub fn chain_value(&self, chain: u64, key: &str) -> Option<Vec<u8>> {
        self.network.get(chain, key)
    }

    /// The host sandbox a module's `/bundle` mount resolves to, looked up by
    /// module name instead of a hard-coded bundle name.
    pub fn bundle_sandbox_for(&self, module_name: &str) -> Option<std::path::PathBuf> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.manifest.name == module_name)
            .and_then(|entry| entry.module.sandbox_dir())
    }

    /// The host sandbox a specific `(bundle, module)` resolves to.
    pub fn module_sandbox_for(&self, bundle: &str, module: &str) -> Option<std::path::PathBuf> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| {
                entry.manifest.name == module && entry.module.bundle_name() == Some(bundle)
            })
            .and_then(|entry| entry.module.sandbox_dir())
    }

    /// Whether a specific `(bundle, module)` is currently mounted on this bus.
    pub fn has_module(&self, bundle: &str, module: &str) -> bool {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .any(|entry| {
                entry.manifest.name == module && entry.module.bundle_name() == Some(bundle)
            })
    }

    /// Whether a specific `(bundle, module)` is mounted and declares `channel`
    /// in its `listens` set.
    pub fn has_module_listener(&self, bundle: &str, module: &str, channel: &str) -> bool {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .any(|entry| {
                entry.manifest.name == module
                    && entry.module.bundle_name() == Some(bundle)
                    && entry.manifest.listens.iter().any(|item| item == channel)
            })
    }

    /// Whether an optional emit has nobody listening: the host completes it as
    /// a no-op instead of reporting "no listener declares channel".
    pub(crate) fn optional_has_no_listener(
        &self,
        chain_id: u64,
        channel: &str,
        reaches_draining: bool,
    ) -> Result<bool, String> {
        let target = self.target_of(chain_id);
        let target_ref = target
            .as_ref()
            .map(|(bundle, module)| (bundle.as_str(), module.as_str()));
        Ok(self.chain_value(chain_id, CHAIN_OPTIONAL).is_some()
            && self
                .network_steps_for(channel, reaches_draining, target_ref)
                .map_err(|err| err.reason())?
                .is_empty())
    }

    /// Write a value into a live chain. A native listener uses this to hand a
    /// (possibly rewritten) `response` back to the emitter, the same way a
    /// guest listener does through its borrowed context.
    pub fn set_chain_value(&self, chain: u64, key: &str, value: impl Into<Vec<u8>>) {
        self.network.set(chain, key.to_string(), value.into());
    }

    /// Where a live chain stands: the step a native listener's `next` resumes
    /// at, after the listener that is currently running.
    pub fn chain_cursor(&self, chain: u64) -> Result<usize, KernelError> {
        self.network.cursor(chain)
    }

    /// The socket hub an upgraded connection registered on, for the transport
    /// that writes a guest's frames to it.
    pub(crate) fn connections(&self) -> Option<crate::hub::ConnectionHub> {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Run one chain from `step`: the listener there runs to completion, and if
    /// it calls `ctx.next()` this recurses into the following one before that
    /// `next` returns, which is what gives each listener its post phase.
    pub async fn run_network(&self, chain_id: u64, step: usize) -> Result<(), String> {
        let Some((module, channel)) = self
            .network
            .step(chain_id, step)
            .map_err(|err| err.reason())?
        else {
            return Ok(());
        };
        let invocation = ListenerInvocation { channel, chain_id };
        let bus = self.clone();
        module.invoke_listener(&bus, invocation).await
    }

    /// Arm `chain_id` to walk `channel`'s listeners from the start. A request
    /// goes to the instances mounted now; only a callback — an event for a
    /// stream an instance already owns — also reaches the ones draining.
    pub fn open_network(&self, chain_id: u64, channel: &str) -> Result<(), String> {
        self.open_network_steps(chain_id, channel, false)
    }

    fn modules(&self) -> Vec<Arc<dyn BusModule>> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| entry.module.clone())
            .collect()
    }

    pub async fn run_instance<T: Send + 'static>(
        &self,
        iface: &str,
        task: InstanceTask,
    ) -> Result<T, KernelError> {
        self.run_selected_instance(None, iface, task).await
    }

    pub async fn run_module_instance<T: Send + 'static>(
        &self,
        bundle: &str,
        module: &str,
        iface: &str,
        task: InstanceTask,
    ) -> Result<T, KernelError> {
        self.run_selected_instance(Some((bundle, module)), iface, task)
            .await
    }

    async fn run_selected_instance<T: Send + 'static>(
        &self,
        scope: Option<(&str, &str)>,
        iface: &str,
        task: InstanceTask,
    ) -> Result<T, KernelError> {
        let module = self.modules().into_iter().find(|entry| {
            let scope_ok = match scope {
                Some((bundle, module_name)) => {
                    entry.bundle_name() == Some(bundle) && entry.manifest().name == module_name
                }
                None => true,
            };
            scope_ok
                && entry
                    .manifest()
                    .accepts
                    .iter()
                    .any(|accept| wit_interface_matches(accept, iface))
        });
        let Some(module) = module else {
            return Err(KernelError::not_found(iface));
        };
        let boxed = module.run_instance(self, task).await?;
        boxed
            .downcast::<T>()
            .map(|value| *value)
            .map_err(|_| KernelError::internal("instance result type mismatch"))
    }
}
