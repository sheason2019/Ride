//! Backend-agnostic RPC, streaming RPC (with explicit cancellation), gather,
//! and readiness probe built solely on top of [`MqTransport::publish`] and
//! [`MqTransport::subscribe`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use futures::future::BoxFuture;
use tokio::sync::{mpsc, oneshot};

use crate::foundation::{KernelError, ModuleKey};

use super::protocol::{
    ContributionData, DeliveryStream, ProbeReply, RpcCancelFrame, RpcReplyHeader, RpcRequestHeader,
    RpcRequestKind, WireQueryMeta, WireReplyError, decode_contributions, decode_frame,
    encode_contributions, encode_frame, is_valid_node_seg, rpc_cancel_topic, rpc_reply_topic,
    rpc_req_topic,
};
use super::{MqSubscription, MqTransport, wasm_executor};

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

fn next_req_id() -> u64 {
    NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed)
}

pub enum RpcInboundReply {
    Unary(Result<Vec<u8>, KernelError>),
    Stream(Result<(ModuleKey, DeliveryStream), KernelError>),
    Gather(Result<Vec<ContributionData>, KernelError>),
}

pub struct RpcInboundRequest {
    pub kind: RpcRequestKind,
    pub channel: String,
    pub meta: WireQueryMeta,
    pub payload: Vec<u8>,
}

pub type RpcInboundHandler =
    Arc<dyn Fn(RpcInboundRequest) -> BoxFuture<'static, RpcInboundReply> + Send + Sync>;

type StreamChunkRx = mpsc::UnboundedReceiver<Result<Vec<u8>, String>>;
type StreamStartResult = Result<(ModuleKey, StreamChunkRx), KernelError>;
type ActiveStreamKey = (String, u64);
type ActiveStreamMap = Arc<Mutex<HashMap<ActiveStreamKey, (u64, oneshot::Sender<()>)>>>;

enum PendingStreamState {
    AwaitingStart(oneshot::Sender<StreamStartResult>),
    Streaming(mpsc::UnboundedSender<Result<Vec<u8>, String>>),
}

#[derive(Default)]
struct PendingTable {
    unary: HashMap<u64, oneshot::Sender<Result<Vec<u8>, KernelError>>>,
    gathers: HashMap<u64, oneshot::Sender<Result<Vec<ContributionData>, KernelError>>>,
    streams: HashMap<u64, PendingStreamState>,
}

struct CleanupPendingGuard {
    pending: Arc<Mutex<PendingTable>>,
    req_id: u64,
    kind: PendingKind,
}

#[derive(Clone, Copy)]
enum PendingKind {
    Unary,
    Gather,
}

impl Drop for CleanupPendingGuard {
    fn drop(&mut self) {
        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        match self.kind {
            PendingKind::Unary => {
                guard.unary.remove(&self.req_id);
            }
            PendingKind::Gather => {
                guard.gathers.remove(&self.req_id);
            }
        }
    }
}

struct ActiveStreamGuard {
    active: ActiveStreamMap,
    key: ActiveStreamKey,
    generation: u64,
}

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        let mut map = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if map
            .get(&self.key)
            .is_some_and(|(gen_id, _)| *gen_id == self.generation)
        {
            map.remove(&self.key);
        }
    }
}

struct ClientStreamCancelGuard {
    mq: Arc<dyn MqTransport>,
    my_node_seg: String,
    target_node_seg: String,
    req_id: u64,
    pending: Arc<Mutex<PendingTable>>,
    ended: Arc<AtomicBool>,
}

impl ClientStreamCancelGuard {
    fn cancel_if_active(&self) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .streams
            .remove(&self.req_id);
        if !self.ended.swap(true, Ordering::AcqRel) && !self.mq.is_closed() {
            let mq = Arc::clone(&self.mq);
            let topic = rpc_cancel_topic(&self.target_node_seg);
            let frame = RpcCancelFrame {
                reply_to: self.my_node_seg.clone(),
                req_id: self.req_id,
            };
            wasm_executor().spawn(async move {
                if let Ok(bytes) = serde_json::to_vec(&frame) {
                    let _ = mq.publish(&topic, bytes).await;
                }
            });
        }
    }
}

impl Drop for ClientStreamCancelGuard {
    fn drop(&mut self) {
        self.cancel_if_active();
    }
}

/// Pub/Sub-backed RPC endpoint shared by Central, Peer, and one-shot CLI clients.
pub struct MqRpcEndpoint {
    mq: Arc<dyn MqTransport>,
    my_node_seg: String,
    pending: Arc<Mutex<PendingTable>>,
    active_inbound_streams: ActiveStreamMap,
    _subs: Vec<MqSubscription>,
}

impl Drop for MqRpcEndpoint {
    fn drop(&mut self) {
        let senders: Vec<oneshot::Sender<()>> = self
            .active_inbound_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, (_, tx))| tx)
            .collect();
        for tx in senders {
            let _ = tx.send(());
        }
    }
}

impl MqRpcEndpoint {
    /// Opens a client-only RPC endpoint subscribing solely to its own reply inbox.
    pub async fn new_client(
        mq: Arc<dyn MqTransport>,
        reply_seg: String,
    ) -> Result<Arc<Self>, String> {
        let pending = Arc::new(Mutex::new(PendingTable::default()));
        let reply_sub = subscribe_replies(&mq, &reply_seg, Arc::clone(&pending)).await?;
        Ok(Arc::new(Self {
            mq,
            my_node_seg: reply_seg,
            pending,
            active_inbound_streams: Arc::new(Mutex::new(HashMap::new())),
            _subs: vec![reply_sub],
        }))
    }

    /// Opens a bidirectional node RPC endpoint serving inbound `Unary` / `Stream` /
    /// `Gather` / `Probe` requests plus stream cancellation.
    pub async fn new_node(
        mq: Arc<dyn MqTransport>,
        my_node_seg: String,
        handler: RpcInboundHandler,
    ) -> Result<Arc<Self>, String> {
        let pending = Arc::new(Mutex::new(PendingTable::default()));
        let active_inbound_streams: ActiveStreamMap = Arc::new(Mutex::new(HashMap::new()));
        let reply_sub = subscribe_replies(&mq, &my_node_seg, Arc::clone(&pending)).await?;
        let cancel_sub =
            subscribe_cancels(&mq, &my_node_seg, Arc::clone(&active_inbound_streams)).await?;
        let req_sub = subscribe_requests(
            &mq,
            &my_node_seg,
            handler,
            Arc::clone(&active_inbound_streams),
        )
        .await?;
        Ok(Arc::new(Self {
            mq,
            my_node_seg,
            pending,
            active_inbound_streams,
            _subs: vec![reply_sub, cancel_sub, req_sub],
        }))
    }

