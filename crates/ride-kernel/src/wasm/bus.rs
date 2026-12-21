//! The module table, orchestrator, and cloned `Bus` handle.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use super::dispatch::ObserverHub;
use super::*;

#[derive(Clone)]
pub(crate) struct ModuleEntry {
    pub(super) key: ModuleKey,
    pub(super) module: Arc<dyn BusModule>,
    pub(super) manifest: ModuleManifest,
    pub(super) permissions: BundlePermissions,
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
    pub(super) lifecycle: HashMap<ModuleKey, Lifecycle>,
}

pub(crate) fn module_key_of(module: &dyn BusModule) -> ModuleKey {
    ModuleKey::new(module.manifest().id)
}

pub(crate) fn place(
    table: &mut RoutingTable,
    module: Arc<dyn BusModule>,
    manifest: ModuleManifest,
) -> Result<ModuleKey, String> {
    let key = ModuleKey::new(&manifest.id);
    if table.modules.iter().any(|entry| entry.key == key) {
        return Err(format!("module `{key}` is already mounted"));
    }
    let permissions = module.permissions();
    table.modules.push(ModuleEntry {
        key: key.clone(),
        module,
        manifest,
        permissions,
    });
    Ok(key)
}

impl Orchestrator {
    pub fn with_loader(mut self, loader: Arc<crate::bundle::ModuleLoader>) -> Self {
        self.loader = Some(loader);
        self
    }

    pub fn with_shared_config(
        mut self,
        config: Arc<crate::shared_config::SharedConfigStore>,
    ) -> Self {
        self.shared_config = Some(config);
        self
    }

    pub fn with_shared_state(mut self, state: Arc<crate::shared_state::SharedStateStore>) -> Self {
        self.shared_state = Some(Arc::clone(&state));
        state.attach_bus(self.bus());
        self
    }

    pub fn bundle_channel(&self) -> Option<crate::bundle::channel::BundleChannel> {
        self.bundles
            .as_ref()
            .map(|state| crate::bundle::channel::BundleChannel::new(self.bus(), Arc::clone(state)))
    }

    pub fn module_dispatch_channel(&self) -> Option<crate::module_channel::ModuleDispatchChannel> {
        self.client_dispatch.as_ref().map(|state| {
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

    pub(crate) fn fits(&self, key: &ModuleKey) -> Result<(), String> {
        let table = self.table.read().expect("orchestrator lock");
        if table.modules.iter().any(|entry| entry.key == *key) {
            return Err(format!("module `{key}` is already mounted"));
        }
        Ok(())
    }

    pub fn lifecycle_busy(&self, id: &str) -> bool {
        self.table
            .read()
            .expect("orchestrator lock")
            .lifecycle
            .keys()
            .any(|k| k.0 == id)
    }

    pub fn is_mounted(&self, id: &str) -> bool {
        let key = ModuleKey::new(id);
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .any(|entry| entry.key == key)
    }

    pub fn mounted_modules(&self) -> Vec<String> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| entry.manifest.id.clone())
            .collect()
    }

    pub fn mounted_keys(&self) -> Vec<ModuleKey> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| entry.key.clone())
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

