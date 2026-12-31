//! The module table, orchestrator, and single-session Zenoh-backed `Bus`.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use futures::stream::BoxStream;
use tokio::sync::{Notify, mpsc};
use zenoh::liveliness::LivelinessToken;
use zenoh::pubsub::Subscriber;
use zenoh::query::Queryable;

use super::lifecycle::{
    PatternTarget, declare_node_queryable, declare_patterns, declare_patterns_async,
};
use super::*;
use crate::asyncapi::CompiledAsyncApi;
use crate::identity::{canonicalize_channel, decode_channel_tail};
use crate::permission_broker::ApprovalBroker;
use crate::zenoh_proto::{
    CENTRAL_NODE_SEG, NetworkLink, WirePubMeta, build_local_session_config, format_peer_uid,
    fresh_connect_id, guest_liveliness_key, peer_node_seg, sanitize_remote_call_chain,
    sanitize_remote_caller_for_role, subscribe_guest_liveliness_stream, try_read_attachment,
};
use crate::zenoh_proto::{ZenohGuard, run_zenoh_sync, wasm_executor};

static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn next_instance_id() -> u64 {
    NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed)
}

pub(super) struct PatternDecl {
    pub(super) subs: Vec<ZenohGuard<Subscriber<()>>>,
    pub(super) _gather_qs: Vec<ZenohGuard<Queryable<()>>>,
}

pub(super) struct DrainingEntry {
    pub(super) module: Arc<dyn BusModule>,
    pub(super) _pubsub_guards: Vec<ZenohGuard<Subscriber<()>>>,
    pub(super) _pub_tx: mpsc::UnboundedSender<Delivery>,
}