    pub fn transport(&self) -> &Arc<dyn MqTransport> {
        &self.mq
    }

    /// Sends a single `Probe` frame and decodes [`ProbeReply`].
    pub async fn probe_once(
        &self,
        target_node_seg: &str,
        timeout: Duration,
    ) -> Result<ProbeReply, KernelError> {
        let bytes = self
            .send_unary_kind(
                target_node_seg,
                RpcRequestKind::Probe,
                "",
                Vec::new(),
                WireQueryMeta::default(),
                timeout,
            )
            .await?;
        serde_json::from_slice(&bytes).map_err(|err| KernelError::internal(err.to_string()))
    }

    /// Retries `Probe` briefly within `timeout` while the underlying MQ broker
    /// propagates bidirectional subscriptions; stops immediately on terminal errors
    /// (e.g. malformed probe JSON or `Unauthorized`).
    pub async fn probe_ready(
        &self,
        target_node_seg: &str,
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
                    return Err(KernelError::Timeout(format!(
                        "no probe reply from `{target_node_seg}`"
                    )));
                }
                tokio::time::sleep(Duration::from_millis(delay_ms).min(deadline - now)).await;
            }
            attempt += 1;
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(KernelError::Timeout(format!(
                    "no probe reply from `{target_node_seg}`"
                )));
            }
            let per_attempt = remaining.min(Duration::from_millis(250));
            match self.probe_once(target_node_seg, per_attempt).await {
                Ok(reply) => return Ok(reply),
                Err(KernelError::Timeout(msg)) => {
                    if tokio::time::Instant::now() >= deadline || self.mq.is_closed() {
                        return Err(KernelError::Timeout(msg));
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }

    pub async fn request_unary(
        &self,
        target_node_seg: &str,
        channel: &str,
        payload: Vec<u8>,
        meta: WireQueryMeta,
        timeout: Duration,
    ) -> Result<Vec<u8>, KernelError> {
        self.send_unary_kind(
            target_node_seg,
            RpcRequestKind::Unary,
            channel,
            payload,
            meta,
            timeout,
        )
        .await
    }

    async fn send_unary_kind(
        &self,
        target_node_seg: &str,
        kind: RpcRequestKind,
        channel: &str,
        payload: Vec<u8>,
        meta: WireQueryMeta,
        timeout: Duration,
    ) -> Result<Vec<u8>, KernelError> {
        let req_id = next_req_id();
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unary
            .insert(req_id, tx);
        let _guard = CleanupPendingGuard {
            pending: Arc::clone(&self.pending),
            req_id,
            kind: PendingKind::Unary,
        };
        let frame = encode_frame(
            &RpcRequestHeader {
                req_id,
                reply_to: self.my_node_seg.clone(),
                kind,
                channel: channel.to_string(),
                meta,
            },
            &payload,
        )
        .map_err(KernelError::internal)?;
        self.mq
            .publish(&rpc_req_topic(target_node_seg), frame)
            .await
            .map_err(KernelError::Transport)?;
        tokio::time::timeout(timeout, rx)
            .await
            .map_err(|_| KernelError::Timeout(format!("no reply on `{channel}`")))?
            .map_err(|_| KernelError::Transport(format!("reply channel closed on `{channel}`")))?
    }

    pub async fn gather(
        &self,
        target_node_seg: &str,
        channel: &str,
        payload: Vec<u8>,
        meta: WireQueryMeta,
        timeout: Duration,
    ) -> Result<Vec<ContributionData>, KernelError> {
        let req_id = next_req_id();
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .gathers
            .insert(req_id, tx);
        let _guard = CleanupPendingGuard {
            pending: Arc::clone(&self.pending),
            req_id,
            kind: PendingKind::Gather,
        };
        let frame = encode_frame(
            &RpcRequestHeader {
                req_id,
                reply_to: self.my_node_seg.clone(),
                kind: RpcRequestKind::Gather,
                channel: channel.to_string(),
                meta,
            },
            &payload,
        )
        .map_err(KernelError::internal)?;
        self.mq
            .publish(&rpc_req_topic(target_node_seg), frame)
            .await
            .map_err(KernelError::Transport)?;
        tokio::time::timeout(timeout, rx)
            .await
            .map_err(|_| KernelError::Timeout(format!("no gather reply on `{channel}`")))?
            .map_err(|_| {
                KernelError::Transport(format!("gather reply channel closed on `{channel}`"))
            })?
    }

    pub async fn request_stream(
        &self,
        target_node_seg: &str,
        channel: &str,
        payload: Vec<u8>,
        meta: WireQueryMeta,
        timeout: Duration,
    ) -> Result<(ModuleKey, DeliveryStream), KernelError> {
        self.request_stream_with_id(
            next_req_id(),
            target_node_seg,
            channel,
            payload,
            meta,
            timeout,
        )
        .await
    }

    async fn request_stream_with_id(
        &self,
        req_id: u64,
        target_node_seg: &str,
        channel: &str,
        payload: Vec<u8>,
        meta: WireQueryMeta,
        timeout: Duration,
    ) -> Result<(ModuleKey, DeliveryStream), KernelError> {
        let deadline = tokio::time::Instant::now() + timeout;
        let (start_tx, start_rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .streams
            .insert(req_id, PendingStreamState::AwaitingStart(start_tx));
        let ended = Arc::new(AtomicBool::new(false));
        let cancel_guard = ClientStreamCancelGuard {
            mq: Arc::clone(&self.mq),
            my_node_seg: self.my_node_seg.clone(),
            target_node_seg: target_node_seg.to_string(),
            req_id,
            pending: Arc::clone(&self.pending),
            ended: Arc::clone(&ended),
        };
        let frame = match encode_frame(
            &RpcRequestHeader {
                req_id,
                reply_to: self.my_node_seg.clone(),
                kind: RpcRequestKind::Stream,
                channel: channel.to_string(),
                meta,
            },
            &payload,
        ) {
            Ok(frame) => frame,
            Err(err) => {
                ended.store(true, Ordering::Release);
                return Err(KernelError::internal(err));
            }
        };
        if let Err(err) = self
            .mq
            .publish(&rpc_req_topic(target_node_seg), frame)
            .await
        {
            ended.store(true, Ordering::Release);
            return Err(KernelError::Transport(err));
        }
        let start_res = match tokio::time::timeout_at(deadline, start_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => {
                return Err(KernelError::Transport(format!(
                    "stream start channel closed on `{channel}`"
                )));
            }
            Err(_) => {
                return Err(KernelError::Timeout(format!(
                    "no stream reply on `{channel}`"
                )));
            }
        };
        let (responder, rx) = match start_res {
            Ok(pair) => pair,
            Err(err) => {
                ended.store(true, Ordering::Release);
                return Err(err);
            }
        };
        let channel_name = channel.to_string();
        let timeout_ms = timeout.as_millis();
        let stream = futures::stream::unfold(
            (rx, cancel_guard, ended, false),
            move |(mut rx, guard, ended, done)| {
                let channel_name = channel_name.clone();
                async move {
                    if done {
                        return None;
                    }
                    match tokio::time::timeout_at(deadline, rx.recv()).await {
                        Ok(Some(Ok(chunk))) => Some((Ok(chunk), (rx, guard, ended, false))),
                        Ok(Some(Err(err))) => {
                            ended.store(true, Ordering::Release);
                            Some((Err(err), (rx, guard, ended, true)))
                        }
                        Ok(None) => {
                            ended.store(true, Ordering::Release);
                            None
                        }
                        Err(_) => {
                            guard.cancel_if_active();
                            Some((
                                Err(format!(
                                    "stream on `{channel_name}` timed out after {timeout_ms}ms"
                                )),
                                (rx, guard, ended, true),
                            ))
                        }
                    }
                }
            },
        )
        .boxed();
        Ok((responder, stream))
    }
}

async fn subscribe_replies(
    mq: &Arc<dyn MqTransport>,
    my_node_seg: &str,
    pending: Arc<Mutex<PendingTable>>,
) -> Result<MqSubscription, String> {
    let topic = rpc_reply_topic(my_node_seg);
    mq.subscribe(
        &topic,
        Arc::new(move |_topic, raw| {
            let Ok((hdr, payload)) = decode_frame::<RpcReplyHeader>(&raw) else {
                return;
            };
            dispatch_reply(&pending, hdr, payload);
        }),
    )
    .await
}

fn dispatch_reply(pending: &Arc<Mutex<PendingTable>>, hdr: RpcReplyHeader, payload: Vec<u8>) {
    let mut table = pending.lock().unwrap_or_else(|e| e.into_inner());
    match hdr {
        RpcReplyHeader::Ok { req_id } => {
            if let Some(tx) = table.unary.remove(&req_id) {
                let _ = tx.send(Ok(payload));
            }
        }
        RpcReplyHeader::Err { req_id, error } => {
            let kerr = error.into_kernel();
            if let Some(tx) = table.unary.remove(&req_id) {
                let _ = tx.send(Err(kerr));
                return;
            }
            if let Some(tx) = table.gathers.remove(&req_id) {
                let _ = tx.send(Err(kerr));
                return;
            }
            if let Some(state) = table.streams.remove(&req_id) {
                match state {
                    PendingStreamState::AwaitingStart(tx) => {
                        let _ = tx.send(Err(kerr));
                    }
                    PendingStreamState::Streaming(tx) => {
                        let _ = tx.send(Err(kerr.reason()));
                    }
                }
            }
        }
        RpcReplyHeader::GatherOk { req_id } => {
            if let Some(tx) = table.gathers.remove(&req_id) {
                let decoded = decode_contributions(&payload).map_err(KernelError::internal);
                let _ = tx.send(decoded);
            }
        }
        RpcReplyHeader::StreamStart { req_id, responder } => {
            if let Some(PendingStreamState::AwaitingStart(start_tx)) = table.streams.remove(&req_id)
            {
                let (chunk_tx, chunk_rx) = mpsc::unbounded_channel();
                if start_tx
                    .send(Ok((ModuleKey::new(responder), chunk_rx)))
                    .is_ok()
                {
                    table
                        .streams
                        .insert(req_id, PendingStreamState::Streaming(chunk_tx));
                }
            }
        }
        RpcReplyHeader::StreamChunk { req_id, seq: _ } => {
            if let Some(PendingStreamState::Streaming(tx)) = table.streams.get(&req_id)
                && tx.send(Ok(payload)).is_err()
            {
                table.streams.remove(&req_id);
            }
        }
        RpcReplyHeader::StreamEnd { req_id } => {
            table.streams.remove(&req_id);
        }
    }
}

async fn subscribe_cancels(
    mq: &Arc<dyn MqTransport>,
    my_node_seg: &str,
    active_streams: ActiveStreamMap,
) -> Result<MqSubscription, String> {
    let topic = rpc_cancel_topic(my_node_seg);
    mq.subscribe(
        &topic,
        Arc::new(move |_topic, raw| {
            let Ok(frame) = serde_json::from_slice::<RpcCancelFrame>(&raw) else {
                return;
            };
            if !is_valid_node_seg(&frame.reply_to) {
                return;
            }
            if let Some((_, tx)) = active_streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(frame.reply_to, frame.req_id))
            {
                let _ = tx.send(());
            }
        }),
    )
    .await
}

async fn subscribe_requests(
    mq: &Arc<dyn MqTransport>,
    my_node_seg: &str,
    handler: RpcInboundHandler,
    active_streams: ActiveStreamMap,
) -> Result<MqSubscription, String> {
    let topic = rpc_req_topic(my_node_seg);
    let mq_c = Arc::clone(mq);
    mq.subscribe(
        &topic,
        Arc::new(move |_topic, raw| {
            let Ok((hdr, payload)) = decode_frame::<RpcRequestHeader>(&raw) else {
                return;
            };
            if !is_valid_node_seg(&hdr.reply_to) {
                return;
            }
            let stream_cancel = (hdr.kind == RpcRequestKind::Stream).then(|| {
                let key = (hdr.reply_to.clone(), hdr.req_id);
                let generation = next_req_id();
                let (cancel_tx, cancel_rx) = oneshot::channel();
                active_streams
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key.clone(), (generation, cancel_tx));
                let guard = ActiveStreamGuard {
                    active: Arc::clone(&active_streams),
                    key,
                    generation,
                };
                (guard, cancel_rx)
            });
            let mq = Arc::clone(&mq_c);
            let handler = Arc::clone(&handler);
            wasm_executor().spawn(async move {
                serve_inbound_request(mq, handler, hdr, payload, stream_cancel).await;
            });
        }),
    )
    .await
}

