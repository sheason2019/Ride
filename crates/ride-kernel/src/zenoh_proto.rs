//! Layer-2 Zenoh wire protocol helpers: key expressions, attachment envelopes,
//! QoS mappings, session config builders, query/stream RPC helpers, and the
//! [`NetworkLink`] abstraction implemented by `zenoh_net::{ZenohCentral, ZenohPeer}`.

use std::time::Duration;

use futures::StreamExt;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use zenoh::query::{ConsolidationMode, Query, QueryTarget};
use zenoh::sample::{Locality, SampleKind};

use crate::auth::{PeerAuth, RouterAuth};
use crate::foundation::{KernelError, ModuleKey, ensure_rustls_provider};
use crate::host::host_machine_code;
use crate::identity::{decode_channel_tail, decode_seg, encode_seg, parse_channel_pattern};

pub const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(60);

pub const CENTRAL_NODE_SEG: &str = "central";
pub const KEY_INFO: &str = "ride/v1/info";
pub const KEY_BUS_PUB_PREFIX: &str = "ride/v1/bus/pub/";
pub const KEY_LIVELINESS_PREFIX: &str = "ride/v1/liveliness/";

/// Stream of reply chunks yielded by `request-stream` / `deliver_stream`.
pub type DeliveryStream = BoxStream<'static, Result<Vec<u8>, String>>;

/// Zenoh congestion-control policy matching `ride:kernel/bus.congestion-control`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusCongestion {
    #[default]
    Drop,
    Block,
}

/// Zenoh priority class matching `ride:kernel/bus.priority`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusPriority {
    RealTime,
    InteractiveHigh,
    InteractiveLow,
    DataHigh,
    #[default]
    Data,
    DataLow,
    Background,
}

/// Node routing target for `Bus::request_from` / `Bus::request_stream_from`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RequestNode {
    #[default]
    Auto,
    Local,
    Central,
    Peer(String),
}

/// Host options for `Bus::request_from` matching `ride:kernel/bus.request-options`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestOptions {
    pub node: RequestNode,
    pub allow_draining: bool,
    pub target: Option<ModuleKey>,
    pub timeout_ms: Option<u64>,
    pub trace_id: Option<u64>,
}

/// Scope for `Bus::gather_from` matching `ride:kernel/bus.gather-scope`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GatherScope {
    #[default]
    All,
    Local,
    Central,
}

/// Host options for `Bus::gather_from` matching `ride:kernel/bus.gather-options`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GatherOptions {
    pub scope: GatherScope,
    pub timeout_ms: Option<u64>,
    pub trace_id: Option<u64>,
}

/// Destination scope for `Bus::publish_from` matching `ride:kernel/bus.publish-target`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PublishTarget {
    #[default]
    Broadcast,
    Local,
    Central,
    Peer(String),
}

/// Presence event yielded by guest liveliness subscriptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivelinessEventData {
    pub channel: String,
    pub caller: ModuleKey,
    pub peer: Option<String>,
    pub alive: bool,
}

/// One module reply yielded by a `gather` query on the Zenoh message bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContributionData {
    pub source: ModuleKey,
    pub outcome: Result<Vec<u8>, String>,
}

/// Sends a Zenoh `gather` query with `ConsolidationMode::None` and collects all
/// contributor replies tagged by their attachment source `ModuleKey`.
pub(crate) async fn collect_gather(
    session: &zenoh::Session,
    selector: &str,
    locality: Locality,
    timeout: Duration,
    att: Vec<u8>,
    payload: Vec<u8>,
) -> Result<Vec<ContributionData>, String> {
    let replies = session
        .get(selector)
        .target(QueryTarget::All)
        .consolidation(ConsolidationMode::None)
        .allowed_destination(locality)
        .timeout(timeout)
        .attachment(att)
        .payload(payload)
        .await
        .map_err(|err| err.to_string())?;
    let mut items = Vec::new();
    while let Ok(reply) = replies.recv_async().await {
        let Ok(sample) = reply.result() else {
            continue;
        };
        let Some(att) = sample.attachment() else {
            continue;
        };
        let source = ModuleKey::new(String::from_utf8_lossy(&att.to_bytes()).into_owned());
        let raw = sample.payload().to_bytes();
        let outcome = if sample.encoding() == &zenoh::bytes::Encoding::TEXT_PLAIN {
            Err(String::from_utf8_lossy(&raw).into_owned())
        } else {
            Ok(raw.into_owned())
        };
        items.push(ContributionData { source, outcome });
    }
    Ok(items)
}