    pub(crate) fn running_module_keys(&self) -> Vec<(ModuleKey, Arc<dyn BusModule>)> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| (entry.key.clone(), Arc::clone(&entry.module)))
            .collect()
    }

    pub(crate) fn remove_module_local(&self, id: &str) {
        self.table
            .write()
            .expect("orchestrator lock")
            .modules
            .retain(|entry| entry.key.0 != id);
    }

    /// Synchronous mount for native modules or test stubs.
    pub fn mount_local(&self, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
        let manifest = module.manifest();
        place(
            &mut self.table.write().expect("orchestrator lock"),
            module,
            manifest,
        )
    }

    pub(crate) fn stage_boot_local(&self, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
        self.mount_local(module)
    }

    /// Mount `module` after running its `start(ctx)` readiness probe.
    pub async fn mount(&self, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
        lifecycle::mount(self, module).await
    }

    pub(crate) async fn probe(&self, module: &Arc<dyn BusModule>) -> Result<(), String> {
        lifecycle::probe(self, module).await
    }

    pub(crate) async fn mount_probed(
        &self,
        module: Arc<dyn BusModule>,
    ) -> Result<ModuleKey, String> {
        lifecycle::mount_probed(self, module).await
    }

    pub async fn swap(&self, id: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        let key = ModuleKey::new(id);
        lifecycle::swap(self, &key, module).await
    }

    pub(crate) async fn swap_probed(
        &self,
        id: &str,
        module: Arc<dyn BusModule>,
    ) -> Result<(), String> {
        let key = ModuleKey::new(id);
        lifecycle::swap_probed(self, &key, module).await
    }

    pub async fn unmount(&self, id: &str) -> Result<(), String> {
        let key = ModuleKey::new(id);
        lifecycle::unmount(self, &key).await
    }

    pub(crate) async fn handle_bundles_ws_frame(
        &self,
        peer: &str,
        value: &str,
    ) -> Result<(), String> {
        match self.role() {
            NodeRole::Center => crate::bundle::channel::handle_ws_frame(self, peer, value).await,
            NodeRole::Peer => {
                if let Some(state) = &self.bundles {
                    crate::bundle::channel_peer::handle_ws_frame(state, value);
                }
                Ok(())
            }
        }
    }

    pub(crate) fn handle_modules_ws_frame(&self, peer: &str, value: &str) {
        match self.role() {
            NodeRole::Center => {
                if let Some(dispatch) = &self.kernel_dispatch {
                    dispatch.handle_ws_frame(self, peer, value);
                }
            }
            NodeRole::Peer => {
                if let Some(state) = &self.client_dispatch {
                    crate::module_channel::client::handle_ws_frame(state, value);
                }
            }
        }
    }

    pub(crate) fn handle_module_stream_emit(&self, caller: &ModuleKey, payload: &[u8]) {
        match self.role() {
            NodeRole::Center => {
                if let Some(dispatch) = &self.kernel_dispatch {
                    dispatch.handle_stream_emit(self, caller, payload);
                }
            }
            NodeRole::Peer => {
                if let Some(state) = &self.client_dispatch {
                    crate::module_channel::client::handle_local_stream(state, caller, payload);
                }
            }
        }
    }

    pub(crate) fn on_link_event(&self, channel: &str, peer: Option<&str>, payload: &[u8]) {
        if let Some(state) = &self.bundles {
            crate::bundle::channel_peer::on_link_event(self, state, channel, payload);
        }
        if let Some(state) = &self.client_dispatch {
            crate::module_channel::client::on_link_event(state, channel);
        }
        if channel == LINK_GONE_CHANNEL
            && let Some(peer) = peer
            && let Some(dispatch) = &self.kernel_dispatch
        {
            dispatch.on_link_gone(peer);
        }
    }

    pub(crate) fn notify_module_retired(&self, id: &str, reason: &str) {
        if let Some(dispatch) = &self.kernel_dispatch {
            dispatch.close_streams_for_module(self, id, reason);
        }
        if let Some(state) = &self.client_dispatch {
            crate::module_channel::client::invalidate_local_target(state, id);
        }
    }
}

#[derive(Clone, Default)]
pub struct Orchestrator {
    table: Arc<RwLock<RoutingTable>>,
    connections: Arc<std::sync::Mutex<Option<crate::hub::ConnectionHub>>>,
    observers: Arc<ObserverHub>,
    loader: Option<Arc<crate::bundle::ModuleLoader>>,
    bundles: Option<Arc<crate::bundle::channel::BundleChannelState>>,
    kernel_dispatch: Option<Arc<crate::module_channel::KernelModuleDispatch>>,
    client_dispatch: Option<Arc<crate::module_channel::ModuleDispatchState>>,
    draining: Arc<std::sync::Mutex<Vec<Arc<dyn BusModule>>>>,
    shared_config: Option<Arc<crate::shared_config::SharedConfigStore>>,
    shared_state: Option<Arc<crate::shared_state::SharedStateStore>>,
}

#[derive(Clone)]
pub struct Bus {
    pub(super) table: Arc<RwLock<RoutingTable>>,
    pub(super) connections: Arc<std::sync::Mutex<Option<crate::hub::ConnectionHub>>>,
    pub(super) observers: Arc<ObserverHub>,
    pub(super) loader: Option<Arc<crate::bundle::ModuleLoader>>,
    pub(super) bundles: Option<Arc<crate::bundle::channel::BundleChannelState>>,
    pub(super) kernel_dispatch: Option<Arc<crate::module_channel::KernelModuleDispatch>>,
    pub(super) client_dispatch: Option<Arc<crate::module_channel::ModuleDispatchState>>,
    pub(super) draining: Arc<std::sync::Mutex<Vec<Arc<dyn BusModule>>>>,
    pub(super) shared_config: Option<Arc<crate::shared_config::SharedConfigStore>>,
    pub(super) shared_state: Option<Arc<crate::shared_state::SharedStateStore>>,
}

impl Orchestrator {
    pub fn new() -> Self {
        Self::for_role(NodeRole::Center)
    }

