//! Zenoh session configuration builders, QoS helpers, unified remote query/stream
//! transport, inbound node queryable handler, and liveliness streams.

use std::time::Duration;

use serde::Serialize;
use zenoh::query::{ConsolidationMode, Query};

use super::protocol::{
    WireQueryMeta, WireReplyError, blob_key, decode_channel_tail, decode_guest_liveliness_key,
    guest_liveliness_sub_key,
};
use crate::auth::{ClientTlsAuth, RouterTlsAuth};
use crate::wasm::{
    Bus, BusCongestion, BusPriority, DeliveryStream, KernelError, ModuleKey, NodeRole, RequestNode,
    RequestOptions,
};

pub const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(60);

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

pub fn sanitize_remote_caller(raw: Option<String>) -> ModuleKey {
    match raw {
        Some(id) if matches!(id.as_str(), "host/host" | "host/peer" | "host/cli") => {
            ModuleKey::new(id)
        }
        Some(id) if !id.is_empty() && id != "host" && !id.starts_with("host/") => {
            ModuleKey::new(id)
        }
        _ => ModuleKey::new("remote/peer"),
    }
}

pub async fn classify_zenoh_connect_error(locator: &str, err_msg: &str) -> KernelError {
    let lower = err_msg.to_ascii_lowercase();
    let explicit_auth = [
        "usrpwd",
        "invalid user",
        "invalid password",
        "expected extension",
        "certificate",
        "unknownissuer",
        "badsignature",
        "decrypt",
        "handshake",
        "alert",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if explicit_auth || (lower.contains("unable to connect") && endpoint_reachable(locator).await) {
        KernelError::Unauthorized(format!(
            "daemon on {locator} rejected credentials: {err_msg}"
        ))
    } else {
        KernelError::Transport(format!("no daemon answered on {locator}: {err_msg}"))
    }
}

async fn endpoint_reachable(locator: &str) -> bool {
    let probe_timeout = Duration::from_millis(250);
    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    if let Some(path) = locator.strip_prefix("unixsock-stream/") {
        return matches!(
            tokio::time::timeout(probe_timeout, tokio::net::UnixStream::connect(path)).await,
            Ok(Ok(_))
        );
    }
    let Some((_, rest)) = locator.split_once('/') else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return false;
    }
    matches!(
        tokio::time::timeout(probe_timeout, tokio::net::TcpStream::connect(authority)).await,
        Ok(Ok(_))
    )
}

pub async fn fetch_verified_blob(
    session: &zenoh::Session,
    sha256: &str,
    timeout: Duration,
) -> Result<Vec<u8>, KernelError> {
    if !crate::bundle::is_valid_sha256_hex(sha256) {
        return Err(KernelError::invalid("invalid sha256 digest"));
    }
    let bytes = query_once(session, &blob_key(sha256), None, None, timeout).await?;
    if crate::bundle::sha256_hex(&bytes) != sha256 {
        return Err(KernelError::Internal(format!(
            "bundle blob {sha256} failed sha256 verification"
        )));
    }
    Ok(bytes)
}