/// Abstract link implemented by `ZenohCentral` and `ZenohPeer` so `wasm::Bus`
/// never imports concrete `zenoh_net` types or creates strong `Arc` cycles.
pub(crate) trait NetworkLink: Send + Sync {
    fn is_central(&self) -> bool;
    fn peer_uid(&self) -> Option<&str>;
    fn is_linked(&self) -> bool;
    fn linked_watch(&self) -> Option<watch::Receiver<bool>>;
    fn session(&self) -> Option<zenoh::Session>;
    fn wait_linked(
        &self,
        timeout: Duration,
    ) -> futures::future::BoxFuture<'_, Result<(), KernelError>>;
}

pub fn fresh_connect_id() -> String {
    uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect()
}

pub fn format_peer_uid(connect_id: &str) -> String {
    format!("{}@{connect_id}", host_machine_code())
}

pub fn peer_node_seg(peer_uid: &str) -> String {
    encode_seg(peer_uid)
}

pub fn node_query_prefix(node_seg: &str) -> String {
    format!("ride/v1/q/{node_seg}/")
}

pub fn node_query_sub(node_seg: &str) -> String {
    format!("ride/v1/q/{node_seg}/**")
}

pub fn node_query_key(node_seg: &str, channel: &str) -> Result<String, String> {
    Ok(format!(
        "{}{}",
        node_query_prefix(node_seg),
        parse_channel_pattern(channel)?
    ))
}

pub fn bus_pub_key(channel: &str) -> Result<String, String> {
    Ok(format!(
        "{KEY_BUS_PUB_PREFIX}{}",
        parse_channel_pattern(channel)?
    ))
}

pub fn node_pub_prefix(node_seg: &str) -> String {
    format!("ride/v1/pub/node/{node_seg}/")
}

pub fn node_pub_key(node_seg: &str, channel: &str) -> Result<String, String> {
    Ok(format!(
        "{}{}",
        node_pub_prefix(node_seg),
        parse_channel_pattern(channel)?
    ))
}

pub fn gather_decl_key(node_seg: &str, module_id: &str, pattern: &str) -> Result<String, String> {
    Ok(format!(
        "ride/v1/g/{node_seg}/{}/{}",
        encode_seg(module_id),
        parse_channel_pattern(pattern)?
    ))
}

pub fn gather_selector(node_seg: &str, channel: &str) -> Result<String, String> {
    Ok(format!(
        "ride/v1/g/{node_seg}/*/{}",
        parse_channel_pattern(channel)?
    ))
}

pub fn guest_liveliness_key(node_id: &str, caller: &str, channel: &str) -> Result<String, String> {
    Ok(format!(
        "{KEY_LIVELINESS_PREFIX}{}/{}/{}",
        encode_seg(node_id),
        encode_seg(caller),
        parse_channel_pattern(channel)?
    ))
}

pub fn guest_liveliness_sub_key(pattern: &str) -> Result<String, String> {
    Ok(format!(
        "{KEY_LIVELINESS_PREFIX}*/*/{}",
        parse_channel_pattern(pattern)?
    ))
}