    pub fn for_role(role: NodeRole) -> Self {
        let (bundles, kernel_dispatch, client_dispatch) = match role {
            NodeRole::Center => (
                None,
                Some(Arc::new(crate::module_channel::KernelModuleDispatch::new())),
                None,
            ),
            NodeRole::Peer => (
                Some(Arc::new(crate::bundle::channel::BundleChannelState::new())),
                None,
                Some(Arc::new(crate::module_channel::ModuleDispatchState::new())),
            ),
        };
        Self {
            table: Arc::new(RwLock::new(RoutingTable {
                role,
                ..RoutingTable::default()
            })),
            connections: Arc::default(),
            observers: Arc::default(),
            loader: None,
            bundles,
            kernel_dispatch,
            client_dispatch,
            draining: Arc::default(),
            shared_config: None,
            shared_state: None,
        }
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
        place(
            &mut self.table.write().expect("orchestrator lock"),
            module,
            manifest,
        )
        .map(drop)
    }

    pub async fn mount_and_start(&self, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
        self.bus().mount(module).await
    }

    pub async fn swap_module(&self, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        self.bus().swap(name, module).await
    }

    pub async fn unmount_module(&self, name: &str) -> Result<(), String> {
        self.bus().unmount(name).await
    }

    pub fn bus(&self) -> Bus {
        Bus {
            table: Arc::clone(&self.table),
            connections: Arc::clone(&self.connections),
            observers: Arc::clone(&self.observers),
            loader: self.loader.clone(),
            bundles: self.bundles.clone(),
            kernel_dispatch: self.kernel_dispatch.clone(),
            client_dispatch: self.client_dispatch.clone(),
            draining: Arc::clone(&self.draining),
            shared_config: self.shared_config.clone(),
            shared_state: self.shared_state.clone(),
        }
    }

    pub fn module_sandbox_for(&self, id: &str) -> Option<std::path::PathBuf> {
        self.bus().module_sandbox_for(id)
    }

    pub(crate) fn init_connections_with_id(
        &self,
        auth: Option<crate::auth::ClientCredential>,
        takeover: Option<crate::host::RidePaths>,
        connect_id: Option<String>,
    ) -> crate::hub::ConnectionHub {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| {
                crate::hub::ConnectionHub::new_with_connect_id(auth, takeover, connect_id)
            })
            .clone()
    }

    pub fn connections(&self) -> Option<crate::hub::ConnectionHub> {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Bus {
    pub fn module_sandbox_for(&self, id: &str) -> Option<std::path::PathBuf> {
        let key = ModuleKey::new(id);
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.key == key)
            .and_then(|entry| entry.module.sandbox_dir())
    }

    pub fn module_capabilities(&self, key: &ModuleKey) -> Option<Vec<String>> {
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.key == *key)
            .map(|entry| entry.manifest.capabilities.clone())
            .or_else(|| {
                self.draining
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .find(|m| m.manifest().id == key.0)
                    .map(|m| m.manifest().capabilities)
            })
    }

    pub fn has_module(&self, id: &str) -> bool {
        self.is_mounted(id)
    }

    pub fn has_module_listener(&self, id: &str, channel: &str) -> bool {
        let key = ModuleKey::new(id);
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .any(|entry| entry.key == key && entry.module.is_subscribed(channel))
    }

    /// Resolves an `interface:<url>` address to the single currently mounted module providing it.
    pub fn resolve_interface_provider(&self, interface_id: &str) -> Result<ModuleKey, KernelError> {
        let table = self.table.read().expect("orchestrator lock");
        let matches: Vec<ModuleKey> = table
            .modules
            .iter()
            .filter(|entry| entry.manifest.provides_interface(interface_id))
            .map(|entry| entry.key.clone())
            .collect();
        match matches.as_slice() {
            [] => Err(KernelError::not_found(format!("interface:{interface_id}"))),
            [single] => Ok(single.clone()),
            many => {
                let ids: Vec<&str> = many.iter().map(ModuleKey::as_str).collect();
                Err(KernelError::invalid(format!(
                    "multiple active modules provide interface `{interface_id}`: {}",
                    ids.join(", ")
                )))
            }
        }
    }

    pub(crate) fn connections(&self) -> Option<crate::hub::ConnectionHub> {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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
        id: &str,
        iface: &str,
        task: InstanceTask,
    ) -> Result<T, KernelError> {
        self.run_selected_instance(Some(id), iface, task).await
    }

    async fn run_selected_instance<T: Send + 'static>(
        &self,
        scope: Option<&str>,
        iface: &str,
        task: InstanceTask,
    ) -> Result<T, KernelError> {
        let module = self.modules().into_iter().find(|entry| {
            let scope_ok = scope.is_none_or(|id| entry.manifest().id == id);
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
