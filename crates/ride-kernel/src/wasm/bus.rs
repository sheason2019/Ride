//! The module table, the orchestrator that owns it, and the bus it hands out.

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lifecycle {
    Installing,
    Draining,
}

#[derive(Default)]
pub(crate) struct RoutingTable {
    pub(super) role: NodeRole,
    pub(super) modules: Vec<ModuleEntry>,
    pub(super) next_order: usize,
    pub(super) lifecycle: HashMap<String, Lifecycle>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Fresh,
    At(usize),
}

pub(crate) fn place(
    table: &mut RoutingTable,
    module: Arc<dyn BusModule>,
    manifest: ModuleManifest,
    placement: Placement,
) -> Result<usize, String> {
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
    pub fn with_loader(mut self, loader: Arc<crate::bundle::ModuleLoader>) -> Self {
        self.loader = Some(loader);
        self.mount_module(Arc::new(crate::bundle::KernelBundleModule));
        self
    }

    pub fn bundle_channel(&self) -> Option<crate::bundle::channel::BundleChannel> {
        self.bundles
            .as_ref()
            .map(|state| crate::bundle::channel::BundleChannel::new(self.bus(), Arc::clone(state)))
    }

    pub fn module_dispatch_channel(&self) -> Option<crate::module_channel::ModuleDispatchChannel> {
        self.module_dispatch.as_ref().map(|state| {
            crate::module_channel::ModuleDispatchChannel::new(self.bus(), Arc::clone(state))
        })
    }
}

impl Bus {
    pub fn loader(&self) -> Option<Arc<crate::bundle::ModuleLoader>> {
        self.loader.clone()
    }

    pub fn role(&self) -> NodeRole {
        self.table.read().expect("orchestrator lock").role
    }

    pub(crate) fn fits(
        &self,
        module: &Arc<dyn BusModule>,
        placement: Placement,
    ) -> Result<(), String> {
        let manifest = module.manifest();
        let table = self.table.read().expect("orchestrator lock");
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

    pub fn lifecycle_busy(&self, name: &str) -> bool {
        self.table
            .read()
            .expect("orchestrator lock")
            .lifecycle
            .contains_key(name)
    }

    pub fn mounted_order(&self, name: &str) -> Option<usize> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.manifest.name == name)
            .map(|entry| entry.order)
    }

    pub fn mounted_modules(&self) -> Vec<String> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| entry.manifest.name.clone())
            .collect()
    }

    pub fn running_modules(&self) -> Vec<Arc<dyn BusModule>> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| Arc::clone(&entry.module))
            .collect()
    }

    pub(crate) fn remove_bundle_local(&self, bundle_name: &str) {
        self.table
            .write()
            .expect("orchestrator lock")
            .modules
            .retain(|entry| entry.module.bundle_name() != Some(bundle_name));
    }

    /// Synchronous mount for native modules or pre-probed entries.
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

    /// Mount `module` at `placement` after running its `start(ctx)` readiness probe.
    pub async fn mount(
        &self,
        placement: Placement,
        module: Arc<dyn BusModule>,
    ) -> Result<usize, String> {
        lifecycle::mount(self, placement, module).await
    }

    /// Run a not-yet-mounted module's `start(ctx)` as a health probe.
    pub(crate) async fn probe(&self, module: &Arc<dyn BusModule>) -> Result<(), String> {
        lifecycle::probe(self, module).await
    }

    pub(crate) fn mount_probed(
        &self,
        placement: Placement,
        module: Arc<dyn BusModule>,
    ) -> Result<usize, String> {
        lifecycle::mount_probed(self, placement, module)
    }

    pub async fn swap(&self, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        lifecycle::swap(self, name, module).await
    }

    pub(crate) async fn swap_probed(
        &self,
        name: &str,
        module: Arc<dyn BusModule>,
    ) -> Result<(), String> {
        lifecycle::swap_probed(self, name, module).await
    }

    pub async fn unmount(&self, name: &str) -> Result<(), String> {
        lifecycle::unmount(self, name).await
    }
}

#[derive(Clone, Default)]
pub struct Orchestrator {
    table: Arc<RwLock<RoutingTable>>,
    connections: Arc<std::sync::Mutex<Option<crate::hub::ConnectionHub>>>,
    network: Arc<NetworkHub>,
    loader: Option<Arc<crate::bundle::ModuleLoader>>,
    bundles: Option<Arc<crate::bundle::channel::BundleChannelState>>,
    module_dispatch: Option<Arc<crate::module_channel::ModuleDispatchState>>,
    draining: Arc<std::sync::Mutex<Vec<Arc<dyn BusModule>>>>,
}

#[derive(Clone)]
pub struct Bus {
    pub(super) table: Arc<RwLock<RoutingTable>>,
    pub(super) connections: Arc<std::sync::Mutex<Option<crate::hub::ConnectionHub>>>,
    pub(super) network: Arc<NetworkHub>,
    pub(super) loader: Option<Arc<crate::bundle::ModuleLoader>>,
    pub(super) draining: Arc<std::sync::Mutex<Vec<Arc<dyn BusModule>>>>,
}

