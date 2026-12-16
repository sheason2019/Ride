//! The module table, the orchestrator that owns it, and the bus it hands out.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use super::dispatch::{ObserverHub, ProjectorLocks};
use super::topology::{
    BusOrderConfig, BusTopology, ChannelTopology, ModuleKey, ResolvedChannel, TopologyEntry,
    WaitingModule, validate_table_routes,
};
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

#[derive(Clone)]
pub(crate) struct WaitingEntry {
    pub(super) module: Arc<dyn BusModule>,
    pub(super) missing_requires: Vec<String>,
}

#[derive(Default)]
pub(crate) struct RoutingTable {
    pub(super) role: NodeRole,
    pub(super) modules: Vec<ModuleEntry>,
    pub(super) lifecycle: HashMap<ModuleKey, Lifecycle>,
    pub(super) started: HashSet<ModuleKey>,
    pub(super) bus_orders: BusOrderConfig,
    pub(super) bus_order_path: Option<PathBuf>,
    pub(super) resolved: HashMap<String, ResolvedChannel>,
    pub(super) waiting: BTreeMap<ModuleKey, WaitingEntry>,
}

pub(crate) fn module_key_of(module: &dyn BusModule) -> ModuleKey {
    let manifest = module.manifest();
    ModuleKey::new(module.bundle_name().unwrap_or("host"), manifest.name)
}

pub(crate) fn recompute_table_routes(
    table: &RoutingTable,
) -> Result<HashMap<String, ResolvedChannel>, String> {
    let pairs: Vec<(ModuleKey, ModuleManifest)> = table
        .modules
        .iter()
        .map(|entry| (entry.key.clone(), entry.manifest.clone()))
        .collect();
    validate_table_routes(&pairs, &table.bus_orders)
}

pub(crate) fn place(
    table: &mut RoutingTable,
    module: Arc<dyn BusModule>,
    manifest: ModuleManifest,
) -> Result<ModuleKey, String> {
    let key = ModuleKey::new(module.bundle_name().unwrap_or("host"), &manifest.name);
    if table.modules.iter().any(|entry| entry.key == key) {
        return Err(format!("module `{key}` is already mounted"));
    }
    let mut pairs: Vec<(ModuleKey, ModuleManifest)> = table
        .modules
        .iter()
        .map(|entry| (entry.key.clone(), entry.manifest.clone()))
        .collect();
    pairs.push((key.clone(), manifest.clone()));
    let resolved = validate_table_routes(&pairs, &table.bus_orders)?;

    let permissions = module.permissions();
    table.modules.push(ModuleEntry {
        key: key.clone(),
        module,
        manifest,
        permissions,
    });
    table.resolved = resolved;
    table.waiting.remove(&key);
    Ok(key)
}