fn build_req_attachment(
    peer_uid: Option<String>,
    caller: &ModuleKey,
    opts: &RequestOptions,
    stream: bool,
) -> (WireQueryMeta, Duration) {
    let att = WireQueryMeta {
        stream,
        peer_uid,
        caller: Some(caller.as_str().to_string()),
        target: opts.target.as_ref().map(|t| t.as_str().to_string()),
        allow_draining: opts.allow_draining,
        timeout_ms: opts.timeout_ms,
        local: false,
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
    pub(crate) payload: &'a [u8],
    pub(crate) opts: &'a RequestOptions,
}

pub(crate) async fn query_remote_unary(req: RemoteQuery<'_>) -> Result<Vec<u8>, KernelError> {
    let (att, timeout) = build_req_attachment(req.peer_uid, req.caller, req.opts, false);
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
    let (att, timeout) = build_req_attachment(req.peer_uid, req.caller, req.opts, true);
    open_reply_stream(
        req.session,
        req.key_expr,
        Some(req.payload.to_vec()),
        Some(&att),
        timeout,
    )
    .await
}

/// Unified inbound handler for every node's `ride/v1/q/<node_seg>/**` queryable.
pub(crate) async fn handle_inbound_node_query(bus: Bus, prefix: String, query: Query) {
    let att = read_attachment(&query);
    let (caller, peer_uid, unary_node) = match bus.role() {
        NodeRole::Center => (
            sanitize_remote_caller(att.caller.clone()),
            att.peer_uid.clone(),
            RequestNode::Auto,
        ),
        NodeRole::Peer => (
            ModuleKey::new(att.caller.clone().unwrap_or_else(|| "host/host".into())),
            None,
            RequestNode::Local,
        ),
    };
    let key_expr = query.key_expr().as_str();
    let channel = match decode_channel_tail(&prefix, key_expr) {
        Ok(ch) => ch,
        Err(err) => {
            reply_kernel_err(&query, &KernelError::invalid(err)).await;
            return;
        }
    };
    let payload = query
        .payload()
        .map(|p| p.to_bytes().into_owned())
        .unwrap_or_default();
    let opts = RequestOptions {
        node: if att.stream {
            RequestNode::Local
        } else {
            unary_node
        },
        allow_draining: att.allow_draining,
        target: att.target.map(ModuleKey::new),
        timeout_ms: att.timeout_ms,
    };
    if att.stream {
        match bus
            .request_stream_typed(caller, peer_uid, &channel, payload, opts, true)
            .await
        {
            Ok((responder, stream)) => {
                serve_delivery_stream(&query, &responder, stream).await;
            }
            Err(err) => reply_kernel_err(&query, &err).await,
        }
    } else {
        match bus
            .request_typed(caller, peer_uid, &channel, payload, opts, true)
            .await
        {
            Ok(bytes) => reply_ok_bytes(&query, bytes).await,
            Err(err) => reply_kernel_err(&query, &err).await,
        }
    }
}

/// Opens a Zenoh guest-liveliness subscriber stream directly backed by the
/// session's liveliness token table; dropping the returned stream drops the
/// Zenoh subscriber immediately.
pub async fn subscribe_guest_liveliness_stream(
    session: &zenoh::Session,
    pattern: &str,
    history: bool,
) -> Result<futures::stream::BoxStream<'static, crate::wasm::LivelinessEventData>, String> {
    use futures::StreamExt;
    use zenoh::sample::SampleKind;
    let key_expr = guest_liveliness_sub_key(pattern)?;
    let sub = crate::wasm::ZenohGuard::new(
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
            let peer = (node_id != "center").then_some(node_id);
            let alive = sample.kind() != SampleKind::Delete;
            return Some((
                crate::wasm::LivelinessEventData {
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

/// Declares a complete Zenoh queryable and spawns a task invoking `handler` for
/// each incoming query.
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

async fn serve_delivery_stream(query: &Query, responder: &ModuleKey, mut stream: DeliveryStream) {
    use futures::StreamExt;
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
                reply_wire_err(query, "refused", err, None).await;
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
    listen_locator: &str,
    tls: &RouterTlsAuth,
) -> Result<zenoh::Config, String> {
    crate::ensure_rustls_provider();
    let mut cfg = base_peer_config()?;
    insert_json(&mut cfg, "mode", &serde_json::json!("router"))?;
    insert_json(
        &mut cfg,
        "listen/endpoints",
        &serde_json::json!([listen_locator]),
    )?;
    insert_json(&mut cfg, "scouting/delay", &serde_json::json!(0))?;
    insert_json(
        &mut cfg,
        "connect/exit_on_failure",
        &serde_json::json!(false),
    )?;
    insert_json(
        &mut cfg,
        "transport/link/tls",
        &serde_json::json!({
            "root_ca_certificate_base64": tls.root_ca_b64,
            "listen_certificate_base64": tls.listen_cert_b64,
            "listen_private_key_base64": tls.listen_key_b64,
            "enable_mtls": false,
            "verify_name_on_connect": false,
        }),
    )?;
    insert_json(
        &mut cfg,
        "transport/auth/usrpwd/dictionary_file",
        &serde_json::json!(tls.dict_path.to_string_lossy()),
    )?;
    Ok(cfg)
}

pub fn build_client_config(
    connect_locator: &str,
    tls: &ClientTlsAuth,
    connect_timeout_ms: i64,
    exit_on_failure: bool,
    retry_init_ms: u64,
    retry_max_ms: u64,
) -> Result<zenoh::Config, String> {
    crate::ensure_rustls_provider();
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
        "transport/link/tls",
        &serde_json::json!({
            "root_ca_certificate_base64": tls.root_ca_b64,
            "enable_mtls": false,
            "verify_name_on_connect": false,
        }),
    )?;
    insert_json(
        &mut cfg,
        "transport/auth/usrpwd",
        &serde_json::json!({
            "user": tls.user,
            "password": tls.password,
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

pub fn read_attachment(query: &Query) -> WireQueryMeta {
    query
        .attachment()
        .and_then(|att| serde_json::from_slice(&att.to_bytes()).ok())
        .unwrap_or_default()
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

pub async fn reply_wire_err(query: &Query, code: &str, message: String, status: Option<u16>) {
    let payload = serde_json::to_vec(&WireReplyError::from_message(code, message, status))
        .unwrap_or_default();
    let _ = query.reply_err(payload).await;
}

pub fn decode_reply_err(bytes: &[u8]) -> KernelError {
    serde_json::from_slice::<WireReplyError>(bytes)
        .map(WireReplyError::into_kernel)
        .unwrap_or_else(|_| KernelError::Transport(String::from_utf8_lossy(bytes).into_owned()))
}

async fn open_reply_stream(
    session: &zenoh::Session,
    key_expr: &str,
    payload: Option<Vec<u8>>,
    attachment: Option<&WireQueryMeta>,
    open_timeout: Duration,
) -> Result<(ModuleKey, DeliveryStream), KernelError> {
    use futures::StreamExt;
    let mut builder = session
        .get(key_expr)
        .consolidation(ConsolidationMode::None)
        .timeout(open_timeout);
    if let Some(bytes) = payload {
        builder = builder.payload(bytes);
    }
    if let Some(att) = attachment {
        let encoded =
            serde_json::to_vec(att).map_err(|err| KernelError::internal(err.to_string()))?;
        builder = builder.attachment(encoded);
    }
    let replies = builder
        .await
        .map_err(|err| KernelError::Transport(err.to_string()))?;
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
    let replies = builder
        .await
        .map_err(|err| KernelError::Transport(err.to_string()))?;
    let reply = replies
        .recv_async()
        .await
        .map_err(|_| KernelError::Timeout(format!("no reply on `{key_expr}`")))?;
    match reply.result() {
        Ok(sample) => Ok(sample.payload().to_bytes().into_owned()),
        Err(err) => Err(decode_reply_err(&err.payload().to_bytes())),
    }
}