pub fn decode_guest_liveliness_key(key_expr: &str) -> Result<(String, String, String), String> {
    let rest = key_expr
        .strip_prefix(KEY_LIVELINESS_PREFIX)
        .ok_or_else(|| format!("invalid liveliness key `{key_expr}`"))?;
    let mut parts = rest.splitn(3, '/');
    let node_seg = parts.next().ok_or("missing node segment")?;
    let caller_seg = parts.next().ok_or("missing caller segment")?;
    let path = parts.next().ok_or("missing channel path")?;
    let node_id = decode_seg(node_seg)?;
    let caller = decode_seg(caller_seg)?;
    let channel = crate::identity::canonicalize_channel(path)?;
    Ok((node_id, caller, channel))
}

pub fn map_congestion(c: BusCongestion) -> zenoh::qos::CongestionControl {
    match c {
        BusCongestion::Drop => zenoh::qos::CongestionControl::Drop,
        BusCongestion::Block => zenoh::qos::CongestionControl::Block,
    }
}

pub fn map_priority(p: BusPriority) -> zenoh::qos::Priority {
    use zenoh::qos::Priority;
    match p {
        BusPriority::RealTime => Priority::RealTime,
        BusPriority::InteractiveHigh => Priority::InteractiveHigh,
        BusPriority::InteractiveLow => Priority::InteractiveLow,
        BusPriority::DataHigh => Priority::DataHigh,
        BusPriority::Data => Priority::Data,
        BusPriority::DataLow => Priority::DataLow,
        BusPriority::Background => Priority::Background,
    }
}

pub fn sanitize_remote_caller_for_role(
    role: crate::wasm::NodeRole,
    raw: Option<String>,
) -> ModuleKey {
    match raw {
        Some(id)
            if role == crate::wasm::NodeRole::Central
                && matches!(id.as_str(), "host/host" | "host/peer" | "host/cli") =>
        {
            ModuleKey::new(id)
        }
        Some(id)
            if role == crate::wasm::NodeRole::Peer
                && matches!(id.as_str(), "host/kernel" | "host/host") =>
        {
            ModuleKey::new(id)
        }
        Some(id) if !id.is_empty() && id != "host" && !id.starts_with("host/") => {
            ModuleKey::new(id)
        }
        _ if role == crate::wasm::NodeRole::Peer => ModuleKey::new("remote/central"),
        _ => ModuleKey::new("remote/peer"),
    }
}

pub fn sanitize_remote_caller(raw: Option<String>) -> ModuleKey {
    sanitize_remote_caller_for_role(crate::wasm::NodeRole::Central, raw)
}

/// Sanitizes an untrusted remote `call_chain` received from a Peer over Zenoh:
/// caps depth and ensures the final hop matches the authenticated `caller`.
pub fn sanitize_remote_call_chain(raw: Vec<String>, caller: &ModuleKey) -> Vec<ModuleKey> {
    let max_hops = crate::permissions::MAX_CALL_CHAIN_DEPTH;
    let mut chain: Vec<ModuleKey> = raw
        .into_iter()
        .take(max_hops)
        .map(|hop| sanitize_remote_caller(Some(hop)))
        .collect();
    if chain.last() != Some(caller) {
        if chain.len() >= max_hops {
            chain.pop();
        }
        chain.push(caller.clone());
    }
    chain
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WireQueryMeta {
    #[serde(default)]
    pub stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default)]
    pub allow_draining: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireReplyError {
    pub code: String,
    pub message: String,
}

impl WireReplyError {
    pub fn from_kernel(err: &KernelError) -> Self {
        Self {
            code: err.code().to_string(),
            message: err.reason(),
        }
    }

