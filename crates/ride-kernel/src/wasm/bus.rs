//! The module table, in-memory local router/liveliness registry, and
//! MQ-backed [`Bus`] / [`Orchestrator`].

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use tokio::sync::{Notify, mpsc};

use super::lifecycle::{
    declare_remote_patterns_async, declare_remote_patterns_sync, module_pattern_is_local_only,
};
use super::pubsub::LocalLivelinessRegistry;
use super::*;
use crate::asyncapi::CompiledAsyncApi;
use crate::identity::channel_pattern_matches;
use crate::mq::protocol::{
    CENTRAL_NODE_SEG, KEY_PUB_ALL_PREFIX, PubFrameHeader, WirePubMeta, decode_frame,
    decode_pub_channel, format_peer_uid, fresh_connect_id, peer_node_seg, pub_all_key,
    pub_node_prefix, pub_node_sub, sanitize_remote_call_chain, sanitize_remote_caller_for_role,
};
use crate::mq::rpc_layer::MqRpcEndpoint;
use crate::mq::{MqLink, MqSubscription, MqTransport, wasm_executor};
use crate::permission_broker::ApprovalBroker;

static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_HOST_SUB_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn next_instance_id() -> u64 {
    NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn run_mq_sync<T: Send + 'static>(
    fut: impl std::future::Future<Output = T> + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    wasm_executor().spawn(async move {
        let _ = tx.send(fut.await);
    });
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| rx.recv().expect("mq sync task completed"))
        }
        _ => rx.recv().expect("mq sync task completed"),
    }
}

pub(crate) type HostPublishCallback = Arc<dyn Fn(&DeliveryMeta, &[u8]) + Send + Sync>;
type SubscriptionDiff = (
    Arc<dyn BusModule>,
    mpsc::UnboundedSender<Delivery>,
    Vec<String>,
);

pub(super) struct HostPublishSub {
    id: u64,
    pattern: String,
    accept_remote: bool,
    cb: HostPublishCallback,
}

/// RAII guard for internal host publish subscriptions (`ModuleChannelState`,
/// `PermissionChannelState`). Dropping unregisters the local callback and any
/// attached remote MQ subscription.
pub(crate) struct HostPublishGuard {
    id: u64,
    bus: WeakBus,
    _remote_sub: Option<MqSubscription>,
}

impl Drop for HostPublishGuard {
    fn drop(&mut self) {
        if let Some(bus) = self.bus.upgrade() {
            bus.0
                .host_subs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|s| s.id != self.id);
        }
    }
}

pub(super) struct DrainingEntry {
    pub(super) module: Arc<dyn BusModule>,
    pub(super) _remote_guards: Vec<MqSubscription>,
    pub(super) pub_tx: mpsc::UnboundedSender<Delivery>,
}

pub(crate) struct ModuleEntry {
    pub(super) instance_id: u64,
    pub(super) key: ModuleKey,
    pub(super) module: Arc<dyn BusModule>,
    pub(super) manifest: ModuleManifest,
    pub(super) grants: PermissionGrants,
    pub(super) retired: tokio::sync::watch::Sender<bool>,
    pub(super) remote_subs: HashMap<String, MqSubscription>,
    pub(super) pub_tx: mpsc::UnboundedSender<Delivery>,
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

pub(crate) struct BusInner {
    pub(super) mq: Option<Arc<dyn MqTransport>>,
    pub(super) rpc: OnceLock<Arc<MqRpcEndpoint>>,
    pub(super) _node_pub_sub: OnceLock<MqSubscription>,
    pub(super) node_seg: String,
    pub(super) link: OnceLock<Weak<dyn MqLink>>,
    pub(super) table: RwLock<RoutingTable>,
    pub(super) connect_id: String,
    pub(super) loader: OnceLock<Arc<dyn Any + Send + Sync>>,
    pub(super) broker: Arc<ApprovalBroker>,
    pub(super) draining: Mutex<Vec<DrainingEntry>>,
    pub(super) host_subs: Mutex<Vec<HostPublishSub>>,
    pub(super) local_liveliness: Arc<LocalLivelinessRegistry>,
    pub(super) observers_in_flight: Arc<AtomicUsize>,
    pub(super) observers_drained: Arc<Notify>,
}

#[derive(Clone)]
pub(super) struct ScopedModule {
    pub(super) key: ModuleKey,
    pub(super) instance_id: Option<u64>,
    pub(super) asyncapi: Option<Arc<CompiledAsyncApi>>,
    pub(super) grants: Arc<PermissionGrants>,
}

#[derive(Clone)]
pub struct WeakBus(pub(super) Weak<BusInner>);

impl WeakBus {
    pub fn upgrade(&self) -> Option<Bus> {
        self.0.upgrade().map(|inner| Bus(inner, None))
    }
}

#[derive(Clone)]
pub struct Bus(pub(super) Arc<BusInner>, pub(super) Option<ScopedModule>);

#[derive(Clone)]
pub struct Orchestrator {
    bus: Bus,
}

impl Default for Orchestrator {
    fn default() -> Self {
        Self::for_role(NodeRole::Central)
    }
}

impl Deref for Orchestrator {
    type Target = Bus;