impl Orchestrator {
    pub fn with_loader(mut self, loader: Arc<crate::bundle::ModuleLoader>) -> Self {
        let order_path = loader.context().paths.root().join("bus-order.json");
        let is_center = self.role() == NodeRole::Center;
        self.loader = Some(loader);
        if is_center {
            self.mount_module(Arc::new(crate::bundle::KernelBundleModule));
        }
        if let Err(err) = self.bus().load_bus_orders(order_path) {
            eprintln!("warning: failed to load bus-order.json: {err}");
        }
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

    pub(crate) fn load_bus_orders(&self, path: PathBuf) -> Result<(), String> {
        let config = BusOrderConfig::load(&path)?;
        let mut table = self.table.write().expect("orchestrator lock");
        let mut pairs: Vec<(ModuleKey, ModuleManifest)> = table
            .modules
            .iter()
            .map(|e| (e.key.clone(), e.manifest.clone()))
            .collect();
        pairs.shrink_to_fit();
        let resolved = validate_table_routes(&pairs, &config)?;
        table.bus_order_path = Some(path);
        table.bus_orders = config;
        table.resolved = resolved;
        Ok(())
    }

    pub fn set_channel_order(
        &self,
        channel: &str,
        role: ListenRole,
        modules: Vec<String>,
    ) -> Result<BusTopology, String> {
        for raw in &modules {
            ModuleKey::parse_qualified(raw)?;
        }
        {
            let mut table = self.table.write().expect("orchestrator lock");
            let mut next_orders = table.bus_orders.clone();
            next_orders.set_order(channel.to_string(), role, modules);
            let pairs: Vec<(ModuleKey, ModuleManifest)> = table
                .modules
                .iter()
                .map(|e| (e.key.clone(), e.manifest.clone()))
                .collect();
            let resolved = validate_table_routes(&pairs, &next_orders)?;
            if let Some(path) = &table.bus_order_path {
                next_orders.save(path)?;
            }
            table.bus_orders = next_orders;
            table.resolved = resolved;
        }
        Ok(self.topology())
    }

    pub fn topology(&self) -> BusTopology {
        let table = self.table.read().expect("orchestrator lock");
        let mut channels: Vec<ChannelTopology> = table
            .resolved
            .iter()
            .map(|(channel, route)| {
                let steps = route
                    .ordered
                    .iter()
                    .map(|sub| {
                        let active = table
                            .modules
                            .iter()
                            .find(|e| e.key == sub.key)
                            .is_some_and(|e| e.module.is_subscribed(channel));
                        TopologyEntry {
                            bundle: sub.key.bundle.clone(),
                            module: sub.key.module.clone(),
                            role: sub.spec.role,
                            priority: sub.spec.priority,
                            active,
                            before: sub.spec.before.clone(),
                            after: sub.spec.after.clone(),
                        }
                    })
                    .collect();
                ChannelTopology {
                    channel: channel.clone(),
                    mode: route.mode,
                    steps,
                    warnings: route.warnings.clone(),
                }
            })
            .collect();
        channels.sort_by(|a, b| a.channel.cmp(&b.channel));
        let waiting = table
            .waiting
            .iter()
            .map(|(key, entry)| WaitingModule {
                bundle: key.bundle.clone(),
                module: key.module.clone(),
                missing_requires: entry.missing_requires.clone(),
            })
            .collect();
        BusTopology { channels, waiting }
    }

    pub(crate) fn fits(&self, module: &Arc<dyn BusModule>) -> Result<(), String> {
        let manifest = module.manifest();
        let key = ModuleKey::new(module.bundle_name().unwrap_or("host"), &manifest.name);
        let table = self.table.read().expect("orchestrator lock");
        if table.modules.iter().any(|entry| entry.key == key) {
            return Err(format!("module `{key}` is already mounted"));
        }
        let mut pairs: Vec<(ModuleKey, ModuleManifest)> = table
            .modules
            .iter()
            .map(|entry| (entry.key.clone(), entry.manifest.clone()))
            .collect();
        pairs.push((key, manifest));
        validate_table_routes(&pairs, &table.bus_orders).map(drop)
    }

    pub fn lifecycle_busy(&self, name: &str) -> bool {
        self.table
            .read()
            .expect("orchestrator lock")
            .lifecycle
            .keys()
            .any(|k| k.module == name)
    }

    pub fn is_mounted(&self, bundle: &str, module: &str) -> bool {
        let key = ModuleKey::new(bundle, module);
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
            .map(|entry| entry.manifest.name.clone())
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

    pub(crate) fn mark_started(&self, key: &ModuleKey) {
        self.table
            .write()
            .expect("orchestrator lock")
            .started
            .insert(key.clone());
    }

    pub(crate) fn missing_requires_for(
        &self,
        self_key: &ModuleKey,
        requires: &[String],
    ) -> Vec<String> {
        if requires.is_empty() {
            return Vec::new();
        }
        let table = self.table.read().expect("orchestrator lock");
        requires
            .iter()
            .filter(|req| {
                !table.modules.iter().any(|entry| {
                    &entry.key != self_key
                        && table.started.contains(&entry.key)
                        && entry.manifest.listen_spec(req).is_some_and(|spec| {
                            matches!(spec.role, ListenRole::Default | ListenRole::Override)
                        })
                })
            })
            .cloned()
            .collect()
    }

    pub(crate) fn register_waiting(
        &self,
        key: ModuleKey,
        module: Arc<dyn BusModule>,
        missing_requires: Vec<String>,
    ) {
        self.table
            .write()
            .expect("orchestrator lock")
            .waiting
            .insert(
                key,
                WaitingEntry {
                    module,
                    missing_requires,
                },
            );
    }

    pub(crate) fn move_to_waiting(&self, key: &ModuleKey, missing_requires: Vec<String>) {
        let mut table = self.table.write().expect("orchestrator lock");
        let Some(pos) = table.modules.iter().position(|e| e.key == *key) else {
            return;
        };
        let entry = table.modules.remove(pos);
        table.started.remove(key);
        if let Ok(resolved) = recompute_table_routes(&table) {
            table.resolved = resolved;
        }
        table.waiting.insert(
            key.clone(),
            WaitingEntry {
                module: entry.module,
                missing_requires,
            },
        );
    }

    pub(crate) fn clear_bundle_waiting(&self, bundle_name: &str) {
        self.table
            .write()
            .expect("orchestrator lock")
            .waiting
            .retain(|key, _| key.bundle != bundle_name);
    }

    pub(crate) fn remove_bundle_local(&self, bundle_name: &str) {
        let mut table = self.table.write().expect("orchestrator lock");
        table
            .modules
            .retain(|entry| entry.key.bundle != bundle_name);
        table.started.retain(|key| key.bundle != bundle_name);
        table.waiting.retain(|key, _| key.bundle != bundle_name);
        if let Ok(resolved) = recompute_table_routes(&table) {
            table.resolved = resolved;
        }
    }

    /// Synchronous mount for native modules or pre-probed entries.
    pub fn mount_local(&self, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
        let manifest = module.manifest();
        let key = place(
            &mut self.table.write().expect("orchestrator lock"),
            module,
            manifest,
        )?;
        self.mark_started(&key);
        Ok(key)
    }

    /// Synchronous boot placement without marking started yet (cold boot runs DAG `start()`).
    pub(crate) fn stage_boot_local(&self, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
        let manifest = module.manifest();
        place(
            &mut self.table.write().expect("orchestrator lock"),
            module,
            manifest,
        )
    }

    /// Mount `module` after running its `start(ctx)` readiness probe.
    pub async fn mount(&self, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
        lifecycle::mount(self, module).await
    }

    /// Run a not-yet-mounted module's `start(ctx)` as a health probe.
    pub(crate) async fn probe(&self, module: &Arc<dyn BusModule>) -> Result<(), String> {
        lifecycle::probe(self, module).await
    }

    pub(crate) async fn mount_probed(
        &self,
        module: Arc<dyn BusModule>,
    ) -> Result<ModuleKey, String> {
        lifecycle::mount_probed(self, module).await
    }

    pub async fn swap(&self, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        let key = ModuleKey::new(module.bundle_name().unwrap_or("host"), name);
        lifecycle::swap(self, &key, module).await
    }

    pub(crate) async fn swap_probed(
        &self,
        bundle: &str,
        name: &str,
        module: Arc<dyn BusModule>,
    ) -> Result<(), String> {
        let key = ModuleKey::new(bundle, name);
        lifecycle::swap_probed(self, &key, module).await
    }

    pub async fn unmount(&self, name: &str) -> Result<(), String> {
        let key = self
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|e| e.key.module == name)
            .map(|e| e.key.clone())
            .ok_or_else(|| format!("module `{name}` is not mounted"))?;
        lifecycle::unmount(self, &key).await
    }

    pub async fn unmount_key(&self, bundle: &str, module: &str) -> Result<(), String> {
        let key = ModuleKey::new(bundle, module);
        lifecycle::unmount(self, &key).await
    }

    pub fn chain_request(&self, chain_id: u64) -> Vec<u8> {
        self.network.request(chain_id)
    }

    pub fn set_chain_response(&self, chain_id: u64, data: Vec<u8>) {
        self.network.set_response(chain_id, data);
    }

    pub fn get_chain_attr(&self, chain_id: u64, key: &str) -> Option<Vec<u8>> {
        self.network.get_attr(chain_id, key)
    }
}

#[derive(Clone, Default)]
pub struct Orchestrator {
    table: Arc<RwLock<RoutingTable>>,
    connections: Arc<std::sync::Mutex<Option<crate::hub::ConnectionHub>>>,
    network: Arc<NetworkHub>,
    projectors: Arc<ProjectorLocks>,
    observers: Arc<ObserverHub>,
    loader: Option<Arc<crate::bundle::ModuleLoader>>,
    bundles: Option<Arc<crate::bundle::channel::BundleChannelState>>,
    module_dispatch: Option<Arc<crate::module_channel::ModuleDispatchState>>,
    draining: Arc<std::sync::Mutex<Vec<Arc<dyn BusModule>>>>,
}

#[derive(Clone)]
pub struct Bus {
    pub(super) table: Arc<RwLock<RoutingTable>>,
    pub(super) connections: Arc<std::sync::Mutex<Option<crate::hub::ConnectionHub>>>,
    pub(crate) network: Arc<NetworkHub>,
    pub(super) projectors: Arc<ProjectorLocks>,
    pub(super) observers: Arc<ObserverHub>,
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
            projectors: Arc::default(),
            observers: Arc::default(),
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
        let key = {
            let mut table = self.table.write().expect("orchestrator lock");
            place(&mut table, module, manifest)?
        };
        self.bus().mark_started(&key);
        Ok(())
    }

    /// Start and mount an asynchronous module (`WasmModule`).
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
            network: Arc::clone(&self.network),
            projectors: Arc::clone(&self.projectors),
            observers: Arc::clone(&self.observers),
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

impl Bus {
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
        let key = ModuleKey::new(bundle, module);
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.key == key)
            .and_then(|entry| entry.module.sandbox_dir())
    }

    pub fn has_module(&self, bundle: &str, module: &str) -> bool {
        self.is_mounted(bundle, module)
    }

    /// Whether a specific `(bundle, module)` currently holds a live runtime
    /// subscription for `channel`.
    pub fn has_module_listener(&self, bundle: &str, module: &str, channel: &str) -> bool {
        let key = ModuleKey::new(bundle, module);
        self.table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .any(|entry| entry.key == key && entry.module.is_subscribed(channel))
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