    pub fn from_message(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub fn into_kernel(self) -> KernelError {
        match self.code.as_str() {
            "unauthorized" => KernelError::Unauthorized(self.message),
            "not_found" => KernelError::NotFound(self.message),
            "invalid_request" => KernelError::Invalid(self.message),
            "unavailable" => KernelError::Unavailable(self.message),
            "transport" => KernelError::Transport(self.message),
            "timeout" => KernelError::Timeout(self.message),
            "forbidden" => KernelError::Forbidden(self.message),
            "refused" => KernelError::Refused(self.message),
            _ => KernelError::Internal(self.message),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeReply {
    pub protocol: String,
    pub version: String,
    pub authenticated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WirePubMeta {
    pub caller: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
}

pub fn wasm_executor() -> &'static tokio::runtime::Runtime {
    static EXEC: std::sync::LazyLock<tokio::runtime::Runtime> = std::sync::LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(std::thread::available_parallelism().map_or(4, |n| n.get().clamp(4, 8)))
            .enable_all()
            .build()
            .expect("wasm executor runtime builds")
    });
    &EXEC
}

pub(crate) fn drop_zenoh_safe<T: Send + 'static>(val: T) {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread)
    {
        wasm_executor().spawn_blocking(move || drop(val));
    } else {
        drop(val);
    }
}

/// Drops any Zenoh RAII handle safely on `RuntimeFlavor::CurrentThread`.
pub(crate) struct ZenohGuard<T: Send + 'static>(Option<T>);

impl<T: Send + 'static> ZenohGuard<T> {
    pub(crate) fn new(val: T) -> Self {
        Self(Some(val))
    }
}

impl<T: Send + 'static> std::ops::Deref for ZenohGuard<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("zenoh guard active")
    }
}

impl<T: Send + 'static> Drop for ZenohGuard<T> {
    fn drop(&mut self) {
        if let Some(val) = self.0.take() {
            drop_zenoh_safe(val);
        }
    }
}

pub(crate) fn run_zenoh_sync<T: Send + 'static>(
    fut: impl std::future::Future<Output = T> + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    wasm_executor().spawn(async move {
        let _ = tx.send(fut.await);
    });
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| rx.recv().expect("zenoh sync task completed"))
        }
        _ => rx.recv().expect("zenoh sync task completed"),
    }
}

/// Subscribes to a host-published JSON channel on the Zenoh bus, ignoring
/// non-host senders and malformed payloads.
pub(crate) fn subscribe_host_pub<T, F>(
    bus: &crate::wasm::Bus,
    channel: &str,
    on_msg: F,
) -> Option<ZenohGuard<zenoh::pubsub::Subscriber<()>>>
where
    T: serde::de::DeserializeOwned + Send + 'static,
    F: Fn(T) + Send + Sync + 'static,
{
    let key = bus_pub_key(channel).ok()?;
    let session = bus.session().clone();
    let allowed_origin = match bus.role() {
        crate::wasm::NodeRole::Central => zenoh::sample::Locality::SessionLocal,
        crate::wasm::NodeRole::Peer => zenoh::sample::Locality::Any,
    };
    run_zenoh_sync(async move {
        session
            .declare_subscriber(&key)
            .allowed_origin(allowed_origin)
            .callback(move |sample| {
                let Some(att) = sample.attachment() else {
                    return;
                };
                let Ok(meta) = serde_json::from_slice::<WirePubMeta>(&att.to_bytes()) else {
                    return;
                };
                if !crate::wasm::ModuleKey::new(&meta.caller).is_host() {
                    return;
                }
                let Ok(msg) = serde_json::from_slice::<T>(&sample.payload().to_bytes()) else {
                    return;
                };
                on_msg(msg);
            })
            .await
            .ok()
            .map(ZenohGuard::new)
    })
}