    fn deref(&self) -> &Self::Target {
        &self.bus
    }
}

pub(super) fn spawn_observer_queue(
    bus: &Bus,
    key: ModuleKey,
    instance_id: Option<u64>,
    module: Arc<dyn BusModule>,
    grants: &PermissionGrants,
) -> mpsc::UnboundedSender<Delivery> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Delivery>();
    let bus_w = if key.is_host() {
        bus.clone()
    } else {
        bus.scoped_for_module(
            &key,
            instance_id,
            module.manifest().compiled_asyncapi(),
            grants,
        )
    };
    let in_flight = Arc::clone(&bus.0.observers_in_flight);
    let drained = Arc::clone(&bus.0.observers_drained);
    wasm_executor().spawn(async move {
        while let Some(delivery) = rx.recv().await {
            if let Err(err) = module.deliver_publish(&bus_w, delivery).await {
                eprintln!("warning: observer `{key}` failed: {err}");
            }
            if in_flight.fetch_sub(1, Ordering::AcqRel) == 1 {
                drained.notify_waiters();
            }
        }
    });
    tx
}

impl Orchestrator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a pure in-memory local orchestrator (zero MQ network transport).
    pub fn for_role(role: NodeRole) -> Self {
        let connect_id = fresh_connect_id();
        let node_seg = match role {
            NodeRole::Central => CENTRAL_NODE_SEG.to_string(),
            NodeRole::Peer => peer_node_seg(&format_peer_uid(&connect_id)),
        };
        Self::build_inner(role, None, node_seg, connect_id)
    }

    /// Creates a network-attached orchestrator backed by any 4-primitive
    /// [`MqTransport`]. Registers the node's bidirectional RPC endpoint and
    /// targeted node publish subscription.
    pub async fn with_mq(
        role: NodeRole,
        mq: Arc<dyn MqTransport>,
        node_seg: String,
        connect_id: String,
    ) -> Result<Self, String> {
        let orch = Self::build_inner(role, Some(Arc::clone(&mq)), node_seg.clone(), connect_id);
        let bus = orch.bus();
        let rpc_bus = bus.clone();
        let rpc = MqRpcEndpoint::new_node(
            Arc::clone(&mq),
            node_seg.clone(),
            Arc::new(move |req| {
                let bus_c = rpc_bus.clone();
                Box::pin(async move { super::inbound::handle_inbound_rpc(bus_c, req).await })
            }),
        )
        .await?;
        let _ = bus.0.rpc.set(rpc);

        let prefix = pub_node_prefix(&node_seg);
        let sub_pattern = pub_node_sub(&node_seg);
        let pub_bus = bus.clone();
        let node_sub = mq
            .subscribe(
                &sub_pattern,
                Arc::new(move |topic, raw| {
                    pub_bus.deliver_network_publish(&prefix, topic, raw);
                }),
            )
            .await?;
        let _ = bus.0._node_pub_sub.set(node_sub);
        Ok(orch)
    }

    fn build_inner(
        role: NodeRole,
        mq: Option<Arc<dyn MqTransport>>,
        node_seg: String,
        connect_id: String,
    ) -> Self {
        let broker = Arc::new(ApprovalBroker::new());
        let inner = Arc::new(BusInner {
            mq,
            rpc: OnceLock::new(),
            _node_pub_sub: OnceLock::new(),
            node_seg,
            link: OnceLock::new(),
            table: RwLock::new(RoutingTable {
                role,
                ..RoutingTable::default()
            }),
            connect_id,
            loader: OnceLock::new(),
            broker,
            draining: Mutex::default(),
            host_subs: Mutex::default(),
            local_liveliness: Arc::new(LocalLivelinessRegistry::default()),
            observers_in_flight: Arc::new(AtomicUsize::new(0)),
            observers_drained: Arc::new(Notify::new()),
        });
        let bus = Bus(inner, None);
        bus.0.broker.attach_bus(&bus);
        Self { bus }
    }

    pub fn bus(&self) -> Bus {
        self.bus.clone()
    }
}