pub(crate) struct ModuleEntry {
    pub(super) instance_id: u64,
    pub(super) key: ModuleKey,
    pub(super) module: Arc<dyn BusModule>,
    pub(super) manifest: ModuleManifest,
    pub(super) grants: PermissionGrants,
    pub(super) retired: tokio::sync::watch::Sender<bool>,
    pub(super) zenoh_subs: HashMap<String, PatternDecl>,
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
    pub(super) session: ZenohGuard<zenoh::Session>,
    pub(super) node_seg: String,
    pub(super) link: OnceLock<Weak<dyn NetworkLink>>,
    pub(super) _node_queryable: OnceLock<ZenohGuard<Queryable<()>>>,
    pub(super) table: RwLock<RoutingTable>,
    pub(super) connect_id: String,
    pub(super) loader: OnceLock<Arc<dyn Any + Send + Sync>>,
    pub(super) broker: Arc<ApprovalBroker>,
    pub(super) once_permits: Mutex<HashMap<(String, String), (usize, Instant)>>,
    pub(super) draining: Mutex<Vec<DrainingEntry>>,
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

pub(crate) fn open_local_session() -> zenoh::Session {
    run_zenoh_sync(async {
        let cfg = build_local_session_config().expect("local zenoh config builds");
        zenoh::open(cfg).await.expect("local zenoh session opens")
    })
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

    pub fn for_role(role: NodeRole) -> Self {
        let connect_id = fresh_connect_id();
        let node_seg = match role {
            NodeRole::Central => CENTRAL_NODE_SEG.to_string(),
            NodeRole::Peer => peer_node_seg(&format_peer_uid(&connect_id)),
        };
        Self::with_session(role, open_local_session(), node_seg, connect_id, false)
    }

    pub fn with_session(
        role: NodeRole,
        session: zenoh::Session,
        node_seg: String,
        connect_id: String,
        network_attached: bool,
    ) -> Self {
        let broker = Arc::new(ApprovalBroker::new());
        let inner = Arc::new(BusInner {
            session: ZenohGuard::new(session),
            node_seg,
            link: OnceLock::new(),
            _node_queryable: OnceLock::new(),
            table: RwLock::new(RoutingTable {
                role,
                ..RoutingTable::default()
            }),
            connect_id,
            loader: OnceLock::new(),
            broker,
            once_permits: Mutex::default(),
            draining: Mutex::default(),
            observers_in_flight: Arc::new(AtomicUsize::new(0)),
            observers_drained: Arc::new(Notify::new()),
        });
        let bus = Bus(inner, None);
        bus.0.broker.attach_bus(&bus);
        if network_attached && let Some(q) = declare_node_queryable(&bus) {
            let _ = bus.0._node_queryable.set(q);
        }
        Self { bus }
    }

    pub fn bus(&self) -> Bus {
        self.bus.clone()
    }
}

pub(crate) fn patterns_overlap(a: &str, b: &str) -> bool {
    match (
        zenoh::key_expr::keyexpr::new(a),
        zenoh::key_expr::keyexpr::new(b),
    ) {
        (Ok(ka), Ok(kb)) => ka.intersects(kb),
        _ => a == b,
    }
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

    pub(crate) fn attach_link(&self, link: Weak<dyn NetworkLink>) {
        let _ = self.0.link.set(link);
    }

    pub(crate) fn set_loader_any(&self, loader: Arc<dyn Any + Send + Sync>) {
        let _ = self.0.loader.set(loader);
    }

    pub(crate) fn loader_any(&self) -> Option<Arc<dyn Any + Send + Sync>> {
        self.0.loader.get().cloned()
    }

    pub(crate) fn network_link(&self) -> Option<Arc<dyn NetworkLink>> {
        self.0.link.get().and_then(Weak::upgrade)
    }

    pub(crate) fn session(&self) -> &zenoh::Session {
        &self.0.session
    }

    pub(super) fn session_and_node(&self) -> (&zenoh::Session, &str) {
        (&self.0.session, &self.0.node_seg)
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

    pub(crate) fn is_module_installing(&self, key: &ModuleKey) -> bool {
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .lifecycle
            .get(key)
            == Some(&Lifecycle::Installing)
    }

    /// Grants one short-lived single-use permission permit after an interactive
    /// `AllowOnce` response to `kernel/permissions/ensure`, so an immediate
    /// follow-up call (`process.spawn`, clipboard, or bus RPC) does not double-prompt.
    pub(crate) fn grant_once_permit(&self, caller: &str, channel: &str) {
        const ONCE_PERMIT_TTL: Duration = Duration::from_secs(30);
        const MAX_PERMITS: usize = 8;
        let now = Instant::now();
        let mut guard = self
            .0
            .once_permits
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, (count, exp)| *count > 0 && *exp > now);
        let entry = guard
            .entry((caller.to_string(), channel.to_string()))
            .or_insert((0, now + ONCE_PERMIT_TTL));
        entry.0 = entry.0.saturating_add(1).min(MAX_PERMITS);
        entry.1 = now + ONCE_PERMIT_TTL;
    }

    /// Consumes one live single-use permission permit matching `(caller, channel)`.
    pub(crate) fn take_once_permit(&self, caller: &str, channel: &str) -> bool {
        let now = Instant::now();
        let mut guard = self
            .0
            .once_permits
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, (count, exp)| *count > 0 && *exp > now);
        let exact_key = (caller.to_string(), channel.to_string());
        if let Some((count, _)) = guard.get_mut(&exact_key)
            && *count > 0
        {
            *count -= 1;
            if *count == 0 {
                guard.remove(&exact_key);
            }
            return true;
        }
        let matched_key = guard
            .keys()
            .find(|(c, pat)| c == caller && crate::identity::channel_pattern_matches(pat, channel))
            .cloned();
        if let Some(key) = matched_key
            && let Some((count, _)) = guard.get_mut(&key)
            && *count > 0
        {
            *count -= 1;
            if *count == 0 {
                guard.remove(&key);
            }
            return true;
        }
        false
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
        let zenoh_subs = self.build_decls_for(&key, Some(instance_id), &module, &grants, &pub_tx);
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
            zenoh_subs,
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

    pub(crate) async fn declare_liveliness(
        &self,
        caller: &ModuleKey,
        raw_channel: &str,
    ) -> Result<LivelinessToken, String> {
        let channel = canonicalize_channel(raw_channel)?;
        self.authorize_liveliness(caller, crate::asyncapi::OperationAction::Send, &channel)
            .await
            .map_err(|err| err.guest_error())?;
        let node_id = match self.role() {
            NodeRole::Central => CENTRAL_NODE_SEG.to_string(),
            NodeRole::Peer => self.peer_uid(),
        };
        let key_expr = guest_liveliness_key(&node_id, caller.as_str(), &channel)?;
        self.0
            .session
            .liveliness()
            .declare_token(&key_expr)
            .await
            .map_err(|err| err.to_string())
    }

    pub(crate) async fn subscribe_liveliness(
        &self,
        pattern: &str,
        history: bool,
    ) -> Result<BoxStream<'static, LivelinessEventData>, String> {
        subscribe_guest_liveliness_stream(&self.0.session, pattern, history).await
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

    pub(crate) fn central_link(&self) -> Option<Arc<dyn NetworkLink>> {
        self.network_link().filter(|l| l.is_central())
    }

    pub(crate) fn peer_link(&self) -> Option<Arc<dyn NetworkLink>> {
        self.network_link().filter(|l| !l.is_central())
    }

    pub fn connect_id(&self) -> String {
        self.0.connect_id.clone()
    }

    pub(crate) fn peer_uid(&self) -> String {
        if let Some(zpeer) = self.peer_link()
            && let Some(uid) = zpeer.peer_uid()
        {
            return uid.to_string();
        }
        format_peer_uid(&self.0.connect_id)
    }

    pub(super) fn build_decls_for(
        &self,
        key: &ModuleKey,
        instance_id: Option<u64>,
        module: &Arc<dyn BusModule>,
        grants: &PermissionGrants,
        pub_tx: &mpsc::UnboundedSender<Delivery>,
    ) -> HashMap<String, PatternDecl> {
        declare_patterns(
            self,
            PatternTarget {
                key,
                instance_id,
                module,
                grants,
                pub_tx,
            },
            module.subscriptions(),
            true,
        )
    }

    pub(super) async fn build_decls_for_async(
        &self,
        key: &ModuleKey,
        instance_id: Option<u64>,
        module: &Arc<dyn BusModule>,
        grants: &PermissionGrants,
        pub_tx: &mpsc::UnboundedSender<Delivery>,
    ) -> HashMap<String, PatternDecl> {
        declare_patterns_async(
            self,
            PatternTarget {
                key,
                instance_id,
                module,
                grants,
                pub_tx,
            },
            module.subscriptions(),
            true,
        )
        .await
    }

    #[cfg(test)]
    pub(crate) fn stage_draining(&self, module: Arc<dyn BusModule>) {
        let key = module_key_of(module.as_ref());
        let grants = module.grants();
        let pub_tx = spawn_observer_queue(self, key.clone(), None, Arc::clone(&module), &grants);
        let decls = declare_patterns(
            self,
            PatternTarget {
                key: &key,
                instance_id: None,
                module: &module,
                grants: &grants,
                pub_tx: &pub_tx,
            },
            module.subscriptions(),
            false,
        );
        let pubsub_guards = decls.into_values().flat_map(|d| d.subs).collect();
        self.0
            .draining
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(DrainingEntry {
                module,
                _pubsub_guards: pubsub_guards,
                _pub_tx: pub_tx,
            });
    }

    fn subscription_diff(&self, key: &ModuleKey) -> Option<SubscriptionDiff> {
        let (instance_id, module, grants, pub_tx, wanted, existing) = self
            .0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|e| e.key == *key)
            .map(|e| {
                (
                    e.instance_id,
                    Arc::clone(&e.module),
                    e.grants.clone(),
                    e.pub_tx.clone(),
                    e.module.subscriptions(),
                    e.zenoh_subs.keys().cloned().collect::<HashSet<_>>(),
                )
            })?;
        let wanted_set: HashSet<String> = wanted.into_iter().collect();
        let to_add: Vec<String> = wanted_set.difference(&existing).cloned().collect();
        let has_drop = existing.iter().any(|pat| !wanted_set.contains(pat));
        if to_add.is_empty() && !has_drop {
            return None;
        }
        Some(SubscriptionDiff {
            instance_id,
            module,
            grants,
            pub_tx,
            to_add,
        })
    }