pub async fn classify_zenoh_connect_error(
    locator: &str,
    err_msg: &str,
    http_status: Option<u16>,
) -> KernelError {
    if let Some(status) = http_status {
        return if matches!(status, 401 | 403) {
            KernelError::Unauthorized(format!(
                "central on {locator} rejected credentials (HTTP {status}): {err_msg}"
            ))
        } else {
            KernelError::Transport(format!(
                "central on {locator} returned HTTP {status} on /zenoh: {err_msg}"
            ))
        };
    }
    let lower = err_msg.to_ascii_lowercase();
    let explicit_auth = [
        "usrpwd",
        "invalid user",
        "invalid password",
        "expected extension",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if explicit_auth || (lower.contains("unable to connect") && endpoint_reachable(locator).await) {
        KernelError::Unauthorized(format!(
            "central on {locator} rejected credentials: {err_msg}"
        ))
    } else {
        KernelError::Transport(format!("no central answered on {locator}: {err_msg}"))
    }
}

async fn endpoint_reachable(locator: &str) -> bool {
    let probe_timeout = Duration::from_millis(250);
    let Ok(parsed) = url::Url::parse(locator) else {
        return false;
    };
    crate::zenoh_net::ws_tunnel::connect_url_tcp(&parsed, probe_timeout)
        .await
        .is_ok()
}

fn build_req_attachment(
    peer_uid: Option<String>,
    caller: &ModuleKey,
    call_chain: &[ModuleKey],
    opts: &RequestOptions,
    stream: bool,
) -> (WireQueryMeta, Duration) {
    let att = WireQueryMeta {
        stream,
        peer_uid,
        caller: Some(caller.as_str().to_string()),
        call_chain: call_chain.iter().map(|k| k.0.clone()).collect(),
        target: opts.target.as_ref().map(|t| t.as_str().to_string()),
        allow_draining: opts.allow_draining,
        timeout_ms: opts.timeout_ms,
    };
    let timeout = opts
        .timeout_ms
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_RPC_TIMEOUT);
    (att, timeout)
}

pub(crate) struct RemoteQuery<'a> {
    pub(crate) session: &'a zenoh::Session,
    pub(crate) peer_uid: Option<String>,
    pub(crate) key_expr: &'a str,
    pub(crate) caller: &'a ModuleKey,
    pub(crate) call_chain: &'a [ModuleKey],
    pub(crate) payload: &'a [u8],
    pub(crate) opts: &'a RequestOptions,
}

pub(crate) async fn query_remote_unary(req: RemoteQuery<'_>) -> Result<Vec<u8>, KernelError> {
    let (att, timeout) =
        build_req_attachment(req.peer_uid, req.caller, req.call_chain, req.opts, false);
    query_once(
        req.session,
        req.key_expr,
        Some(req.payload.to_vec()),
        Some(&att),
        timeout,
    )
    .await
}

pub(crate) async fn query_remote_stream(
    req: RemoteQuery<'_>,
) -> Result<(ModuleKey, DeliveryStream), KernelError> {
    let (att, timeout) =
        build_req_attachment(req.peer_uid, req.caller, req.call_chain, req.opts, true);
    open_reply_stream(
        req.session,
        req.key_expr,
        Some(req.payload.to_vec()),
        Some(&att),
        timeout,
    )
    .await
}

pub async fn subscribe_guest_liveliness_stream(
    session: &zenoh::Session,
    pattern: &str,
    history: bool,
) -> Result<BoxStream<'static, LivelinessEventData>, String> {
    let key_expr = guest_liveliness_sub_key(pattern)?;
    let sub = ZenohGuard::new(
        session
            .liveliness()
            .declare_subscriber(&key_expr)
            .history(history)
            .await
            .map_err(|err| err.to_string())?,
    );
    Ok(futures::stream::unfold(sub, |sub| async move {
        loop {
            let sample = sub.recv_async().await.ok()?;
            let raw_key = sample.key_expr().as_str();
            let Ok((node_id, caller, channel)) = decode_guest_liveliness_key(raw_key) else {
                continue;
            };
            let peer = (node_id != CENTRAL_NODE_SEG).then_some(node_id);
            let alive = sample.kind() != SampleKind::Delete;
            return Some((
                LivelinessEventData {
                    channel,
                    caller: ModuleKey::new(caller),
                    peer,
                    alive,
                },
                sub,
            ));
        }
    })
    .boxed())
}