async fn send_reply_frame(
    mq: &Arc<dyn MqTransport>,
    reply_topic: &str,
    hdr: &RpcReplyHeader,
    payload: &[u8],
) -> bool {
    let Ok(bytes) = encode_frame(hdr, payload) else {
        return false;
    };
    mq.publish(reply_topic, bytes).await.is_ok()
}

async fn serve_inbound_request(
    mq: Arc<dyn MqTransport>,
    handler: RpcInboundHandler,
    hdr: RpcRequestHeader,
    payload: Vec<u8>,
    stream_cancel: Option<(ActiveStreamGuard, oneshot::Receiver<()>)>,
) {
    if let Some((_guard, cancel_rx)) = stream_cancel {
        tokio::select! {
            biased;
            _ = cancel_rx => {}
            _ = serve_inbound_inner(mq, handler, hdr, payload) => {}
        }
    } else {
        serve_inbound_inner(mq, handler, hdr, payload).await;
    }
}

async fn serve_inbound_inner(
    mq: Arc<dyn MqTransport>,
    handler: RpcInboundHandler,
    hdr: RpcRequestHeader,
    payload: Vec<u8>,
) {
    let req_id = hdr.req_id;
    let reply_topic = rpc_reply_topic(&hdr.reply_to);
    let req = RpcInboundRequest {
        kind: hdr.kind,
        channel: hdr.channel,
        meta: hdr.meta,
        payload,
    };
    match handler(req).await {
        RpcInboundReply::Unary(Ok(bytes)) => {
            let _ =
                send_reply_frame(&mq, &reply_topic, &RpcReplyHeader::Ok { req_id }, &bytes).await;
        }
        RpcInboundReply::Unary(Err(err))
        | RpcInboundReply::Stream(Err(err))
        | RpcInboundReply::Gather(Err(err)) => {
            let _ = send_reply_frame(
                &mq,
                &reply_topic,
                &RpcReplyHeader::Err {
                    req_id,
                    error: WireReplyError::from_kernel(&err),
                },
                &[],
            )
            .await;
        }
        RpcInboundReply::Gather(Ok(items)) => match encode_contributions(&items) {
            Ok(bytes) => {
                let _ = send_reply_frame(
                    &mq,
                    &reply_topic,
                    &RpcReplyHeader::GatherOk { req_id },
                    &bytes,
                )
                .await;
            }
            Err(err) => {
                let _ = send_reply_frame(
                    &mq,
                    &reply_topic,
                    &RpcReplyHeader::Err {
                        req_id,
                        error: WireReplyError::from_message("internal", err),
                    },
                    &[],
                )
                .await;
            }
        },
        RpcInboundReply::Stream(Ok((responder, mut stream))) => {
            if !send_reply_frame(
                &mq,
                &reply_topic,
                &RpcReplyHeader::StreamStart {
                    req_id,
                    responder: responder.as_str().to_string(),
                },
                &[],
            )
            .await
            {
                return;
            }
            let mut seq = 0u64;
            while let Some(item) = stream.next().await {
                match item {
                    Ok(chunk) => {
                        if !send_reply_frame(
                            &mq,
                            &reply_topic,
                            &RpcReplyHeader::StreamChunk { req_id, seq },
                            &chunk,
                        )
                        .await
                        {
                            return;
                        }
                        seq += 1;
                    }
                    Err(err) => {
                        let _ = send_reply_frame(
                            &mq,
                            &reply_topic,
                            &RpcReplyHeader::Err {
                                req_id,
                                error: WireReplyError::from_message("refused", err),
                            },
                            &[],
                        )
                        .await;
                        return;
                    }
                }
            }
            let _ = send_reply_frame(
                &mq,
                &reply_topic,
                &RpcReplyHeader::StreamEnd { req_id },
                &[],
            )
            .await;
        }
    }
}