pub(crate) fn patterns_overlap(a: &str, b: &str) -> bool {
    crate::identity::patterns_overlap(a, b)
}

pub(super) fn check_authority_conflict(
    table: &RoutingTable,
    new_key: &ModuleKey,
    new_manifest: &ModuleManifest,
) -> Result<(), String> {
    let Some(new_spec) = new_manifest.compiled_asyncapi() else {
        return Ok(());
    };
    let new_auths: Vec<_> = new_spec
        .operations
        .iter()
        .filter(|op| op.is_authority())
        .collect();
    if new_auths.is_empty() {
        return Ok(());
    }
    for existing in &table.modules {
        if existing.key == *new_key {
            continue;
        }
        let Some(ex_spec) = existing.manifest.compiled_asyncapi() else {
            continue;
        };
        for ex_op in &ex_spec.operations {
            if !ex_op.is_authority() {
                continue;
            }
            for new_op in &new_auths {
                if patterns_overlap(&ex_op.pattern, &new_op.pattern) {
                    return Err(format!(
                        "authority conflict on channel `{}` between `{}` and `{}` (`{}`)",
                        new_op.pattern, new_key, existing.key, ex_op.pattern
                    ));
                }
            }
        }
    }
    Ok(())
}

impl Bus {
    pub(crate) fn scoped_for_module(
        &self,
        key: &ModuleKey,
        instance_id: Option<u64>,
        asyncapi: Option<Arc<CompiledAsyncApi>>,
        grants: &PermissionGrants,
    ) -> Self {
        Self(
            Arc::clone(&self.0),
            Some(ScopedModule {
                key: key.clone(),
                instance_id,
                asyncapi,
                grants: Arc::new(grants.clone()),
            }),
        )
    }

    pub fn approval_broker(&self) -> Arc<ApprovalBroker> {
        Arc::clone(&self.0.broker)
    }

    pub fn downgrade(&self) -> WeakBus {
        WeakBus(Arc::downgrade(&self.0))
    }

    pub(crate) fn attach_link(&self, link: Weak<dyn MqLink>) {
        let _ = self.0.link.set(link);
    }

    pub(crate) fn set_loader_any(&self, loader: Arc<dyn Any + Send + Sync>) {
        let _ = self.0.loader.set(loader);
    }

    pub(crate) fn loader_any(&self) -> Option<Arc<dyn Any + Send + Sync>> {
        self.0.loader.get().cloned()
    }

    pub(crate) fn network_link(&self) -> Option<Arc<dyn MqLink>> {
        self.0.link.get().and_then(Weak::upgrade)
    }

    pub(crate) fn mq_transport(&self) -> Option<Arc<dyn MqTransport>> {
        self.0.mq.clone()
    }

    pub(crate) fn rpc_endpoint(&self) -> Option<Arc<MqRpcEndpoint>> {
        self.0.rpc.get().cloned()
    }

    pub(crate) fn node_seg(&self) -> &str {
        &self.0.node_seg
    }

    pub fn role(&self) -> NodeRole {
        self.0.table.read().expect("orchestrator lock").role
    }

    pub(crate) fn fits(&self, key: &ModuleKey) -> Result<(), String> {
        let table = self.0.table.read().expect("orchestrator lock");
        if table.modules.iter().any(|entry| entry.key == *key) {
            return Err(format!("module `{key}` is already mounted"));
        }
        Ok(())
    }

    pub fn lifecycle_busy(&self, id: &str) -> bool {
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .lifecycle
            .keys()
            .any(|k| k.0 == id)
    }

    pub fn is_mounted(&self, id: &str) -> bool {
        let key = ModuleKey::new(id);
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .any(|entry| entry.key == key)
    }