pub async fn spawn_queryable<F, Fut>(
    session: &zenoh::Session,
    key_expr: &str,
    handler: F,
) -> Result<tokio::task::AbortHandle, String>
where
    F: Fn(Query) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let q = session
        .declare_queryable(key_expr)
        .complete(true)
        .await
        .map_err(|err| err.to_string())?;
    Ok(tokio::spawn(async move {
        while let Ok(query) = q.recv_async().await {
            handler(query).await;
        }
    })
    .abort_handle())
}

pub async fn serve_delivery_stream(
    query: &Query,
    responder: &ModuleKey,
    mut stream: DeliveryStream,
) {
    let key = query.key_expr().clone();
    if query
        .reply(key.clone(), Vec::<u8>::new())
        .attachment(responder.as_str().as_bytes())
        .await
        .is_err()
    {
        return;
    }
    while let Some(item) = stream.next().await {
        match item {
            Ok(chunk) => {
                if query.reply(key.clone(), chunk).await.is_err() {
                    break;
                }
            }
            Err(err) => {
                reply_wire_err(query, "refused", err).await;
                break;
            }
        }
    }
}

fn base_peer_config() -> Result<zenoh::Config, String> {
    let mut cfg = zenoh::Config::default();
    insert_json(
        &mut cfg,
        "scouting/multicast/enabled",
        &serde_json::json!(false),
    )?;
    insert_json(
        &mut cfg,
        "scouting/gossip/enabled",
        &serde_json::json!(false),
    )?;
    insert_json(&mut cfg, "adminspace/enabled", &serde_json::json!(false))?;
    Ok(cfg)
}

pub fn build_router_config(
    listen_locators: &[String],
    auth: &RouterAuth,
) -> Result<zenoh::Config, String> {
    if listen_locators.is_empty() {
        return Err("Zenoh router requires at least one listen endpoint".into());
    }
    let mut cfg = base_peer_config()?;
    insert_json(&mut cfg, "mode", &serde_json::json!("router"))?;
    insert_json(
        &mut cfg,
        "listen/endpoints",
        &serde_json::json!(listen_locators),
    )?;
    insert_json(&mut cfg, "scouting/delay", &serde_json::json!(0))?;
    insert_json(
        &mut cfg,
        "connect/exit_on_failure",
        &serde_json::json!(false),
    )?;
    insert_json(
        &mut cfg,
        "transport/auth/usrpwd/dictionary_file",
        &serde_json::json!(auth.dict_path.to_string_lossy()),
    )?;
    Ok(cfg)
}

pub fn build_peer_config(
    connect_locator: &str,
    auth: &PeerAuth,
    connect_timeout_ms: i64,
    exit_on_failure: bool,
    retry_init_ms: u64,
    retry_max_ms: u64,
) -> Result<zenoh::Config, String> {
    ensure_rustls_provider();
    let mut cfg = base_peer_config()?;
    insert_json(&mut cfg, "mode", &serde_json::json!("client"))?;
    insert_json(
        &mut cfg,
        "connect/endpoints",
        &serde_json::json!([connect_locator]),
    )?;
    insert_json(
        &mut cfg,
        "connect/timeout_ms",
        &serde_json::json!(connect_timeout_ms),
    )?;
    insert_json(
        &mut cfg,
        "connect/exit_on_failure",
        &serde_json::json!(exit_on_failure),
    )?;
    insert_json(
        &mut cfg,
        "connect/retry",
        &serde_json::json!({
            "period_init_ms": retry_init_ms,
            "period_max_ms": retry_max_ms,
            "period_increase_factor": 2,
        }),
    )?;
    insert_json(&mut cfg, "scouting/delay", &serde_json::json!(0))?;
    insert_json(
        &mut cfg,
        "transport/auth/usrpwd",
        &serde_json::json!({
            "user": auth.user,
            "password": auth.password,
        }),
    )?;
    Ok(cfg)
}

