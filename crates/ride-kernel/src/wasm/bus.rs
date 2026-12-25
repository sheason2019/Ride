//! The module table, orchestrator, and single-session Zenoh-backed `Bus`.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use futures::stream::BoxStream;
use tokio::sync::{Notify, mpsc};
use zenoh::liveliness::LivelinessToken;
use zenoh::pubsub::Subscriber;
use zenoh::query::Queryable;
use zenoh::sample::Locality;

use super::dispatch::is_local_only_channel;
use super::*;
use crate::identity::{
    KERNEL_ORIGIN, canonicalize_channel, channel_origin, decode_channel_tail, decode_seg,
    is_wildcard_channel, resolve_channel,
};
use crate::zenoh_proto::{
    CENTRAL_NODE_SEG, KEY_BUS_PUB_PREFIX, NetworkLink, WirePubMeta, build_local_session_config,
    bus_pub_key, format_peer_uid, fresh_connect_id, gather_decl_key, guest_liveliness_key,
    node_pub_key, node_pub_prefix, node_query_prefix, node_query_sub, peer_node_seg,
    read_attachment, sanitize_remote_caller, subscribe_guest_liveliness_stream,
};
use crate::zenoh_proto::{ZenohGuard, run_zenoh_sync, wasm_executor};

pub(super) struct PatternDecl {
    pub(super) bcast_sub: ZenohGuard<Subscriber<()>>,
    pub(super) node_sub: ZenohGuard<Subscriber<()>>,
    pub(super) _gather_q: Option<ZenohGuard<Queryable<()>>>,
}

pub(super) struct DrainingEntry {
    pub(super) module: Arc<dyn BusModule>,
    pub(super) _pubsub_guards: Vec<ZenohGuard<Subscriber<()>>>,
    pub(super) _pub_tx: mpsc::UnboundedSender<Delivery>,
}

pub(crate) struct ModuleEntry {
    pub(super) key: ModuleKey,
    pub(super) module: Arc<dyn BusModule>,
    pub(super) manifest: ModuleManifest,
    pub(super) permissions: ModulePermissions,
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
    pub(super) draining: Mutex<Vec<DrainingEntry>>,
    pub(super) observers_in_flight: Arc<AtomicUsize>,
    pub(super) observers_drained: Arc<Notify>,
}

#[derive(Clone)]
pub struct WeakBus(pub(super) Weak<BusInner>);

impl WeakBus {
    pub fn upgrade(&self) -> Option<Bus> {
        self.0.upgrade().map(|inner| Bus(inner, None))
    }
}

#[derive(Clone)]
pub struct Bus(
    pub(super) Arc<BusInner>,
    pub(super) Option<(ModuleKey, Arc<[String]>)>,
);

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
    module: Arc<dyn BusModule>,
) -> mpsc::UnboundedSender<Delivery> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Delivery>();
    let bus_w = if key.is_host() {
        bus.clone()
    } else {
        bus.scoped_for_module(&key, &module.manifest().capabilities)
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
            draining: Mutex::default(),
            observers_in_flight: Arc::new(AtomicUsize::new(0)),
            observers_drained: Arc::new(Notify::new()),
        });
        let bus = Bus(inner, None);
        if network_attached && let Some(q) = declare_node_queryable(&bus) {
            let _ = bus.0._node_queryable.set(q);
        }
        Self { bus }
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
        self.mount_local(module).map(drop)
    }

    pub async fn mount_and_start(&self, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
        self.mount(module).await
    }

    pub async fn swap_module(&self, name: &str, module: Arc<dyn BusModule>) -> Result<(), String> {
        self.swap(name, module).await
    }

    pub async fn unmount_module(&self, name: &str) -> Result<(), String> {
        self.unmount(name).await
    }

    pub fn bus(&self) -> Bus {
        self.bus.clone()
    }

    pub(crate) fn attach_link(&self, link: Weak<dyn NetworkLink>) {
        let _ = self.0.link.set(link);
    }
}