    pub fn mounted_modules(&self) -> Vec<String> {
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| entry.manifest.id.clone())
            .collect()
    }

    pub fn running_modules(&self) -> Vec<Arc<dyn BusModule>> {
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| Arc::clone(&entry.module))
            .collect()
    }

    pub(crate) fn running_module_keys(&self) -> Vec<(ModuleKey, u64, Arc<dyn BusModule>)> {
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| {
                (
                    entry.key.clone(),
                    entry.instance_id,
                    Arc::clone(&entry.module),
                )
            })
            .collect()
    }

    pub(crate) fn remove_module_local(&self, id: &str) {
        let mut table = self.0.table.write().expect("orchestrator lock");
        let mut idx = 0;
        while idx < table.modules.len() {
            if table.modules[idx].key.0 == id {
                let removed = table.modules.remove(idx);
                let _ = removed.retired.send_replace(true);
            } else {
                idx += 1;
            }
        }
    }

    /// Registers an internal host publish observer (`ModuleChannelState`,
    /// `PermissionChannelState`) without touching backend-specific MQ APIs.
    pub(crate) fn subscribe_host_publish(
        &self,
        pattern: &str,
        accept_remote: bool,
        cb: HostPublishCallback,
    ) -> HostPublishGuard {
        let id = NEXT_HOST_SUB_ID.fetch_add(1, Ordering::Relaxed);
        self.0
            .host_subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(HostPublishSub {
                id,
                pattern: pattern.to_string(),
                accept_remote,
                cb: Arc::clone(&cb),
            });
        let remote_sub = if accept_remote
            && let Some(mq) = self.mq_transport()
            && let Ok(topic_pat) = pub_all_key(pattern)
        {
            let bus_cb = self.clone();
            let pat_log = pattern.to_string();
            run_mq_sync(async move {
                match mq
                    .subscribe(
                        &topic_pat,
                        Arc::new(move |topic, raw| {
                            if let Some((meta, payload)) =
                                bus_cb.decode_network_publish(KEY_PUB_ALL_PREFIX, topic, raw)
                            {
                                cb(&meta, &payload);
                            }
                        }),
                    )
                    .await
                {
                    Ok(sub) => Some(sub),
                    Err(err) => {
                        eprintln!("warning: host remote subscribe failed for `{pat_log}`: {err}");
                        None
                    }
                }
            })
        } else {
            None
        };
        HostPublishGuard {
            id,
            bus: self.downgrade(),
            _remote_sub: remote_sub,
        }
    }

    /// Synchronous mount for native modules or test stubs.
    pub fn mount_local(&self, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
        let manifest = module.manifest();
        let key = ModuleKey::new(&manifest.id);
        self.fits(&key)?;
        let instance_id = next_instance_id();
        let grants = module.grants();
        let pub_tx = spawn_observer_queue(
            self,
            key.clone(),
            Some(instance_id),
            Arc::clone(&module),
            &grants,
        );
        let remote_subs = self.build_remote_subs_sync(&module, &pub_tx);
        let (retired, _) = tokio::sync::watch::channel(false);
        let mut table = self.0.table.write().expect("orchestrator lock");
        if table.modules.iter().any(|entry| entry.key == key) {
            return Err(format!("module `{key}` is already mounted"));
        }
        check_authority_conflict(&table, &key, &manifest)?;
        table.modules.push(ModuleEntry {
            instance_id,
            key: key.clone(),
            module,
            manifest,
            grants,
            retired,
            remote_subs,
            pub_tx,
        });
        Ok(key)
    }

    pub async fn mount(&self, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
        lifecycle::mount(self, module).await
    }

    pub async fn swap(&self, id: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        let key = ModuleKey::new(id);
        lifecycle::swap(self, &key, module).await
    }

    pub async fn unmount(&self, id: &str) -> Result<(), String> {
        let key = ModuleKey::new(id);
        lifecycle::unmount(self, &key).await
    }

    pub fn module_sandbox_for(&self, id: &str) -> Option<std::path::PathBuf> {
        let key = ModuleKey::new(id);
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.key == key)
            .and_then(|entry| entry.module.sandbox_dir())
    }

    pub fn http_handler_by_storage_key(
        &self,
        target_storage_key: &str,
    ) -> Option<Arc<dyn BusModule>> {
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| {
                entry.module.handles_http()
                    && crate::identity::storage_key(entry.key.as_str()) == target_storage_key
            })
            .map(|entry| Arc::clone(&entry.module))
    }

    pub fn collect_module_resource_stats(&self) -> Vec<ModuleResourceStats> {
        let mut stats: Vec<ModuleResourceStats> = self
            .0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .filter(|entry| !entry.key.is_host())
            .filter_map(|entry| entry.module.resource_stats())
            .collect();
        stats.sort_by(|a, b| a.id.cmp(&b.id));
        stats
    }

    pub fn is_active(&self, id: &str) -> bool {
        let key = ModuleKey::new(id);
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .any(|entry| entry.key == key && entry.module.is_active())
    }

    pub(crate) fn mounted_module_entry(
        &self,
        id: &str,
    ) -> Option<(u64, Arc<dyn BusModule>, ModuleManifest, PermissionGrants)> {
        let key = ModuleKey::new(id);
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|e| e.key == key)
            .map(|e| {
                (
                    e.instance_id,
                    Arc::clone(&e.module),
                    e.manifest.clone(),
                    e.grants.clone(),
                )
            })
    }

    pub(crate) fn central_link(&self) -> Option<Arc<dyn MqLink>> {
        self.network_link().filter(|l| l.is_central())
    }

    pub(crate) fn peer_link(&self) -> Option<Arc<dyn MqLink>> {
        self.network_link().filter(|l| !l.is_central())
    }

    pub fn connect_id(&self) -> String {
        self.0.connect_id.clone()
    }

    pub(crate) fn peer_uid(&self) -> String {
        if let Some(peer) = self.peer_link()
            && let Some(uid) = peer.peer_uid()
        {
            return uid.to_string();
        }
        format_peer_uid(&self.0.connect_id)
    }

    pub(super) fn build_remote_subs_sync(
        &self,
        module: &Arc<dyn BusModule>,
        pub_tx: &mpsc::UnboundedSender<Delivery>,
    ) -> HashMap<String, MqSubscription> {
        declare_remote_patterns_sync(self, module, pub_tx, module.subscriptions())
    }

    pub(super) async fn build_remote_subs_async(
        &self,
        module: &Arc<dyn BusModule>,
        pub_tx: &mpsc::UnboundedSender<Delivery>,
    ) -> HashMap<String, MqSubscription> {
        declare_remote_patterns_async(self, module, pub_tx, module.subscriptions()).await
    }

    #[cfg(test)]
    pub(crate) fn stage_draining(&self, module: Arc<dyn BusModule>) {
        let key = module_key_of(module.as_ref());
        let grants = module.grants();
        let pub_tx = spawn_observer_queue(self, key, None, Arc::clone(&module), &grants);
        let remote_guards: Vec<MqSubscription> = self
            .build_remote_subs_sync(&module, &pub_tx)
            .into_values()
            .collect();
        self.0
            .draining
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(DrainingEntry {
                module,
                _remote_guards: remote_guards,
                pub_tx,
            });
    }

    fn subscription_diff(&self, key: &ModuleKey) -> Option<SubscriptionDiff> {
        let (module, pub_tx, wanted, existing) = self
            .0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|e| e.key == *key)
            .map(|e| {
                (
                    Arc::clone(&e.module),
                    e.pub_tx.clone(),
                    e.module.subscriptions(),
                    e.remote_subs.keys().cloned().collect::<HashSet<_>>(),
                )
            })?;
        let wanted_set: HashSet<String> = wanted.into_iter().collect();
        let to_add: Vec<String> = wanted_set.difference(&existing).cloned().collect();
        let has_drop = existing.iter().any(|pat| !wanted_set.contains(pat));
        if to_add.is_empty() && !has_drop {
            return None;
        }
        Some((module, pub_tx, to_add))
    }

    fn apply_subscription_diff(&self, key: &ModuleKey, added: HashMap<String, MqSubscription>) {
        let mut table = self.0.table.write().expect("orchestrator lock");
        if let Some(entry) = table.modules.iter_mut().find(|e| e.key == *key) {
            let current_wanted: HashSet<String> =
                entry.module.subscriptions().into_iter().collect();
            entry
                .remote_subs
                .retain(|pat, _| current_wanted.contains(pat));
            for (pat, sub) in added {
                if current_wanted.contains(&pat) {
                    entry.remote_subs.entry(pat).or_insert(sub);
                }
            }
        }
    }

    pub(crate) fn sync_module_subscriptions(&self, key: &ModuleKey) {
        let Some((module, pub_tx, to_add)) = self.subscription_diff(key) else {
            return;
        };
        let added = declare_remote_patterns_sync(self, &module, &pub_tx, to_add);
        self.apply_subscription_diff(key, added);
    }

    pub(crate) async fn sync_module_subscriptions_async(&self, key: &ModuleKey) {
        let Some((module, pub_tx, to_add)) = self.subscription_diff(key) else {
            return;
        };
        let added = declare_remote_patterns_async(self, &module, &pub_tx, to_add).await;
        self.apply_subscription_diff(key, added);
    }

    pub(super) fn enqueue_observer(
        &self,
        pub_tx: &mpsc::UnboundedSender<Delivery>,
        delivery: Delivery,
    ) {
        self.0.observers_in_flight.fetch_add(1, Ordering::AcqRel);
        if pub_tx.send(delivery).is_err()
            && self.0.observers_in_flight.fetch_sub(1, Ordering::AcqRel) == 1
        {
            self.0.observers_drained.notify_waiters();
        }
    }

    /// Delivers a publish message directly to matching local modules, draining
    /// observers, and internal host subscribers in memory.
    pub(crate) fn deliver_local_publish(
        &self,
        meta: DeliveryMeta,
        payload: Vec<u8>,
        from_network: bool,
    ) {
        if from_network
            && self.effective_channel_locality(&meta.channel)
                == crate::asyncapi::ChannelLocality::Local
        {
            return;
        }
        let targets: Vec<(mpsc::UnboundedSender<Delivery>, String)> = {
            let mut out = Vec::new();
            let table = self.0.table.read().expect("orchestrator lock");
            for entry in &table.modules {
                for pat in entry.module.subscriptions() {
                    if channel_pattern_matches(&pat, &meta.channel)
                        && (!from_network
                            || !module_pattern_is_local_only(&entry.module, &meta.channel))
                    {
                        out.push((entry.pub_tx.clone(), pat));
                    }
                }
            }
            drop(table);
            let draining = self.0.draining.lock().unwrap_or_else(|e| e.into_inner());
            for entry in draining.iter() {
                for pat in entry.module.subscriptions() {
                    if channel_pattern_matches(&pat, &meta.channel)
                        && (!from_network
                            || !module_pattern_is_local_only(&entry.module, &meta.channel))
                    {
                        out.push((entry.pub_tx.clone(), pat));
                    }
                }
            }
            out
        };

        for (pub_tx, subscription) in targets {
            self.enqueue_observer(
                &pub_tx,
                Delivery {
                    meta: meta.clone(),
                    subscription,
                    payload: payload.clone(),
                },
            );
        }

        let host_cbs: Vec<HostPublishCallback> = {
            let subs = self.0.host_subs.lock().unwrap_or_else(|e| e.into_inner());
            subs.iter()
                .filter(|s| {
                    (!from_network || s.accept_remote)
                        && channel_pattern_matches(&s.pattern, &meta.channel)
                })
                .map(|s| Arc::clone(&s.cb))
                .collect()
        };
        for cb in host_cbs {
            cb(&meta, &payload);
        }
    }

    pub(crate) fn decode_network_publish(
        &self,
        prefix: &str,
        topic: &str,
        raw: Vec<u8>,
    ) -> Option<(DeliveryMeta, Vec<u8>)> {
        let channel = decode_pub_channel(prefix, topic).ok()?;
        if self.effective_channel_locality(&channel) == crate::asyncapi::ChannelLocality::Local {
            return None;
        }
        let (hdr, payload) = decode_frame::<PubFrameHeader>(&raw).ok()?;
        if hdr.origin_node == self.0.node_seg {
            return None;
        }
        let WirePubMeta {
            caller,
            call_chain,
            peer,
        } = hdr.meta;
        let caller = sanitize_remote_caller_for_role(self.role(), Some(caller));
        let call_chain = sanitize_remote_call_chain(call_chain, &caller);
        Some((
            DeliveryMeta {
                channel,
                caller,
                peer,
                call_chain,
            },
            payload,
        ))
    }

    /// Decodes a remote node-targeted pub/sub MQ frame and fans out locally.
    pub(crate) fn deliver_network_publish(&self, prefix: &str, topic: &str, raw: Vec<u8>) {
        if let Some((meta, payload)) = self.decode_network_publish(prefix, topic, raw) {
            self.deliver_local_publish(meta, payload, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    struct ToggleActiveModule {
        id: &'static str,
        active: Arc<AtomicBool>,
        http: bool,
    }

    impl BusModule for ToggleActiveModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new(self.id)
        }

        fn is_active(&self) -> bool {
            self.active.load(Ordering::Acquire)
        }

        fn handles_http(&self) -> bool {
            self.http
        }
    }

    #[test]
    fn is_active_and_http_handler_lookup_reflect_dormant_modules() {
        let orch = Orchestrator::new();
        let bus = orch.bus();
        let active_flag = Arc::new(AtomicBool::new(false));
        let id = "local/dormant-http";
        bus.mount_local(Arc::new(ToggleActiveModule {
            id,
            active: Arc::clone(&active_flag),
            http: true,
        }))
        .unwrap();

        assert!(bus.is_mounted(id));
        assert!(!bus.is_active(id));
        assert!(
            bus.http_handler_by_storage_key(&crate::identity::storage_key(id))
                .is_some()
        );

        active_flag.store(true, Ordering::Release);
        assert!(bus.is_active(id));
    }

    struct DynamicSubModule {
        id: &'static str,
        subs: std::sync::RwLock<Vec<String>>,
    }

    impl BusModule for DynamicSubModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new(self.id)
        }

        fn subscriptions(&self) -> Vec<String> {
            self.subs.read().unwrap().clone()
        }
    }

    #[test]
    fn apply_subscription_diff_reconciles_against_live_subscriptions_across_races() {
        let orch = Orchestrator::new();
        let bus = orch.bus();
        let module = Arc::new(DynamicSubModule {
            id: "local/dynamic-sub",
            subs: std::sync::RwLock::new(vec!["demo/a".into(), "demo/b".into()]),
        });
        let key = bus
            .mount_local(Arc::clone(&module) as Arc<dyn BusModule>)
            .unwrap();
        let mut fake_added = HashMap::new();
        fake_added.insert("demo/a".to_string(), MqSubscription::new(()));
        fake_added.insert("demo/b".to_string(), MqSubscription::new(()));
        bus.apply_subscription_diff(&key, fake_added);

        *module.subs.write().unwrap() = vec!["demo/b".into()];
        let mut stale_add = HashMap::new();
        stale_add.insert("demo/a".to_string(), MqSubscription::new(()));
        bus.apply_subscription_diff(&key, stale_add);

        let table = bus.0.table.read().unwrap();
        let entry = table.modules.iter().find(|e| e.key == key).unwrap();
        assert!(entry.remote_subs.contains_key("demo/b"));
        assert!(!entry.remote_subs.contains_key("demo/a"));
    }

    #[test]
    fn patterns_overlap_handles_multi_segment_wildcards() {
        assert!(patterns_overlap("agent/ext/**", "agent/ext/tool/run"));
        assert!(patterns_overlap("agent/ext/tool/run", "agent/ext/**"));
        assert!(!patterns_overlap("agent/ext/*", "agent/ext/tool/run"));
    }

    struct LocalityTestModule {
        id: &'static str,
        locality: &'static str,
        pub_pat: &'static str,
        gather_ch: &'static str,
        seen: Arc<Mutex<Vec<String>>>,
    }

    impl BusModule for LocalityTestModule {
        fn manifest(&self) -> ModuleManifest {
            let spec: crate::asyncapi::AsyncApiSpec = serde_json::from_value(serde_json::json!({
                "asyncapi": "3.0.0",
                "info": { "title": self.id, "version": "0.1.0" },
                "channels": {
                    "ev": {
                        "address": self.pub_pat,
                        "x-default-permissions": "allow"
                    },
                    "g": {
                        "address": self.gather_ch,
                        "x-default-permissions": "allow"
                    }
                },
                "operations": {
                    "recvEv": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/ev" },
                        "x-mode": "publish",
                        "x-locality": self.locality
                    },
                    "recvG": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/g" },
                        "x-mode": "gather",
                        "x-locality": self.locality
                    }
                }
            }))
            .expect("valid locality test asyncapi");
            ModuleManifest::new(self.id)
                .with_asyncapi(spec)
                .expect("compiled locality test manifest")
        }

        fn subscriptions(&self) -> Vec<String> {
            vec![self.pub_pat.to_string(), self.gather_ch.to_string()]
        }

        fn deliver(
            &self,
            _bus: &Bus,
            delivery: Delivery,
        ) -> futures::future::BoxFuture<'_, Result<Vec<u8>, String>> {
            self.seen.lock().unwrap().push(delivery.meta.channel);
            let id = self.id.as_bytes().to_vec();
            Box::pin(async move { Ok(id) })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn network_publish_and_gather_do_not_deadlock_under_concurrent_table_writes() {
        let orch = Orchestrator::new();
        let bus = orch.bus();
        let local_seen = Arc::new(Mutex::new(Vec::new()));
        let public_seen = Arc::new(Mutex::new(Vec::new()));

        let local_key = bus
            .mount_local(Arc::new(LocalityTestModule {
                id: "local/secret-mod",
                locality: "local",
                pub_pat: "demo/secret/*",
                gather_ch: "demo/secret-gather",
                seen: Arc::clone(&local_seen),
            }))
            .unwrap();
        bus.mount_local(Arc::new(LocalityTestModule {
            id: "local/public-mod",
            locality: "any",
            pub_pat: "demo/public/*",
            gather_ch: "demo/public-gather",
            seen: Arc::clone(&public_seen),
        }))
        .unwrap();

        // Sanity check locality enforcement before stress loop.
        bus.deliver_local_publish(
            DeliveryMeta {
                channel: "demo/secret/ping".into(),
                caller: ModuleKey::new("remote/peer"),
                peer: Some("peer-1".into()),
                call_chain: vec![ModuleKey::new("remote/peer")],
            },
            b"blocked".to_vec(),
            true,
        );
        bus.flush_observers().await;
        assert!(local_seen.lock().unwrap().is_empty());

        let secret_items = bus
            .gather_from_network(
                ModuleKey::host("host"),
                vec![ModuleKey::host("host")],
                None,
                "demo/secret-gather",
                Vec::new(),
                Some(1_000),
            )
            .await
            .expect("gather completes without invoking local-only receiver");
        assert!(secret_items.is_empty());
        assert!(local_seen.lock().unwrap().is_empty());

        let stop = Arc::new(AtomicBool::new(false));
        let stop_w = Arc::clone(&stop);
        let bus_w = bus.clone();
        let key_w = local_key.clone();
        let writer = tokio::task::spawn_blocking(move || {
            while !stop_w.load(Ordering::Acquire) {
                bus_w.replace_module_grants(&key_w, PermissionGrants::new());
            }
        });

        let bus_pub = bus.clone();
        let pub_task = tokio::spawn(async move {
            for _ in 0..200 {
                bus_pub.deliver_local_publish(
                    DeliveryMeta {
                        channel: "demo/public/ping".into(),
                        caller: ModuleKey::new("remote/peer"),
                        peer: Some("peer-1".into()),
                        call_chain: vec![ModuleKey::new("remote/peer")],
                    },
                    b"ok".to_vec(),
                    true,
                );
                bus_pub.deliver_local_publish(
                    DeliveryMeta {
                        channel: "demo/secret/ping".into(),
                        caller: ModuleKey::new("remote/peer"),
                        peer: Some("peer-1".into()),
                        call_chain: vec![ModuleKey::new("remote/peer")],
                    },
                    b"blocked".to_vec(),
                    true,
                );
            }
        });

        let bus_g = bus.clone();
        let gather_task = tokio::spawn(async move {
            for _ in 0..100 {
                let items = bus_g
                    .gather_from_network(
                        ModuleKey::host("host"),
                        vec![ModuleKey::host("host")],
                        None,
                        "demo/public-gather",
                        Vec::new(),
                        Some(1_000),
                    )
                    .await
                    .expect("public gather succeeds under concurrent table.write()");
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].source.as_str(), "local/public-mod");
            }
        });

        tokio::time::timeout(Duration::from_secs(3), async {
            pub_task.await.unwrap();
            gather_task.await.unwrap();
        })
        .await
        .expect("network publish and gather must not deadlock against concurrent table.write()");

        stop.store(true, Ordering::Release);
        writer.await.unwrap();
        bus.flush_observers().await;
        assert!(local_seen.lock().unwrap().is_empty());
        assert!(!public_seen.lock().unwrap().is_empty());
    }
}