    fn apply_subscription_diff(&self, key: &ModuleKey, added: HashMap<String, PatternDecl>) {
        let mut table = self.0.table.write().expect("orchestrator lock");
        if let Some(entry) = table.modules.iter_mut().find(|e| e.key == *key) {
            let current_wanted: HashSet<String> =
                entry.module.subscriptions().into_iter().collect();
            entry
                .zenoh_subs
                .retain(|pat, _| current_wanted.contains(pat));
            for (pat, decl) in added {
                if current_wanted.contains(&pat) {
                    entry.zenoh_subs.entry(pat).or_insert(decl);
                }
            }
        }
    }

    pub(crate) fn sync_module_subscriptions(&self, key: &ModuleKey) {
        let Some(diff) = self.subscription_diff(key) else {
            return;
        };
        let added = declare_patterns(
            self,
            PatternTarget {
                key,
                instance_id: Some(diff.instance_id),
                module: &diff.module,
                grants: &diff.grants,
                pub_tx: &diff.pub_tx,
            },
            diff.to_add,
            true,
        );
        self.apply_subscription_diff(key, added);
    }

    pub(crate) async fn sync_module_subscriptions_async(&self, key: &ModuleKey) {
        let Some(diff) = self.subscription_diff(key) else {
            return;
        };
        let added = declare_patterns_async(
            self,
            PatternTarget {
                key,
                instance_id: Some(diff.instance_id),
                module: &diff.module,
                grants: &diff.grants,
                pub_tx: &diff.pub_tx,
            },
            diff.to_add,
            true,
        )
        .await;
        self.apply_subscription_diff(key, added);
    }