pub fn build_local_session_config() -> Result<zenoh::Config, String> {
    let mut cfg = base_peer_config()?;
    insert_json(&mut cfg, "mode", &serde_json::json!("peer"))?;
    insert_json(&mut cfg, "listen/endpoints", &serde_json::json!([]))?;
    insert_json(&mut cfg, "connect/endpoints", &serde_json::json!([]))?;
    Ok(cfg)
}

fn insert_json(cfg: &mut zenoh::Config, path: &str, val: &serde_json::Value) -> Result<(), String> {
    let encoded = serde_json::to_string(val).map_err(|err| err.to_string())?;
    cfg.insert_json5(path, &encoded)
        .map_err(|err| format!("zenoh config `{path}`: {err}"))
}

pub fn try_read_attachment(query: &Query) -> Result<WireQueryMeta, String> {
    let Some(att) = query.attachment() else {
        return Ok(WireQueryMeta::default());
    };
    serde_json::from_slice(&att.to_bytes())
        .map_err(|err| format!("malformed query attachment JSON: {err}"))
}

pub fn read_attachment(query: &Query) -> WireQueryMeta {
    try_read_attachment(query).unwrap_or_default()
}

pub async fn reply_ok_bytes(query: &Query, bytes: Vec<u8>) {
    let _ = query.reply(query.key_expr().clone(), bytes).await;
}

pub async fn reply_ok_json<T: Serialize>(query: &Query, value: &T) {
    match serde_json::to_vec(value) {
        Ok(bytes) => reply_ok_bytes(query, bytes).await,
        Err(err) => reply_kernel_err(query, &KernelError::internal(err.to_string())).await,
    }
}

pub async fn reply_kernel_err(query: &Query, err: &KernelError) {
    let payload = serde_json::to_vec(&WireReplyError::from_kernel(err)).unwrap_or_default();
    let _ = query.reply_err(payload).await;
}

pub async fn reply_wire_err(query: &Query, code: &str, message: String) {
    let payload =
        serde_json::to_vec(&WireReplyError::from_message(code, message)).unwrap_or_default();
    let _ = query.reply_err(payload).await;
}

pub fn decode_reply_err(bytes: &[u8]) -> KernelError {
    serde_json::from_slice::<WireReplyError>(bytes)
        .map(WireReplyError::into_kernel)
        .unwrap_or_else(|_| KernelError::Transport(String::from_utf8_lossy(bytes).into_owned()))
}

async fn send_query_get(
    session: &zenoh::Session,
    key_expr: &str,
    payload: Option<Vec<u8>>,
    attachment: Option<&WireQueryMeta>,
    timeout: Duration,
) -> Result<zenoh::handlers::FifoChannelHandler<zenoh::query::Reply>, KernelError> {
    let mut builder = session
        .get(key_expr)
        .consolidation(ConsolidationMode::None)
        .timeout(timeout);
    if let Some(bytes) = payload {
        builder = builder.payload(bytes);
    }
    if let Some(att) = attachment {
        let encoded =
            serde_json::to_vec(att).map_err(|err| KernelError::internal(err.to_string()))?;
        builder = builder.attachment(encoded);
    }
    builder
        .await
        .map_err(|err| KernelError::Transport(err.to_string()))
}