#[cfg(test)]
pub(crate) mod test_broker {
    use super::*;
    use crate::identity::channel_pattern_matches;
    use crate::mq::protocol::{CENTRAL_NODE_SEG, decode_guest_liveliness_key};
    use crate::mq::{LivelinessEventData, MqLivelinessToken, MqMessageHandler};
    use futures::stream::BoxStream;

    struct SubEntry {
        id: u64,
        client_id: u64,
        pattern: String,
        handler: MqMessageHandler,
    }

    struct LivelinessSubEntry {
        pattern: String,
        tx: mpsc::UnboundedSender<LivelinessEventData>,
    }

    /// Minimal MQTT-3.1.1-semantics in-memory broker implementing ONLY the 4
    /// `MqTransport` primitives (pub/sub + per-connection retained/LWT presence)
    /// to verify backend-agnostic Central<->Peer operation with zero Zenoh.
    #[derive(Default)]
    struct BrokerState {
        next_id: u64,
        subs: Vec<SubEntry>,
        /// Active liveliness keys per connected client (cleared atomically on
        /// disconnect, matching MQTT's single LWT + retained snapshot model).
        live_by_client: HashMap<u64, HashMap<String, LivelinessEventData>>,
        live_subs: Vec<LivelinessSubEntry>,
    }

    #[derive(Clone, Default)]
    pub(crate) struct InMemoryMqBroker {
        state: Arc<Mutex<BrokerState>>,
    }

    impl InMemoryMqBroker {
        pub(crate) fn connect(&self) -> Arc<InMemoryMqClient> {
            let mut st = self.state.lock().unwrap();
            st.next_id += 1;
            let client_id = st.next_id;
            Arc::new(InMemoryMqClient {
                client_id,
                broker: Arc::clone(&self.state),
                closed: Arc::new(AtomicBool::new(false)),
            })
        }
    }

    pub(crate) struct InMemoryMqClient {
        client_id: u64,
        broker: Arc<Mutex<BrokerState>>,
        closed: Arc<AtomicBool>,
    }

    struct InMemSubGuard {
        id: u64,
        broker: Arc<Mutex<BrokerState>>,
    }

    impl Drop for InMemSubGuard {
        fn drop(&mut self) {
            self.broker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .subs
                .retain(|s| s.id != self.id);
        }
    }

    struct InMemLiveGuard {
        client_id: u64,
        key: String,
        broker: Arc<Mutex<BrokerState>>,
    }

    impl Drop for InMemLiveGuard {
        fn drop(&mut self) {
            let mut st = self.broker.lock().unwrap_or_else(|e| e.into_inner());
            let removed = st
                .live_by_client
                .get_mut(&self.client_id)
                .and_then(|m| m.remove(&self.key));
            if let Some(mut ev) = removed {
                ev.alive = false;
                let key = self.key.clone();
                st.live_subs.retain(|sub| {
                    if channel_pattern_matches(&sub.pattern, &key) {
                        sub.tx.send(ev.clone()).is_ok()
                    } else {
                        true
                    }
                });
            }
        }
    }