    pub(super) fn decode_pub_sample(
        &self,
        prefix: &str,
        sample: &zenoh::sample::Sample,
        from_network: bool,
    ) -> Option<(String, WirePubMeta, Vec<u8>)> {
        let channel = decode_channel_tail(prefix, sample.key_expr().as_str()).ok()?;
        if from_network
            && self.effective_channel_locality(&channel) == crate::asyncapi::ChannelLocality::Local
        {
            return None;
        }
        let att = sample.attachment()?;
        let mut meta = serde_json::from_slice::<WirePubMeta>(&att.to_bytes()).ok()?;
        if from_network {
            let caller = sanitize_remote_caller_for_role(self.role(), Some(meta.caller));
            meta.call_chain = sanitize_remote_call_chain(meta.call_chain, &caller)
                .into_iter()
                .map(|k| k.0)
                .collect();
            meta.caller = caller.0;
        }
        Some((channel, meta, sample.payload().to_bytes().into_owned()))
    }

    pub(super) fn decode_gather_query(
        &self,
        query: &zenoh::query::Query,
        from_network: bool,
    ) -> Option<DecodedGather> {
        let att = try_read_attachment(query).ok()?;
        if from_network && self.role() != NodeRole::Central {
            return None;
        }
        let channel = decode_gather_channel(query.key_expr().as_str()).ok()?;
        let (caller, call_chain) = if from_network {
            let c = sanitize_remote_caller_for_role(self.role(), att.caller);
            let chain = sanitize_remote_call_chain(att.call_chain, &c);
            (c, chain)
        } else {
            let c = ModuleKey::new(att.caller.unwrap_or_else(|| "host/host".into()));
            let mut chain: Vec<ModuleKey> =
                att.call_chain.into_iter().map(ModuleKey::new).collect();
            if chain.last() != Some(&c) {
                chain.push(c.clone());
            }
            (c, chain)
        };
        let payload = query
            .payload()
            .map(|p| p.to_bytes().into_owned())
            .unwrap_or_default();
        Some(DecodedGather {
            caller,
            call_chain,
            peer: att.peer_uid,
            channel,
            payload,
            timeout_ms: att.timeout_ms,
            from_network,
        })
    }
}

struct SubscriptionDiff {
    instance_id: u64,
    module: Arc<dyn BusModule>,
    grants: PermissionGrants,
    pub_tx: mpsc::UnboundedSender<Delivery>,
    to_add: Vec<String>,
}

pub(super) struct DecodedGather {
    pub(super) caller: ModuleKey,
    pub(super) call_chain: Vec<ModuleKey>,
    pub(super) peer: Option<String>,
    pub(super) channel: String,
    pub(super) payload: Vec<u8>,
    pub(super) timeout_ms: Option<u64>,
    pub(super) from_network: bool,
}