impl Bus {
    pub(crate) fn scoped_for_module(&self, key: &ModuleKey, capabilities: &[String]) -> Self {
        Self(
            Arc::clone(&self.0),
            Some((key.clone(), Arc::from(capabilities))),
        )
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

    pub(crate) fn running_module_keys(&self) -> Vec<(ModuleKey, Arc<dyn BusModule>)> {
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .map(|entry| (entry.key.clone(), Arc::clone(&entry.module)))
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
        let permissions = module.permissions();
        let pub_tx = spawn_observer_queue(self, key.clone(), Arc::clone(&module));
        let zenoh_subs = self.build_decls_for(&key, &module, &pub_tx);
        let (retired, _) = tokio::sync::watch::channel(false);
        let mut table = self.0.table.write().expect("orchestrator lock");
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

    pub(crate) fn validate_liveliness_channel(
        manifest: &ModuleManifest,
        caller: &ModuleKey,
        raw_channel: &str,
    ) -> Result<String, String> {
        let channel = resolve_channel(raw_channel, caller.as_str())?;
        if is_wildcard_channel(&channel) {
            return Err(format!(
                "liveliness token channel `{channel}` must not contain wildcards"
            ));
        }
        let Some(origin) = channel_origin(&channel) else {
            return Err(format!("invalid liveliness channel `{channel}`"));
        };
        if origin == KERNEL_ORIGIN {
            return Err(format!(
                "module `{caller}` cannot declare liveliness on kernel origin `{}`",
                KERNEL_ORIGIN
            ));
        }
        let owns = manifest.id == origin || caller.is_host();
        if !owns {
            return Err(format!(
                "module `{caller}` is not allowed to declare liveliness on `{channel}`"
            ));
        }
        Ok(channel)
    }

    pub(crate) async fn declare_liveliness(
        &self,
        manifest: &ModuleManifest,
        caller: &ModuleKey,
        raw_channel: &str,
    ) -> Result<LivelinessToken, String> {
        let channel = Self::validate_liveliness_channel(manifest, caller, raw_channel)?;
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

    pub fn module_capabilities(&self, key: &ModuleKey) -> Option<Vec<String>> {
        if let Some((inst_key, inst_caps)) = &self.1
            && inst_key == key
        {
            return Some(inst_caps.to_vec());
        }
        if let Some(caps) = self
            .0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.key == *key)
            .map(|entry| entry.manifest.capabilities.clone())
        {
            return Some(caps);
        }
        self.0
            .draining
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|e| e.module.manifest().id == key.0)
            .map(|e| e.module.manifest().capabilities)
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

    pub fn has_module_listener(&self, id: &str, channel: &str) -> bool {
        let key = ModuleKey::new(id);
        self.0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .any(|entry| entry.key == key && entry.module.is_subscribed(channel))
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
        module: &Arc<dyn BusModule>,
        pub_tx: &mpsc::UnboundedSender<Delivery>,
    ) -> HashMap<String, PatternDecl> {
        declare_patterns(self, key, module, pub_tx, module.subscriptions(), true)
    }

    pub(super) async fn build_decls_for_async(
        &self,
        key: &ModuleKey,
        module: &Arc<dyn BusModule>,
        pub_tx: &mpsc::UnboundedSender<Delivery>,
    ) -> HashMap<String, PatternDecl> {
        declare_patterns_async(self, key, module, pub_tx, module.subscriptions(), true).await
    }

    #[cfg(test)]
    pub(crate) fn stage_draining(&self, module: Arc<dyn BusModule>) {
        let key = module_key_of(module.as_ref());
        let pub_tx = spawn_observer_queue(self, key.clone(), Arc::clone(&module));
        let decls = declare_patterns(self, &key, &module, &pub_tx, module.subscriptions(), false);
        let pubsub_guards = decls
            .into_values()
            .flat_map(|d| [d.bcast_sub, d.node_sub])
            .collect();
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
            module,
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
        let added = declare_patterns(self, key, &diff.module, &diff.pub_tx, diff.to_add, true);
        self.apply_subscription_diff(key, added);
    }

    pub(crate) async fn sync_module_subscriptions_async(&self, key: &ModuleKey) {
        let Some(diff) = self.subscription_diff(key) else {
            return;
        };
        let added =
            declare_patterns_async(self, key, &diff.module, &diff.pub_tx, diff.to_add, true).await;
        self.apply_subscription_diff(key, added);
    }

    pub(super) fn decode_pub_sample(
        &self,
        prefix: &str,
        sample: &zenoh::sample::Sample,
    ) -> Option<(String, WirePubMeta, Vec<u8>)> {
        let channel = decode_channel_tail(prefix, sample.key_expr().as_str()).ok()?;
        let att = sample.attachment()?;
        let mut meta = serde_json::from_slice::<WirePubMeta>(&att.to_bytes()).ok()?;
        if self.role() == NodeRole::Central && !meta.local {
            meta.caller = sanitize_remote_caller(Some(meta.caller)).0;
        }
        if !ModuleKey::new(&meta.caller).is_host()
            && channel_origin(&channel) != Some(meta.caller.as_str())
        {
            return None;
        }
        Some((channel, meta, sample.payload().to_bytes().into_owned()))
    }

    fn decode_gather_query(&self, query: &zenoh::query::Query) -> Option<DecodedGather> {
        let att = read_attachment(query);
        if !att.local && self.role() != NodeRole::Central {
            return None;
        }
        let channel = decode_gather_channel(query.key_expr().as_str()).ok()?;
        let caller = if self.role() == NodeRole::Central && !att.local {
            sanitize_remote_caller(att.caller)
        } else {
            ModuleKey::new(att.caller.unwrap_or_else(|| "host/host".into()))
        };
        if !caller.is_host() && !super::manifest::is_allowed_guest_gather(caller.as_str(), &channel)
        {
            return None;
        }
        let payload = query
            .payload()
            .map(|p| p.to_bytes().into_owned())
            .unwrap_or_default();
        Some(DecodedGather {
            caller,
            peer: att.peer_uid,
            channel,
            payload,
            timeout_ms: att.timeout_ms,
        })
    }
}

struct SubscriptionDiff {
    module: Arc<dyn BusModule>,
    pub_tx: mpsc::UnboundedSender<Delivery>,
    to_add: Vec<String>,
}

struct DecodedGather {
    caller: ModuleKey,
    peer: Option<String>,
    channel: String,
    payload: Vec<u8>,
    timeout_ms: Option<u64>,
}

fn decode_gather_channel(key_expr: &str) -> Result<String, String> {
    let mut parts = key_expr.splitn(7, '/');
    let _ = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    );
    let origin_seg = parts.next().ok_or("missing gather origin segment")?;
    let path = parts.next().ok_or("missing gather channel path")?;
    let origin = decode_seg(origin_seg)?;
    canonicalize_channel(&format!("{origin}#{path}"))
}

async fn declare_module_sub(
    session: &zenoh::Session,
    key_expr: &str,
    prefix: String,
    origin: Locality,
    bus: Bus,
    pub_tx: mpsc::UnboundedSender<Delivery>,
    pattern: String,
) -> Result<Subscriber<()>, String> {
    session
        .declare_subscriber(key_expr)
        .allowed_origin(origin)
        .callback(move |sample| {
            let Some((channel, meta, payload)) = bus.decode_pub_sample(&prefix, &sample) else {
                return;
            };
            bus.0.observers_in_flight.fetch_add(1, Ordering::AcqRel);
            let delivery = Delivery {
                meta: DeliveryMeta {
                    channel,
                    caller: ModuleKey::new(meta.caller),
                    peer: meta.peer,
                },
                subscription: pattern.clone(),
                payload,
            };
            if pub_tx.send(delivery).is_err()
                && bus.0.observers_in_flight.fetch_sub(1, Ordering::AcqRel) == 1
            {
                bus.0.observers_drained.notify_waiters();
            }
        })
        .await
        .map_err(|err| err.to_string())
}

async fn declare_one_pattern(
    bus: Bus,
    key: ModuleKey,
    module: Arc<dyn BusModule>,
    pub_tx: mpsc::UnboundedSender<Delivery>,
    pat: String,
    include_gather: bool,
) -> Option<(String, PatternDecl)> {
    let session = (*bus.0.session).clone();
    let node_seg = bus.0.node_seg.clone();
    let role = bus.role();
    let (Ok(bk), Ok(nk)) = (bus_pub_key(&pat), node_pub_key(&node_seg, &pat)) else {
        return None;
    };
    let local_only = is_local_only_channel(&pat);
    let origin = if local_only {
        Locality::SessionLocal
    } else {
        Locality::Any
    };
    let bcast_fut = declare_module_sub(
        &session,
        &bk,
        KEY_BUS_PUB_PREFIX.to_string(),
        origin,
        bus.clone(),
        pub_tx.clone(),
        pat.clone(),
    );
    let node_fut = declare_module_sub(
        &session,
        &nk,
        node_pub_prefix(&node_seg),
        origin,
        bus.clone(),
        pub_tx,
        pat.clone(),
    );
    let gather_fut = async {
        if !include_gather || super::manifest::is_pub_only_channel(&pat) {
            return None;
        }
        let Ok(gk) = gather_decl_key(&node_seg, key.as_str(), &pat) else {
            return None;
        };
        let gather_origin = if role == NodeRole::Central && !local_only {
            Locality::Any
        } else {
            Locality::SessionLocal
        };
        let bus_g = if key.is_host() {
            bus.clone()
        } else {
            bus.scoped_for_module(&key, &module.manifest().capabilities)
        };
        let key_g = key.clone();
        let mod_g = Arc::clone(&module);
        let pat_g = pat.clone();
        session
            .declare_queryable(&gk)
            .allowed_origin(gather_origin)
            .callback(move |query| {
                let bus = bus_g.clone();
                let key = key_g.clone();
                let module = Arc::clone(&mod_g);
                let pattern = pat_g.clone();
                wasm_executor().spawn(async move {
                    let Some(g) = bus.decode_gather_query(&query) else {
                        return;
                    };
                    let delivery = Delivery {
                        meta: DeliveryMeta {
                            channel: g.channel,
                            caller: g.caller,
                            peer: g.peer,
                        },
                        subscription: pattern,
                        payload: g.payload,
                    };
                    let outcome = match g.timeout_ms.map(Duration::from_millis) {
                        Some(dur) => {
                            match tokio::time::timeout(dur, module.deliver(&bus, delivery)).await {
                                Ok(res) => res,
                                Err(_) => Err(format!(
                                    "gather subscriber `{key}` timed out after {}ms",
                                    dur.as_millis()
                                )),
                            }
                        }
                        None => module.deliver(&bus, delivery).await,
                    };
                    match outcome {
                        Ok(bytes) => {
                            let _ = query
                                .reply(query.key_expr().clone(), bytes)
                                .encoding(zenoh::bytes::Encoding::ZENOH_BYTES)
                                .attachment(key.as_str().as_bytes())
                                .await;
                        }
                        Err(err) => {
                            let _ = query
                                .reply(query.key_expr().clone(), err.into_bytes())
                                .encoding(zenoh::bytes::Encoding::TEXT_PLAIN)
                                .attachment(key.as_str().as_bytes())
                                .await;
                        }
                    }
                });
            })
            .await
            .ok()
            .map(ZenohGuard::new)
    };
    let (bcast_res, node_res, gather_q) =
        futures::future::join3(bcast_fut, node_fut, gather_fut).await;
    let (Ok(bcast_sub), Ok(node_sub)) = (bcast_res, node_res) else {
        return None;
    };
    Some((
        pat,
        PatternDecl {
            bcast_sub: ZenohGuard::new(bcast_sub),
            node_sub: ZenohGuard::new(node_sub),
            _gather_q: gather_q,
        },
    ))
}

async fn declare_patterns_async(
    bus: &Bus,
    key: &ModuleKey,
    module: &Arc<dyn BusModule>,
    pub_tx: &mpsc::UnboundedSender<Delivery>,
    patterns: impl IntoIterator<Item = String>,
    include_gather: bool,
) -> HashMap<String, PatternDecl> {
    let mut seen = HashSet::new();
    let list: Vec<String> = patterns
        .into_iter()
        .filter(|pat| seen.insert(pat.clone()))
        .collect();
    if list.is_empty() {
        return HashMap::new();
    }
    let decls = futures::future::join_all(list.into_iter().map(|pat| {
        declare_one_pattern(
            bus.clone(),
            key.clone(),
            Arc::clone(module),
            pub_tx.clone(),
            pat,
            include_gather,
        )
    }))
    .await;
    decls.into_iter().flatten().collect()
}

fn declare_patterns(
    bus: &Bus,
    key: &ModuleKey,
    module: &Arc<dyn BusModule>,
    pub_tx: &mpsc::UnboundedSender<Delivery>,
    patterns: Vec<String>,
    include_gather: bool,
) -> HashMap<String, PatternDecl> {
    if patterns.is_empty() {
        return HashMap::new();
    }
    let bus = bus.clone();
    let key = key.clone();
    let module = Arc::clone(module);
    let pub_tx = pub_tx.clone();
    run_zenoh_sync(async move {
        declare_patterns_async(&bus, &key, &module, &pub_tx, patterns, include_gather).await
    })
}

fn declare_node_queryable(bus: &Bus) -> Option<ZenohGuard<Queryable<()>>> {
    let sub_key = node_query_sub(&bus.0.node_seg);
    let prefix = node_query_prefix(&bus.0.node_seg);
    let session_c = (*bus.0.session).clone();
    let bus_c = bus.clone();
    run_zenoh_sync(async move {
        session_c
            .declare_queryable(&sub_key)
            .complete(true)
            .allowed_origin(Locality::Remote)
            .callback(move |query| {
                let bus = bus_c.clone();
                let prefix = prefix.clone();
                wasm_executor().spawn(async move {
                    super::dispatch::handle_inbound_node_query(bus, prefix, query).await;
                });
            })
            .await
            .ok()
            .map(ZenohGuard::new)
    })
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
            subs: RwLock::new(vec!["local/dyn#a".into()]),
        });
        let key = bus.mount_local(module.clone()).expect("mount dynamic");

        // Race 1: pattern `b` is snapshotted into `to_add`, then unsubscribed before `apply_subscription_diff`.
        module.subs.write().unwrap().push("local/dyn#b".into());
        let diff = bus.subscription_diff(&key).expect("diff sees b");
        assert_eq!(diff.to_add, vec!["local/dyn#b".to_string()]);
        let added =
            declare_patterns_async(&bus, &key, &diff.module, &diff.pub_tx, diff.to_add, true).await;
        assert!(added.contains_key("local/dyn#b"));
        module.subs.write().unwrap().retain(|p| p != "local/dyn#b");
        bus.apply_subscription_diff(&key, added);
        {
            let table = bus.0.table.read().unwrap();
            let entry = table.modules.iter().find(|e| e.key == key).unwrap();
            assert!(
                !entry.zenoh_subs.contains_key("local/dyn#b"),
                "unsubscribed pattern must not leak into zenoh_subs"
            );
            assert!(entry.zenoh_subs.contains_key("local/dyn#a"));
        }

        // Race 2: pattern `a` is absent during `subscription_diff` (scheduled for drop), then re-subscribed before `apply_subscription_diff`.
        module.subs.write().unwrap().clear();
        let drop_diff = bus.subscription_diff(&key).expect("diff sees drop of a");
        assert!(drop_diff.to_add.is_empty());
        module.subs.write().unwrap().push("local/dyn#a".into());
        bus.apply_subscription_diff(&key, HashMap::new());
        {
            let table = bus.0.table.read().unwrap();
            let entry = table.modules.iter().find(|e| e.key == key).unwrap();
            assert!(
                entry.zenoh_subs.contains_key("local/dyn#a"),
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
}