impl Orchestrator {
    pub fn new() -> Self {
        Self::for_role(NodeRole::Center)
    }

    pub fn for_role(role: NodeRole) -> Self {
        let mut orchestrator = Self {
            table: Arc::new(RwLock::new(RoutingTable {
                role,
                ..RoutingTable::default()
            })),
            connections: Arc::default(),
            network: Arc::default(),
            loader: None,
            bundles: None,
            module_dispatch: None,
            draining: Arc::default(),
        };
        orchestrator.mount_module(Arc::new(crate::transport::SocketTransport::new()));
        match role {
            NodeRole::Center => {
                orchestrator
                    .mount_module(Arc::new(crate::module_channel::KernelModuleDispatch::new()));
            }
            NodeRole::Peer => {
                let state = Arc::new(crate::bundle::channel::BundleChannelState::new());
                orchestrator.mount_module(Arc::new(crate::bundle::PeerBundleModule::new(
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

    pub fn role(&self) -> NodeRole {
        self.table.read().expect("orchestrator lock").role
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
        let manifest = module.manifest();
        let mut table = self.table.write().expect("orchestrator lock");
        place(&mut table, module, manifest, Placement::Fresh).map(drop)
    }

    /// Start and mount an asynchronous module (`WasmModule`).
    pub async fn mount_and_start(&self, module: Arc<dyn BusModule>) -> Result<usize, String> {
        self.bus().mount(Placement::Fresh, module).await
    }

    pub async fn swap_module(&self, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        lifecycle::swap(&self.bus(), name, module).await
    }

    pub async fn unmount_module(&self, name: &str) -> Result<(), String> {
        lifecycle::unmount(&self.bus(), name).await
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

    pub fn bundle_sandbox_for(&self, module_name: &str) -> Option<std::path::PathBuf> {
        self.bus().bundle_sandbox_for(module_name)
    }

    pub fn module_sandbox_for(&self, bundle: &str, module: &str) -> Option<std::path::PathBuf> {
        self.bus().module_sandbox_for(bundle, module)
    }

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
    pub async fn deliver(
        &self,
        channel: &str,
        peer: &str,
        value: String,
    ) -> Result<HashMap<String, Vec<u8>>, String> {
        self.deliver_with(channel, peer, value, None).await
    }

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
            Ok(frame_id) => self.run_network_frame(chain, frame_id, 0).await,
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
        let Ok(frame_id) = self.network.begin(chain, channel, Vec::new()) else {
            self.network.close(chain);
            return;
        };
        for module in steps {
            let _ = module
                .deliver(
                    self,
                    ListenerInvocation {
                        channel: channel.to_string(),
                        chain_id: chain,
                        frame_id,
                        step_index: 0,
                    },
                )
                .await;
        }
        self.network.retire(chain);
        self.network.close(chain);
    }

    pub async fn slice_call<Req, Resp>(&self, channel: &str, req: &Req) -> Result<Resp, KernelError>
    where
        Req: serde::Serialize,
        Resp: serde::de::DeserializeOwned,
    {
        self.slice_call_with_bytes(channel, req, None)
            .await
            .map(|(response, _)| response)
    }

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

    pub fn chain_value(&self, chain: u64, key: &str) -> Option<Vec<u8>> {
        self.network.get(chain, key)
    }

    pub fn bundle_sandbox_for(&self, module_name: &str) -> Option<std::path::PathBuf> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.manifest.name == module_name)
            .and_then(|entry| entry.module.sandbox_dir())
    }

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

    /// Whether a specific `(bundle, module)` currently holds a live runtime
    /// subscription for `channel`.
    pub fn has_module_listener(&self, bundle: &str, module: &str, channel: &str) -> bool {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .any(|entry| {
                entry.manifest.name == module
                    && entry.module.bundle_name() == Some(bundle)
                    && entry.module.is_subscribed(channel)
            })
    }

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

    pub fn set_chain_value(&self, chain: u64, key: &str, value: impl Into<Vec<u8>>) {
        self.network.set(chain, key.to_string(), value.into());
    }

    pub(crate) fn connections(&self) -> Option<crate::hub::ConnectionHub> {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn run_network_frame(
        &self,
        chain_id: u64,
        frame_id: u64,
        step: usize,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let Some((module, channel)) = self
                .network
                .step(chain_id, frame_id, step)
                .map_err(|err| err.reason())?
            else {
                return Ok(());
            };
            let invocation = ListenerInvocation {
                channel,
                chain_id,
                frame_id,
                step_index: step,
            };
            module.deliver(self, invocation).await
        })
    }

    pub fn open_network(&self, chain_id: u64, channel: &str) -> Result<u64, String> {
        self.open_network_frame(chain_id, channel, false)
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
            scope_ok && entry.exports_interface(iface)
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