fn decode_gather_channel(key_expr: &str) -> Result<String, String> {
    let mut parts = key_expr.splitn(6, '/');
    if (parts.next(), parts.next(), parts.next()) != (Some("ride"), Some("v1"), Some("g")) {
        return Err(format!("invalid gather key `{key_expr}`"));
    }
    let _node_seg = parts.next().ok_or("missing gather node segment")?;
    let _mod_seg = parts.next().ok_or("missing gather module segment")?;
    let path = parts.next().ok_or("missing gather channel path")?;
    canonicalize_channel(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DynamicSubModule {
        id: &'static str,
        subs: RwLock<Vec<String>>,
    }

    impl BusModule for DynamicSubModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new(self.id)
        }

        fn subscriptions(&self) -> Vec<String> {
            self.subs.read().unwrap().clone()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn apply_subscription_diff_reconciles_against_live_subscriptions_across_races() {
        let orch = Orchestrator::for_role(NodeRole::Central);
        let bus = orch.bus();
        let module = Arc::new(DynamicSubModule {
            id: "local/dyn",
            subs: RwLock::new(vec!["dyn/sub/a".into()]),
        });
        let key = bus.mount_local(module.clone()).expect("mount dynamic");

        // Race 1: pattern `b` is snapshotted into `to_add`, then unsubscribed before `apply_subscription_diff`.
        module.subs.write().unwrap().push("dyn/sub/b".into());
        let diff = bus.subscription_diff(&key).expect("diff sees b");
        assert_eq!(diff.to_add, vec!["dyn/sub/b".to_string()]);
        let added = declare_patterns_async(
            &bus,
            PatternTarget {
                key: &key,
                instance_id: Some(diff.instance_id),
                module: &diff.module,
                grants: &diff.grants,
                pub_tx: &diff.pub_tx,
            },
            diff.to_add,
            true,
        )
        .await;
        assert!(added.contains_key("dyn/sub/b"));
        module.subs.write().unwrap().retain(|p| p != "dyn/sub/b");
        bus.apply_subscription_diff(&key, added);
        {
            let table = bus.0.table.read().unwrap();
            let entry = table.modules.iter().find(|e| e.key == key).unwrap();
            assert!(
                !entry.zenoh_subs.contains_key("dyn/sub/b"),
                "unsubscribed pattern must not leak into zenoh_subs"
            );
            assert!(entry.zenoh_subs.contains_key("dyn/sub/a"));
        }

        // Race 2: pattern `a` is absent during `subscription_diff` (scheduled for drop), then re-subscribed before `apply_subscription_diff`.
        module.subs.write().unwrap().clear();
        let drop_diff = bus.subscription_diff(&key).expect("diff sees drop of a");
        assert!(drop_diff.to_add.is_empty());
        module.subs.write().unwrap().push("dyn/sub/a".into());
        bus.apply_subscription_diff(&key, HashMap::new());
        {
            let table = bus.0.table.read().unwrap();
            let entry = table.modules.iter().find(|e| e.key == key).unwrap();
            assert!(
                entry.zenoh_subs.contains_key("dyn/sub/a"),
                "re-subscribed pattern must not be dropped from zenoh_subs"
            );
        }
    }

    struct HttpStateModule {
        id: &'static str,
        active: std::sync::atomic::AtomicBool,
    }

    impl BusModule for HttpStateModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new(self.id)
        }

        fn is_active(&self) -> bool {
            self.active.load(std::sync::atomic::Ordering::Acquire)
        }

        fn handles_http(&self) -> bool {
            self.is_active()
        }
    }

    #[test]
    fn is_active_and_http_handler_lookup_reflect_dormant_modules() {
        let orch = Orchestrator::for_role(NodeRole::Peer);
        let bus = orch.bus();
        let active_mod = Arc::new(HttpStateModule {
            id: "local/active-http",
            active: std::sync::atomic::AtomicBool::new(true),
        });
        let dormant_mod = Arc::new(HttpStateModule {
            id: "local/dormant-http",
            active: std::sync::atomic::AtomicBool::new(false),
        });
        bus.mount_local(active_mod.clone()).expect("mount active");
        bus.mount_local(dormant_mod).expect("mount dormant");

        assert!(bus.is_mounted("local/active-http"));
        assert!(bus.is_active("local/active-http"));
        assert!(
            bus.http_handler_by_storage_key(&crate::identity::storage_key("local/active-http"))
                .is_some()
        );

        assert!(bus.is_mounted("local/dormant-http"));
        assert!(!bus.is_active("local/dormant-http"));
        assert!(
            bus.http_handler_by_storage_key(&crate::identity::storage_key("local/dormant-http"))
                .is_none()
        );

        active_mod
            .active
            .store(false, std::sync::atomic::Ordering::Release);
        assert!(!bus.is_active("local/active-http"));
        assert!(
            bus.http_handler_by_storage_key(&crate::identity::storage_key("local/active-http"))
                .is_none()
        );
    }

    #[test]
    fn patterns_overlap_handles_multi_segment_wildcards() {
        assert!(patterns_overlap("agent/ext/**", "agent/ext/tool/run"));
        assert!(patterns_overlap("agent/ext/tool/run", "agent/ext/**"));
        assert!(patterns_overlap("agent/*/live", "agent/foo/live"));
        assert!(!patterns_overlap("agent/ext/*", "peer/ext/*"));
        assert!(!patterns_overlap("agent/ext/*", "agent/ext/a/b"));
    }
}