async fn open_reply_stream(
    session: &zenoh::Session,
    key_expr: &str,
    payload: Option<Vec<u8>>,
    attachment: Option<&WireQueryMeta>,
    open_timeout: Duration,
) -> Result<(ModuleKey, DeliveryStream), KernelError> {
    let replies = send_query_get(session, key_expr, payload, attachment, open_timeout).await?;
    let first = replies
        .recv_async()
        .await
        .map_err(|_| KernelError::Timeout(format!("no stream reply on `{key_expr}`")))?;
    let responder = match first.result() {
        Ok(sample) => {
            let Some(att) = sample.attachment() else {
                return Err(KernelError::Transport(format!(
                    "stream open frame missing responder attachment on `{key_expr}`"
                )));
            };
            ModuleKey::new(String::from_utf8_lossy(&att.to_bytes()).into_owned())
        }
        Err(err) => return Err(decode_reply_err(&err.payload().to_bytes())),
    };
    let stream = futures::stream::unfold((replies, false), |(rx, done)| async move {
        if done {
            return None;
        }
        let reply = rx.recv_async().await.ok()?;
        match reply.result() {
            Ok(sample) => Some((Ok(sample.payload().to_bytes().into_owned()), (rx, false))),
            Err(err) => Some((
                Err(decode_reply_err(&err.payload().to_bytes()).reason()),
                (rx, true),
            )),
        }
    })
    .boxed();
    Ok((responder, stream))
}

pub async fn query_once(
    session: &zenoh::Session,
    key_expr: &str,
    payload: Option<Vec<u8>>,
    attachment: Option<&WireQueryMeta>,
    timeout: Duration,
) -> Result<Vec<u8>, KernelError> {
    let replies = send_query_get(session, key_expr, payload, attachment, timeout).await?;
    let reply = replies
        .recv_async()
        .await
        .map_err(|_| KernelError::Timeout(format!("no reply on `{key_expr}`")))?;
    match reply.result() {
        Ok(sample) => Ok(sample.payload().to_bytes().into_owned()),
        Err(err) => Err(decode_reply_err(&err.payload().to_bytes())),
    }
}

/// Probes `KEY_INFO` until Central's queryables are actually routable over
/// `session`. Zenoh 1.10 can report a router ZID right after `OpenAck` before
/// the router face finishes registering, returning an immediate 0-reply
/// `ResponseFinal` (`KernelError::Timeout`); retry briefly within `timeout`.
pub async fn query_info_ready(
    session: &zenoh::Session,
    timeout: Duration,
) -> Result<ProbeReply, KernelError> {
    let deadline = tokio::time::Instant::now() + timeout;
    let backoffs = [0u64, 25, 50, 100, 200];
    let mut attempt = 0usize;
    loop {
        let delay_ms = backoffs.get(attempt).copied().unwrap_or(200);
        if delay_ms > 0 {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(KernelError::Timeout(format!("no reply on `{KEY_INFO}`")));
            }
            tokio::time::sleep(Duration::from_millis(delay_ms).min(deadline - now)).await;
            if session.info().routers_zid().await.next().is_none() {
                return Err(KernelError::Timeout(format!("no reply on `{KEY_INFO}`")));
            }
        }
        attempt += 1;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(KernelError::Timeout(format!("no reply on `{KEY_INFO}`")));
        }
        match query_once(session, KEY_INFO, None, None, remaining).await {
            Ok(bytes) => {
                return serde_json::from_slice(&bytes)
                    .map_err(|err| KernelError::internal(err.to_string()));
            }
            Err(KernelError::Timeout(msg)) => {
                if tokio::time::Instant::now() >= deadline
                    || session.info().routers_zid().await.next().is_none()
                {
                    return Err(KernelError::Timeout(msg));
                }
            }
            Err(err) => return Err(err),
        }
    }
}

pub fn decode_pub_channel(prefix: &str, key_expr: &str) -> Result<String, String> {
    decode_channel_tail(prefix, key_expr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_and_forbidden_refusals_keep_codes_and_statuses_on_the_wire() {
        let auth = WireReplyError::from_kernel(&KernelError::Unauthorized("no token".into()));
        assert_eq!(auth.code, "unauthorized");
        assert_eq!(auth.message, "no token");
        assert_eq!(
            auth.into_kernel(),
            KernelError::Unauthorized("no token".into())
        );

        let denied = WireReplyError::from_kernel(&KernelError::Forbidden("nope".into()));
        assert_eq!(denied.code, "forbidden");
        assert_eq!(denied.into_kernel(), KernelError::Forbidden("nope".into()));
    }
}