    impl MqTransport for InMemoryMqClient {
        fn publish(&self, topic: &str, payload: Vec<u8>) -> BoxFuture<'_, Result<(), String>> {
            let topic = topic.to_string();
            Box::pin(async move {
                if self.closed.load(Ordering::Acquire) {
                    return Err("in-memory MQ client closed".into());
                }
                let handlers: Vec<MqMessageHandler> = {
                    let st = self.broker.lock().unwrap_or_else(|e| e.into_inner());
                    st.subs
                        .iter()
                        .filter(|s| {
                            s.client_id != self.client_id
                                && channel_pattern_matches(&s.pattern, &topic)
                        })
                        .map(|s| Arc::clone(&s.handler))
                        .collect()
                };
                for h in handlers {
                    h(&topic, payload.clone());
                }
                Ok(())
            })
        }

        fn subscribe(
            &self,
            pattern: &str,
            handler: MqMessageHandler,
        ) -> BoxFuture<'_, Result<MqSubscription, String>> {
            let pattern = pattern.to_string();
            Box::pin(async move {
                if self.closed.load(Ordering::Acquire) {
                    return Err("in-memory MQ client closed".into());
                }
                let id = {
                    let mut st = self.broker.lock().unwrap_or_else(|e| e.into_inner());
                    st.next_id += 1;
                    let id = st.next_id;
                    st.subs.push(SubEntry {
                        id,
                        client_id: self.client_id,
                        pattern,
                        handler,
                    });
                    id
                };
                Ok(MqSubscription::new(InMemSubGuard {
                    id,
                    broker: Arc::clone(&self.broker),
                }))
            })
        }

        fn declare_liveliness(
            &self,
            key: &str,
        ) -> BoxFuture<'_, Result<MqLivelinessToken, String>> {
            let key = key.to_string();
            Box::pin(async move {
                if self.closed.load(Ordering::Acquire) {
                    return Err("in-memory MQ client closed".into());
                }
                let (node_id, caller, channel) = decode_guest_liveliness_key(&key)?;
                let ev = LivelinessEventData {
                    channel,
                    caller: ModuleKey::new(caller),
                    peer: (node_id != CENTRAL_NODE_SEG).then_some(node_id),
                    alive: true,
                };
                {
                    let mut st = self.broker.lock().unwrap_or_else(|e| e.into_inner());
                    st.live_by_client
                        .entry(self.client_id)
                        .or_default()
                        .insert(key.clone(), ev.clone());
                    st.live_subs.retain(|sub| {
                        if channel_pattern_matches(&sub.pattern, &key) {
                            sub.tx.send(ev.clone()).is_ok()
                        } else {
                            true
                        }
                    });
                }
                Ok(MqLivelinessToken::new(InMemLiveGuard {
                    client_id: self.client_id,
                    key,
                    broker: Arc::clone(&self.broker),
                }))
            })
        }

        fn subscribe_liveliness(
            &self,
            pattern: &str,
            history: bool,
        ) -> BoxFuture<'_, Result<BoxStream<'static, LivelinessEventData>, String>> {
            let pattern = pattern.to_string();
            Box::pin(async move {
                if self.closed.load(Ordering::Acquire) {
                    return Err("in-memory MQ client closed".into());
                }
                let (tx, rx) = mpsc::unbounded_channel();
                {
                    let mut st = self.broker.lock().unwrap_or_else(|e| e.into_inner());
                    if history {
                        let matching = st
                            .live_by_client
                            .values()
                            .flatten()
                            .filter(|(k, _)| channel_pattern_matches(&pattern, k));
                        for (_, ev) in matching {
                            let _ = tx.send(ev.clone());
                        }
                    }
                    st.live_subs.push(LivelinessSubEntry { pattern, tx });
                }
                let stream = futures::stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|ev| (ev, rx))
                })
                .boxed();
                Ok(stream)
            })
        }

        fn is_closed(&self) -> bool {
            self.closed.load(Ordering::Acquire)
        }

        fn close(&self) -> BoxFuture<'_, ()> {
            Box::pin(async move {
                if self.closed.swap(true, Ordering::AcqRel) {
                    return;
                }
                // Simulate MQTT LWT: atomically clear all subscriptions and
                // liveliness tokens owned by this disconnected client.
                let mut st = self.broker.lock().unwrap_or_else(|e| e.into_inner());
                st.subs.retain(|s| s.client_id != self.client_id);
                if let Some(tokens) = st.live_by_client.remove(&self.client_id) {
                    for (key, mut ev) in tokens {
                        ev.alive = false;
                        st.live_subs.retain(|sub| {
                            if channel_pattern_matches(&sub.pattern, &key) {
                                sub.tx.send(ev.clone()).is_ok()
                            } else {
                                true
                            }
                        });
                    }
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use futures::StreamExt;
    use futures::future::BoxFuture;

    use super::test_broker::InMemoryMqBroker;
    use super::*;
    use crate::mq::protocol::{CENTRAL_NODE_SEG, peer_node_seg};
    use crate::mq::{MqLink, MqTransport};
    use crate::wasm::{
        Bus, BusModule, Delivery, GatherOptions, GatherScope, ModuleKey, ModuleManifest, NodeRole,
        Orchestrator, PublishOptions, PublishTarget, RequestNode, RequestOptions,
    };

    struct StaticLink {
        central: bool,
        uid: Option<String>,
        linked_tx: tokio::sync::watch::Sender<bool>,
    }

    impl StaticLink {
        fn central() -> Arc<dyn MqLink> {
            Arc::new(Self {
                central: true,
                uid: None,
                linked_tx: tokio::sync::watch::channel(true).0,
            })
        }

        fn peer(uid: &str) -> Arc<dyn MqLink> {
            Arc::new(Self {
                central: false,
                uid: Some(uid.into()),
                linked_tx: tokio::sync::watch::channel(true).0,
            })
        }
    }

    impl MqLink for StaticLink {
        fn is_central(&self) -> bool {
            self.central
        }
        fn peer_uid(&self) -> Option<&str> {
            self.uid.as_deref()
        }
        fn is_linked(&self) -> bool {
            *self.linked_tx.borrow()
        }
        fn linked_watch(&self) -> Option<tokio::sync::watch::Receiver<bool>> {
            (!self.central).then(|| self.linked_tx.subscribe())
        }
        fn wait_linked(&self, _timeout: Duration) -> BoxFuture<'_, Result<(), KernelError>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct InMemTestModule {
        id: &'static str,
        subs: Vec<&'static str>,
        seen: Arc<Mutex<Vec<String>>>,
        stream_canceled: Arc<AtomicBool>,
    }

    impl BusModule for InMemTestModule {
        fn manifest(&self) -> ModuleManifest {
            let spec: crate::wasm::AsyncApiSpec = serde_json::from_value(serde_json::json!({
                "asyncapi": "3.0.0",
                "info": { "title": self.id, "version": "0.1.0" },
                "channels": {
                    "echo": { "address": "mem/api/echo", "x-default-permissions": "allow" },
                    "stream": { "address": "mem/api/stream", "x-default-permissions": "allow" },
                    "gather": { "address": "mem/ext/gather", "x-default-permissions": "allow" },
                    "events": { "address": "mem/events/*", "x-default-permissions": "allow" },
                    "live": { "address": "mem/live/*", "x-default-permissions": "allow" }
                },
                "operations": {
                    "sendEcho": { "action": "send", "channel": { "$ref": "#/channels/echo" }, "x-mode": "request" },
                    "recvEcho": { "action": "receive", "channel": { "$ref": "#/channels/echo" }, "x-mode": "request" },
                    "sendStream": { "action": "send", "channel": { "$ref": "#/channels/stream" }, "x-mode": "request_stream" },
                    "recvStream": { "action": "receive", "channel": { "$ref": "#/channels/stream" }, "x-mode": "request_stream" },
                    "sendGather": { "action": "send", "channel": { "$ref": "#/channels/gather" }, "x-mode": "gather" },
                    "recvGather": { "action": "receive", "channel": { "$ref": "#/channels/gather" }, "x-mode": "gather" },
                    "sendEvents": { "action": "send", "channel": { "$ref": "#/channels/events" }, "x-mode": "publish" },
                    "recvEvents": { "action": "receive", "channel": { "$ref": "#/channels/events" }, "x-mode": "publish" },
                    "liveSend": { "action": "send", "channel": { "$ref": "#/channels/live" }, "x-mode": "liveliness" }
                }
            }))
            .expect("valid in-memory test asyncapi");
            ModuleManifest::new(self.id)
                .with_asyncapi(spec)
                .expect("compiled in-memory test manifest")
        }

        fn subscriptions(&self) -> Vec<String> {
            self.subs.iter().copied().map(String::from).collect()
        }

        fn deliver(
            &self,
            _bus: &Bus,
            delivery: Delivery,
        ) -> BoxFuture<'_, Result<Vec<u8>, String>> {
            let body = String::from_utf8_lossy(&delivery.payload);
            let record = format!("{}={body}", delivery.meta.channel);
            self.seen.lock().expect("seen lock").push(record);
            let reply = format!("{}:{body}", self.id).into_bytes();
            Box::pin(async move { Ok(reply) })
        }

        fn deliver_stream(
            &self,
            _bus: &Bus,
            _delivery: Delivery,
        ) -> BoxFuture<'_, Result<DeliveryStream, String>> {
            let canceled = Arc::clone(&self.stream_canceled);
            Box::pin(async move {
                struct DropFlag(Arc<AtomicBool>);
                impl Drop for DropFlag {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::Release);
                    }
                }
                let flag = DropFlag(canceled);
                let s = futures::stream::unfold((0u32, flag), |(n, flag)| async move {
                    if n > 0 {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Some((Ok(format!("chunk-{n}").into_bytes()), (n + 1, flag)))
                })
                .boxed();
                Ok(s)
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_node_bus_runs_all_patterns_on_four_primitive_in_memory_mq() {
        let broker = InMemoryMqBroker::default();
        let central_mq: Arc<dyn MqTransport> = broker.connect();
        let peer_a_mq: Arc<dyn MqTransport> = broker.connect();
        let peer_b_mq: Arc<dyn MqTransport> = broker.connect();

        let central_link = StaticLink::central();
        let peer_a_link = StaticLink::peer("peer-a@1111");
        let peer_b_link = StaticLink::peer("peer-b@2222");

        let central_orch = Orchestrator::with_mq(
            NodeRole::Central,
            Arc::clone(&central_mq),
            CENTRAL_NODE_SEG.into(),
            "c0".into(),
        )
        .await
        .unwrap();
        central_orch.attach_link(Arc::downgrade(&central_link));

        let peer_a_orch = Orchestrator::with_mq(
            NodeRole::Peer,
            Arc::clone(&peer_a_mq),
            peer_node_seg("peer-a@1111"),
            "1111".into(),
        )
        .await
        .unwrap();
        peer_a_orch.attach_link(Arc::downgrade(&peer_a_link));

        let peer_b_orch = Orchestrator::with_mq(
            NodeRole::Peer,
            Arc::clone(&peer_b_mq),
            peer_node_seg("peer-b@2222"),
            "2222".into(),
        )
        .await
        .unwrap();
        peer_b_orch.attach_link(Arc::downgrade(&peer_b_link));

        let central_seen = Arc::new(Mutex::new(Vec::new()));
        let central_canceled = Arc::new(AtomicBool::new(false));
        central_orch
            .bus()
            .mount_local(Arc::new(InMemTestModule {
                id: "local/central",
                subs: vec![
                    "mem/api/echo",
                    "mem/api/stream",
                    "mem/ext/gather",
                    "mem/events/*",
                ],
                seen: Arc::clone(&central_seen),
                stream_canceled: Arc::clone(&central_canceled),
            }))
            .unwrap();

        let peer_a_seen = Arc::new(Mutex::new(Vec::new()));
        peer_a_orch
            .bus()
            .mount_local(Arc::new(InMemTestModule {
                id: "local/peer-a",
                subs: vec!["mem/api/echo", "mem/ext/gather", "mem/events/*"],
                seen: Arc::clone(&peer_a_seen),
                stream_canceled: Arc::new(AtomicBool::new(false)),
            }))
            .unwrap();

        let peer_b_seen = Arc::new(Mutex::new(Vec::new()));
        peer_b_orch
            .bus()
            .mount_local(Arc::new(InMemTestModule {
                id: "local/peer-b",
                subs: vec!["mem/events/*"],
                seen: Arc::clone(&peer_b_seen),
                stream_canceled: Arc::new(AtomicBool::new(false)),
            }))
            .unwrap();

        // 1. Unary RPC Peer A -> Central and Central -> Peer A
        let r1 = peer_a_orch
            .bus()
            .request_typed(
                ModuleKey::new("local/peer-a"),
                None,
                "mem/api/echo",
                b"hello".to_vec(),
                RequestOptions {
                    node: RequestNode::Central,
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(r1, b"local/central:hello");

        let r2 = central_orch
            .bus()
            .request_typed(
                ModuleKey::host("host"),
                None,
                "mem/api/echo",
                b"down".to_vec(),
                RequestOptions {
                    node: RequestNode::Peer("peer-a@1111".into()),
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(r2, b"local/peer-a:down");

        // 2. Streaming RPC + explicit client drop cancellation
        let (responder, mut stream) = peer_a_orch
            .bus()
            .request_stream_typed(
                ModuleKey::new("local/peer-a"),
                None,
                "mem/api/stream",
                Vec::new(),
                RequestOptions {
                    node: RequestNode::Central,
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(responder.as_str(), "local/central");
        let first = stream.next().await.unwrap().unwrap();
        assert_eq!(first, b"chunk-0");
        drop(stream);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !central_canceled.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("server-side stream aborted promptly via RpcCancelFrame");

        // 3. Gather (All = Central + Peer A) from authorized caller + unauthorized rejection
        let gathered = peer_a_orch
            .bus()
            .gather_from(
                ModuleKey::host("host"),
                None,
                "mem/ext/gather",
                b"g".to_vec(),
                GatherOptions {
                    scope: GatherScope::All,
                    timeout_ms: Some(2_000),
                    trace_id: None,
                },
            )
            .await
            .unwrap();
        let sources: Vec<&str> = gathered.iter().map(|c| c.source.as_str()).collect();
        assert_eq!(sources, vec!["local/central", "local/peer-a"]);
        assert_eq!(gathered[0].outcome.as_deref(), Ok(&b"local/central:g"[..]));
        assert_eq!(gathered[1].outcome.as_deref(), Ok(&b"local/peer-a:g"[..]));

        let denied = peer_a_orch
            .bus()
            .gather_from(
                ModuleKey::new("local/peer-a"),
                None,
                "mem/ext/gather",
                b"g".to_vec(),
                GatherOptions {
                    scope: GatherScope::Central,
                    timeout_ms: Some(2_000),
                    trace_id: None,
                },
            )
            .await
            .expect_err("non-authority remote gather caller must be rejected by central");
        assert!(denied.contains("forbidden"), "got: {denied}");

        // 4. Wildcard Broadcast reaches Central + Peer B; Central target reaches Central only
        peer_a_orch
            .bus()
            .publish_from(
                ModuleKey::new("local/peer-a"),
                Some("peer-a@1111".into()),
                "mem/events/news",
                b"bcast".to_vec(),
                PublishOptions {
                    target: PublishTarget::Broadcast,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let c_ok = central_seen
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|s| s == "mem/events/news=bcast");
                let b_ok = peer_b_seen
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|s| s == "mem/events/news=bcast");
                if c_ok && b_ok {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        peer_a_orch
            .bus()
            .publish_from(
                ModuleKey::new("local/peer-a"),
                Some("peer-a@1111".into()),
                "mem/events/news",
                b"central-only".to_vec(),
                PublishOptions {
                    target: PublishTarget::Central,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if central_seen
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|s| s == "mem/events/news=central-only")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !peer_b_seen
                .lock()
                .unwrap()
                .iter()
                .any(|s| s == "mem/events/news=central-only")
        );

        // 5. Liveliness + simulated LWT retract on client transport close
        let mut live = central_orch
            .bus()
            .subscribe_liveliness("mem/live/*", true)
            .await
            .unwrap();
        let _tok = peer_a_orch
            .bus()
            .declare_liveliness(&ModuleKey::new("local/peer-a"), "mem/live/worker")
            .await
            .unwrap();
        let born = tokio::time::timeout(Duration::from_secs(2), live.next())
            .await
            .unwrap()
            .unwrap();
        assert!(born.alive);
        assert_eq!(born.peer.as_deref(), Some("peer-a@1111"));

        peer_a_mq.close().await;
        let gone = tokio::time::timeout(Duration::from_secs(2), live.next())
            .await
            .unwrap()
            .unwrap();
        assert!(!gone.alive);
        assert_eq!(gone.peer.as_deref(), Some("peer-a@1111"));
    }

    struct FlagOnDrop(Arc<AtomicBool>);

    impl Drop for FlagOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    async fn wait_until(cond: impl Fn() -> bool, msg: &str) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !cond() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect(msg);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_is_scoped_by_reply_to_when_distinct_peers_share_req_id() {
        let broker = InMemoryMqBroker::default();
        let server_mq: Arc<dyn MqTransport> = broker.connect();
        let peer_a_mq: Arc<dyn MqTransport> = broker.connect();
        let peer_b_mq: Arc<dyn MqTransport> = broker.connect();

        let dropped_a = Arc::new(AtomicBool::new(false));
        let dropped_b = Arc::new(AtomicBool::new(false));
        let da = Arc::clone(&dropped_a);
        let db = Arc::clone(&dropped_b);

        let handler: RpcInboundHandler = Arc::new(move |req| {
            let da = Arc::clone(&da);
            let db = Arc::clone(&db);
            Box::pin(async move {
                let tag = String::from_utf8_lossy(&req.payload).into_owned();
                let flag = if tag == "a" {
                    FlagOnDrop(da)
                } else {
                    FlagOnDrop(db)
                };
                let stream =
                    futures::stream::unfold((0u32, tag, flag), |(n, tag, flag)| async move {
                        if n > 0 {
                            tokio::time::sleep(Duration::from_millis(15)).await;
                        }
                        let chunk = format!("{tag}-{n}").into_bytes();
                        Some((Ok(chunk), (n + 1, tag, flag)))
                    })
                    .boxed();
                RpcInboundReply::Stream(Ok((ModuleKey::new("local/server"), stream)))
            })
        });

        let server = MqRpcEndpoint::new_node(server_mq, CENTRAL_NODE_SEG.into(), handler)
            .await
            .unwrap();
        let peer_a = MqRpcEndpoint::new_client(peer_a_mq, peer_node_seg("peer-a@1111"))
            .await
            .unwrap();
        let peer_b = MqRpcEndpoint::new_client(peer_b_mq, peer_node_seg("peer-b@2222"))
            .await
            .unwrap();

        // Both independent peer endpoints reuse the exact same process-local req_id = 42.
        let (_, mut stream_a) = peer_a
            .request_stream_with_id(
                42,
                CENTRAL_NODE_SEG,
                "demo/stream",
                b"a".to_vec(),
                WireQueryMeta::default(),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        let (_, mut stream_b) = peer_b
            .request_stream_with_id(
                42,
                CENTRAL_NODE_SEG,
                "demo/stream",
                b"b".to_vec(),
                WireQueryMeta::default(),
                Duration::from_secs(5),
            )
            .await
            .unwrap();

        assert_eq!(stream_a.next().await.unwrap().unwrap(), b"a-0");
        assert_eq!(stream_b.next().await.unwrap().unwrap(), b"b-0");

        // Cancelling peer A must only cancel peer A's stream, leaving peer B intact.
        drop(stream_a);
        wait_until(
            || dropped_a.load(Ordering::Acquire),
            "peer A stream canceled promptly",
        )
        .await;
        assert!(!dropped_b.load(Ordering::Acquire));
        assert_eq!(stream_b.next().await.unwrap().unwrap(), b"b-1");
        assert_eq!(stream_b.next().await.unwrap().unwrap(), b"b-2");

        drop(stream_b);
        wait_until(
            || {
                dropped_b.load(Ordering::Acquire)
                    && server.active_inbound_streams.lock().unwrap().is_empty()
            },
            "peer B stream canceled and active_inbound_streams emptied",
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fast_zero_chunk_stream_leaves_no_active_inbound_entry() {
        let broker = InMemoryMqBroker::default();
        let server_mq: Arc<dyn MqTransport> = broker.connect();
        let client_mq: Arc<dyn MqTransport> = broker.connect();

        let handler: RpcInboundHandler = Arc::new(|req| {
            Box::pin(async move {
                if req.channel == "demo/err" {
                    return RpcInboundReply::Stream(Err(KernelError::Refused("nope".into())));
                }
                RpcInboundReply::Stream(Ok((
                    ModuleKey::new("local/server"),
                    futures::stream::empty().boxed(),
                )))
            })
        });
        let server = MqRpcEndpoint::new_node(server_mq, CENTRAL_NODE_SEG.into(), handler)
            .await
            .unwrap();
        let client = MqRpcEndpoint::new_client(client_mq, peer_node_seg("peer-fast@3333"))
            .await
            .unwrap();

        for _ in 0..32 {
            let (_, mut s) = client
                .request_stream(
                    CENTRAL_NODE_SEG,
                    "demo/empty",
                    Vec::new(),
                    WireQueryMeta::default(),
                    Duration::from_secs(2),
                )
                .await
                .unwrap();
            assert!(s.next().await.is_none());
        }
        let err = client
            .request_stream(
                CENTRAL_NODE_SEG,
                "demo/err",
                Vec::new(),
                WireQueryMeta::default(),
                Duration::from_secs(2),
            )
            .await
            .err()
            .expect("error stream rejected");
        assert!(matches!(err, KernelError::Refused(_)));

        wait_until(
            || {
                server.active_inbound_streams.lock().unwrap().is_empty()
                    && client.pending.lock().unwrap().streams.is_empty()
            },
            "no active_inbound_streams or pending stream leaks after rapid zero-chunk streams",
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stalled_stream_times_out_cleans_pending_and_cancels_server() {
        let broker = InMemoryMqBroker::default();
        let server_mq: Arc<dyn MqTransport> = broker.connect();
        let client_mq: Arc<dyn MqTransport> = broker.connect();

        let mid_canceled = Arc::new(AtomicBool::new(false));
        let open_canceled = Arc::new(AtomicBool::new(false));
        let mc = Arc::clone(&mid_canceled);
        let oc = Arc::clone(&open_canceled);

        let handler: RpcInboundHandler = Arc::new(move |req| {
            let mc = Arc::clone(&mc);
            let oc = Arc::clone(&oc);
            Box::pin(async move {
                match req.channel.as_str() {
                    "demo/stall-mid" => {
                        let flag = FlagOnDrop(mc);
                        let stream =
                            futures::stream::unfold((false, flag), |(sent, flag)| async move {
                                if !sent {
                                    Some((Ok(b"first".to_vec()), (true, flag)))
                                } else {
                                    std::future::pending::<()>().await;
                                    unreachable!()
                                }
                            })
                            .boxed();
                        RpcInboundReply::Stream(Ok((ModuleKey::new("local/server"), stream)))
                    }
                    "demo/stall-open" => {
                        let _flag = FlagOnDrop(oc);
                        std::future::pending::<()>().await;
                        unreachable!()
                    }
                    _ => {
                        let stream =
                            futures::stream::once(async { Err("mid-stream boom".to_string()) })
                                .boxed();
                        RpcInboundReply::Stream(Ok((ModuleKey::new("local/server"), stream)))
                    }
                }
            })
        });
        let server = MqRpcEndpoint::new_node(server_mq, CENTRAL_NODE_SEG.into(), handler)
            .await
            .unwrap();
        let client = MqRpcEndpoint::new_client(client_mq, peer_node_seg("peer-stall@4444"))
            .await
            .unwrap();

        // 1. Mid-stream stall after StreamStart + 1 chunk must time out, clean pending, and cancel server.
        let (_, mut mid) = client
            .request_stream(
                CENTRAL_NODE_SEG,
                "demo/stall-mid",
                Vec::new(),
                WireQueryMeta::default(),
                Duration::from_millis(120),
            )
            .await
            .unwrap();
        assert_eq!(mid.next().await.unwrap().unwrap(), b"first");
        let err = mid
            .next()
            .await
            .expect("yields timeout error")
            .expect_err("stalled stream must error");
        assert!(err.contains("timed out"), "unexpected error: {err}");
        assert!(client.pending.lock().unwrap().streams.is_empty());
        wait_until(
            || {
                mid_canceled.load(Ordering::Acquire)
                    && server.active_inbound_streams.lock().unwrap().is_empty()
            },
            "stalled server stream aborted promptly via RpcCancelFrame",
        )
        .await;
        drop(mid);

        // 2. Timeout before StreamStart must also cancel the pending server handler.
        let open_err = client
            .request_stream(
                CENTRAL_NODE_SEG,
                "demo/stall-open",
                Vec::new(),
                WireQueryMeta::default(),
                Duration::from_millis(100),
            )
            .await
            .err()
            .expect("open timeout error");
        assert!(matches!(open_err, KernelError::Timeout(_)));
        assert!(client.pending.lock().unwrap().streams.is_empty());
        wait_until(
            || {
                open_canceled.load(Ordering::Acquire)
                    && server.active_inbound_streams.lock().unwrap().is_empty()
            },
            "pre-open stalled handler canceled promptly via RpcCancelFrame",
        )
        .await;

        // 3. Server-sent mid-stream error terminates cleanly with no leaked state.
        let (_, mut err_stream) = client
            .request_stream(
                CENTRAL_NODE_SEG,
                "demo/mid-err",
                Vec::new(),
                WireQueryMeta::default(),
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        let boom = err_stream.next().await.unwrap().unwrap_err();
        assert!(boom.contains("mid-stream boom"), "got: {boom}");
        drop(err_stream);
        wait_until(
            || {
                client.pending.lock().unwrap().streams.is_empty()
                    && server.active_inbound_streams.lock().unwrap().is_empty()
            },
            "mid-stream server error cleaned up",
        )
        .await;
    }
}
