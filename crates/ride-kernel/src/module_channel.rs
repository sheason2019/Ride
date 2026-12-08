//! Generic scoped module dispatch & stream protocol over the kernel bus and
//! `ConnectionHub` WebSocket.
//!
//! Any bundle module (daemon `Kernel` or client `Client`) can answer scoped HTTP
//! requests (`kernel::ext_http`), scoped RPC calls, and scoped stream events
//! (`kernel::module_stream`) addressed by `(bundle, module)` without depending on
//! any specific bundle's WIT contract.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use crate::wasm::{
    Bus, BusModule, CHAIN_BYTES, CHAIN_CALLER_BUNDLE, CHAIN_CALLER_MODULE, CHAIN_PEER,
    CHAIN_REQUEST, KernelError, LINK_GONE_CHANNEL, LINK_UP_CHANNEL, ListenerInvocation,
    ModuleManifest, ModulePhase, ModuleTarget, wasm_executor,
};

pub const MODULE_DISPATCH_CHANNEL: &str = "kernel::modules";
pub const MODULE_HTTP_CHANNEL: &str = "kernel::ext_http";
pub const MODULE_RPC_CHANNEL: &str = "kernel::module_rpc";
pub const MODULE_STREAM_CHANNEL: &str = "kernel::module_stream";

const RPC_TIMEOUT: Duration = Duration::from_secs(60);
const LINK_WAIT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModuleAddress {
    pub bundle: String,
    pub module: String,
}

impl ModuleAddress {
    pub fn new(bundle: impl Into<String>, module: impl Into<String>) -> Self {
        Self {
            bundle: bundle.into(),
            module: module.into(),
        }
    }

    pub fn host() -> Self {
        Self::new("host", "host")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedHttpRequest {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub query: Vec<(String, String)>,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedHttpReply {
    pub status: u16,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScopedStreamEvent {
    pub subscription_id: String,
    pub bundle: String,
    pub module: String,
    pub channel: String,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleDispatchRequest {
    pub id: String,
    pub caller: ModuleAddress,
    pub target: ModuleAddress,
    #[serde(flatten)]
    pub op: ModuleDispatchOp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ModuleDispatchOp {
    ExtHttp {
        request: ScopedHttpRequest,
    },
    Rpc {
        channel: String,
        request: Value,
    },
    Subscribe {
        subscription_id: String,
        channel: String,
        #[serde(default)]
        filter: Option<Value>,
    },
    Unsubscribe {
        subscription_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModuleDispatchMessage {
    Reply {
        id: String,
        ok: bool,
        #[serde(default)]
        status: Option<u16>,
        #[serde(default)]
        data: Option<Value>,
        #[serde(default)]
        error: Option<String>,
    },
    StreamEvent {
        subscription_id: String,
        bundle: String,
        module: String,
        channel: String,
        payload: Value,
    },
    StreamClosed {
        subscription_id: String,
        #[serde(default)]
        reason: Option<String>,
    },
}

fn ensure_listener(bus: &Bus, target: &ModuleAddress, channel: &str) -> Result<(), KernelError> {
    if !bus.has_module(&target.bundle, &target.module) {
        return Err(KernelError::not_found(format!(
            "{}::{}",
            target.bundle, target.module
        )));
    }
    if !bus.has_module_listener(&target.bundle, &target.module, channel) {
        return Err(KernelError::not_found(format!(
            "{}::{} ({channel})",
            target.bundle, target.module
        )));
    }
    Ok(())
}

async fn execute_scoped_http(
    bus: &Bus,
    caller: &ModuleAddress,
    target: &ModuleAddress,
    peer: &str,
    request: ScopedHttpRequest,
) -> Result<ScopedHttpReply, KernelError> {
    ensure_listener(bus, target, MODULE_HTTP_CHANNEL)?;
    let encoded = serde_json::to_string(&json!({
        "module": target.module,
        "method": request.method,
        "path": request.path,
        "query": request.query,
        "headers": request.headers,
        "body": request.body,
    }))
    .map_err(|err| KernelError::internal(err.to_string()))?;
    let mut kv = bus
        .deliver_scoped(
            &caller.bundle,
            &caller.module,
            &target.bundle,
            &target.module,
            MODULE_HTTP_CHANNEL,
            peer,
            encoded,
            Some(request.body),
        )
        .await
        .map_err(KernelError::Refused)?;
    let raw = kv
        .remove("response")
        .ok_or_else(|| KernelError::internal("target module wrote no HTTP response"))?;
    let mut reply: ScopedHttpReply =
        serde_json::from_slice(&raw).map_err(|err| KernelError::internal(err.to_string()))?;
    if reply.body.is_empty()
        && let Some(bytes) = kv.remove(CHAIN_BYTES)
    {
        reply.body = bytes;
    }
    Ok(reply)
}

async fn execute_scoped_rpc(
    bus: &Bus,
    caller: &ModuleAddress,
    target: &ModuleAddress,
    channel: &str,
    peer: &str,
    request: Value,
) -> Result<Value, KernelError> {
    ensure_listener(bus, target, channel)?;
    let encoded =
        serde_json::to_string(&request).map_err(|err| KernelError::internal(err.to_string()))?;
    let mut kv = bus
        .deliver_scoped(
            &caller.bundle,
            &caller.module,
            &target.bundle,
            &target.module,
            channel,
            peer,
            encoded,
            None,
        )
        .await
        .map_err(KernelError::Refused)?;
    let Some(raw) = kv.remove("response") else {
        return Ok(Value::Null);
    };
    Ok(serde_json::from_slice(&raw)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&raw).into_owned())))
}

#[derive(Clone)]
struct DaemonStreamSubscription {
    peer: String,
    subscription_id: String,
    target: ModuleAddress,
    channel: String,
}

#[derive(Default)]
pub struct KernelModuleDispatch {
    subscriptions: Arc<Mutex<Vec<DaemonStreamSubscription>>>,
}

impl KernelModuleDispatch {
    pub fn new() -> Self {
        Self::default()
    }

    fn send_to_peer(bus: &Bus, peer: &str, message: &ModuleDispatchMessage) {
        let Some(hub) = bus.connections() else {
            return;
        };
        let Ok(value) = serde_json::to_string(message) else {
            return;
        };
        let _ = hub.deliver(Some(peer), MODULE_DISPATCH_CHANNEL, value);
    }

    async fn handle_request(
        bus: Bus,
        subscriptions: Arc<Mutex<Vec<DaemonStreamSubscription>>>,
        peer: String,
        req: ModuleDispatchRequest,
    ) {
        let reply = match req.op {
            ModuleDispatchOp::ExtHttp { request } => {
                match execute_scoped_http(&bus, &req.caller, &req.target, &peer, request).await {
                    Ok(reply) => ModuleDispatchMessage::Reply {
                        id: req.id,
                        ok: true,
                        status: Some(reply.status),
                        data: serde_json::to_value(reply).ok(),
                        error: None,
                    },
                    Err(err) => error_reply(req.id, err),
                }
            }
            ModuleDispatchOp::Rpc { channel, request } => {
                match execute_scoped_rpc(&bus, &req.caller, &req.target, &channel, &peer, request)
                    .await
                {
                    Ok(data) => ModuleDispatchMessage::Reply {
                        id: req.id,
                        ok: true,
                        status: None,
                        data: Some(data),
                        error: None,
                    },
                    Err(err) => error_reply(req.id, err),
                }
            }
            ModuleDispatchOp::Subscribe {
                subscription_id,
                channel,
                filter,
            } => {
                if !bus.has_module(&req.target.bundle, &req.target.module) {
                    error_reply(
                        req.id,
                        KernelError::not_found(format!(
                            "{}::{}",
                            req.target.bundle, req.target.module
                        )),
                    )
                } else {
                    subscriptions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(DaemonStreamSubscription {
                            peer: peer.clone(),
                            subscription_id: subscription_id.clone(),
                            target: req.target.clone(),
                            channel: channel.clone(),
                        });
                    let init_res = if bus.has_module_listener(
                        &req.target.bundle,
                        &req.target.module,
                        &channel,
                    ) {
                        execute_scoped_rpc(
                            &bus,
                            &req.caller,
                            &req.target,
                            &channel,
                            &peer,
                            json!({
                                "op": "subscribe",
                                "subscription_id": subscription_id,
                                "filter": filter,
                            }),
                        )
                        .await
                    } else {
                        Ok(json!({ "subscribed": true }))
                    };
                    match init_res {
                        Ok(data) => ModuleDispatchMessage::Reply {
                            id: req.id,
                            ok: true,
                            status: None,
                            data: Some(data),
                            error: None,
                        },
                        Err(err) => {
                            subscriptions
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .retain(|sub| {
                                    !(sub.peer == peer && sub.subscription_id == subscription_id)
                                });
                            error_reply(req.id, err)
                        }
                    }
                }
            }
            ModuleDispatchOp::Unsubscribe { subscription_id } => {
                let removed = {
                    let mut guard = subscriptions.lock().unwrap_or_else(|e| e.into_inner());
                    let pos = guard
                        .iter()
                        .position(|s| s.peer == peer && s.subscription_id == subscription_id);
                    pos.map(|idx| guard.remove(idx))
                };
                if let Some(sub) = removed
                    && bus.has_module_listener(&sub.target.bundle, &sub.target.module, &sub.channel)
                {
                    let _ = execute_scoped_rpc(
                        &bus,
                        &req.caller,
                        &sub.target,
                        &sub.channel,
                        &peer,
                        json!({
                            "op": "unsubscribe",
                            "subscription_id": sub.subscription_id,
                        }),
                    )
                    .await;
                }
                ModuleDispatchMessage::Reply {
                    id: req.id,
                    ok: true,
                    status: None,
                    data: Some(json!({ "unsubscribed": true })),
                    error: None,
                }
            }
        };
        Self::send_to_peer(&bus, &peer, &reply);
    }

    fn handle_stream_emit(&self, bus: &Bus, chain_id: u64) {
        let Some((bundle, module, channel, sub_id, payload)) = parse_stream_emit(bus, chain_id)
        else {
            return;
        };
        let matching: Vec<DaemonStreamSubscription> = self
            .subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|sub| {
                sub.target.bundle == bundle
                    && sub.target.module == module
                    && sub.channel == channel
                    && sub_id
                        .as_deref()
                        .is_none_or(|id| id == sub.subscription_id.as_str())
            })
            .cloned()
            .collect();
        if matching.is_empty() {
            return;
        }
        for sub in matching {
            let msg = ModuleDispatchMessage::StreamEvent {
                subscription_id: sub.subscription_id,
                bundle: bundle.clone(),
                module: module.clone(),
                channel: channel.clone(),
                payload: payload.clone(),
            };
            Self::send_to_peer(bus, &sub.peer, &msg);
        }
    }
}

impl BusModule for KernelModuleDispatch {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("kernel-modules")
            .with_target(ModuleTarget::Kernel)
            .with_phase(ModulePhase::Core)
            .with_listen(MODULE_DISPATCH_CHANNEL)
            .with_listen(MODULE_STREAM_CHANNEL)
            .with_listen(LINK_GONE_CHANNEL)
    }

    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        let subscriptions = Arc::clone(&self.subscriptions);
        Box::pin(async move {
            match invocation.channel.as_str() {
                LINK_GONE_CHANNEL => {
                    let Some(peer) = bus
                        .chain_value(invocation.chain_id, CHAIN_PEER)
                        .and_then(|b| String::from_utf8(b).ok())
                    else {
                        return Ok(());
                    };
                    subscriptions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .retain(|sub| sub.peer != peer);
                }
                MODULE_STREAM_CHANNEL => {
                    self.handle_stream_emit(&bus, invocation.chain_id);
                }
                _ => {
                    let Some(peer) = bus
                        .chain_value(invocation.chain_id, CHAIN_PEER)
                        .and_then(|b| String::from_utf8(b).ok())
                    else {
                        return Ok(());
                    };
                    let Some(raw) = bus.chain_value(invocation.chain_id, CHAIN_REQUEST) else {
                        return Ok(());
                    };
                    let Ok(req) = serde_json::from_slice::<ModuleDispatchRequest>(&raw) else {
                        return Ok(());
                    };
                    wasm_executor().spawn(Self::handle_request(bus, subscriptions, peer, req));
                }
            }
            Ok(())
        })
    }
}

fn error_reply(id: String, err: KernelError) -> ModuleDispatchMessage {
    ModuleDispatchMessage::Reply {
        id,
        ok: false,
        status: err.status(),
        data: None,
        error: Some(err.reason()),
    }
}

fn error_from_reply(status: Option<u16>, error: Option<String>) -> KernelError {
    let msg = error.unwrap_or_else(|| "module request refused".to_string());
    match status {
        Some(401) => KernelError::Unauthorized(msg),
        Some(404) => KernelError::NotFound(msg),
        Some(400) => KernelError::Invalid(msg),
        Some(code) => KernelError::Http {
            status: code,
            message: msg,
        },
        None => KernelError::Refused(msg),
    }
}

fn parse_stream_emit(
    bus: &Bus,
    chain_id: u64,
) -> Option<(String, String, String, Option<String>, Value)> {
    let bundle = bus
        .chain_value(chain_id, CHAIN_CALLER_BUNDLE)
        .and_then(|b| String::from_utf8(b).ok())?;
    let module = bus
        .chain_value(chain_id, CHAIN_CALLER_MODULE)
        .and_then(|b| String::from_utf8(b).ok())?;
    let raw = bus.chain_value(chain_id, CHAIN_REQUEST)?;
    let val: Value = serde_json::from_slice(&raw).ok()?;
    let channel = val
        .get("channel")
        .and_then(Value::as_str)
        .unwrap_or("default")
        .to_string();
    let sub_id = val
        .get("subscription_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let payload = val.get("payload").cloned().unwrap_or(val);
    Some((bundle, module, channel, sub_id, payload))
}

struct ClientStreamEntry {
    target: ModuleAddress,
    channel: String,
    local: bool,
    tx: mpsc::UnboundedSender<ScopedStreamEvent>,
}

pub(crate) struct ModuleDispatchState {
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, KernelError>>>>,
    streams: Mutex<HashMap<String, ClientStreamEntry>>,
    linked: watch::Sender<bool>,
}

impl ModuleDispatchState {
    pub(crate) fn new() -> Self {
        let (linked, _) = watch::channel(false);
        Self {
            pending: Mutex::default(),
            streams: Mutex::default(),
            linked,
        }
    }
}

pub(crate) struct ClientModuleDispatch {
    state: Arc<ModuleDispatchState>,
}

impl ClientModuleDispatch {
    pub(crate) fn new(state: Arc<ModuleDispatchState>) -> Self {
        Self { state }
    }

    fn handle_local_stream(&self, bus: &Bus, chain_id: u64) {
        let Some((bundle, module, channel, sub_id, payload)) = parse_stream_emit(bus, chain_id)
        else {
            return;
        };
        let mut guard = self.state.streams.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|id, entry| {
            if !entry.local
                || entry.target.bundle != bundle
                || entry.target.module != module
                || entry.channel != channel
            {
                return true;
            }
            if sub_id.as_deref().is_some_and(|want| want != id.as_str()) {
                return true;
            }
            entry
                .tx
                .send(ScopedStreamEvent {
                    subscription_id: id.clone(),
                    bundle: bundle.clone(),
                    module: module.clone(),
                    channel: channel.clone(),
                    payload: payload.clone(),
                })
                .is_ok()
        });
    }
}

impl BusModule for ClientModuleDispatch {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("client-modules")
            .with_target(ModuleTarget::Client)
            .with_phase(ModulePhase::Core)
            .with_listen(MODULE_DISPATCH_CHANNEL)
            .with_listen(MODULE_STREAM_CHANNEL)
            .with_listen(LINK_UP_CHANNEL)
            .with_listen(LINK_GONE_CHANNEL)
    }

    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            match invocation.channel.as_str() {
                LINK_UP_CHANNEL => {
                    state.linked.send_replace(true);
                }
                LINK_GONE_CHANNEL => {
                    state.linked.send_replace(false);
                    state
                        .pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clear();
                    state
                        .streams
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .retain(|_, entry| entry.local);
                }
                MODULE_STREAM_CHANNEL => {
                    self.handle_local_stream(&bus, invocation.chain_id);
                }
                _ => {
                    let Some(raw) = bus.chain_value(invocation.chain_id, CHAIN_REQUEST) else {
                        return Ok(());
                    };
                    let Ok(msg) = serde_json::from_slice::<ModuleDispatchMessage>(&raw) else {
                        return Ok(());
                    };
                    match msg {
                        ModuleDispatchMessage::Reply {
                            id,
                            ok,
                            status,
                            data,
                            error,
                        } => {
                            let waiter = state
                                .pending
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&id);
                            if let Some(waiter) = waiter {
                                let res = if ok {
                                    Ok(data.unwrap_or(Value::Null))
                                } else {
                                    Err(error_from_reply(status, error))
                                };
                                let _ = waiter.send(res);
                            }
                        }
                        ModuleDispatchMessage::StreamEvent {
                            subscription_id,
                            bundle,
                            module,
                            channel,
                            payload,
                        } => {
                            let mut guard = state.streams.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(entry) = guard.get(&subscription_id)
                                && entry
                                    .tx
                                    .send(ScopedStreamEvent {
                                        subscription_id: subscription_id.clone(),
                                        bundle,
                                        module,
                                        channel,
                                        payload,
                                    })
                                    .is_err()
                            {
                                guard.remove(&subscription_id);
                            }
                        }
                        ModuleDispatchMessage::StreamClosed {
                            subscription_id, ..
                        } => {
                            state
                                .streams
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&subscription_id);
                        }
                    }
                }
            }
            Ok(())
        })
    }
}

pub struct ModuleStreamSubscription {
    subscription_id: String,
    caller: ModuleAddress,
    target: ModuleAddress,
    rx: mpsc::UnboundedReceiver<ScopedStreamEvent>,
    channel: ModuleDispatchChannel,
    closed: bool,
}

impl ModuleStreamSubscription {
    pub fn subscription_id(&self) -> &str {
        &self.subscription_id
    }

    pub async fn recv(&mut self) -> Option<ScopedStreamEvent> {
        self.rx.recv().await
    }

    pub fn try_recv(&mut self) -> Result<ScopedStreamEvent, mpsc::error::TryRecvError> {
        self.rx.try_recv()
    }

    pub async fn unsubscribe(mut self) {
        self.closed = true;
        self.channel
            .unsubscribe_stream(&self.subscription_id, &self.caller, &self.target)
            .await;
    }
}

impl Drop for ModuleStreamSubscription {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let removed = self
            .channel
            .state
            .streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.subscription_id);
        if let Some(entry) = removed
            && !entry.local
        {
            let channel = self.channel.clone();
            let id = self.subscription_id.clone();
            let caller = self.caller.clone();
            let target = self.target.clone();
            wasm_executor().spawn(async move {
                channel.unsubscribe_remote(&id, &caller, &target).await;
            });
        }
    }
}

#[derive(Clone)]
pub struct ModuleDispatchChannel {
    bus: Bus,
    state: Arc<ModuleDispatchState>,
}

impl ModuleDispatchChannel {
    pub(crate) fn new(bus: Bus, state: Arc<ModuleDispatchState>) -> Self {
        Self { bus, state }
    }

    pub async fn ext_http(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        request: ScopedHttpRequest,
    ) -> Result<ScopedHttpReply, KernelError> {
        if self
            .bus
            .has_module_listener(&target.bundle, &target.module, MODULE_HTTP_CHANNEL)
        {
            return execute_scoped_http(&self.bus, caller, target, "local", request).await;
        }
        let val = self
            .rpc(caller, target, ModuleDispatchOp::ExtHttp { request })
            .await?;
        serde_json::from_value(val).map_err(|err| KernelError::internal(err.to_string()))
    }

    pub async fn module_rpc(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        channel: &str,
        request: Value,
    ) -> Result<Value, KernelError> {
        if self
            .bus
            .has_module_listener(&target.bundle, &target.module, channel)
        {
            return execute_scoped_rpc(&self.bus, caller, target, channel, "local", request).await;
        }
        self.rpc(
            caller,
            target,
            ModuleDispatchOp::Rpc {
                channel: channel.to_string(),
                request,
            },
        )
        .await
    }

    pub async fn subscribe_module_stream(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        channel: &str,
        filter: Option<Value>,
    ) -> Result<ModuleStreamSubscription, KernelError> {
        let subscription_id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = mpsc::unbounded_channel();
        let local = self.bus.has_module(&target.bundle, &target.module);
        {
            self.state
                .streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    subscription_id.clone(),
                    ClientStreamEntry {
                        target: target.clone(),
                        channel: channel.to_string(),
                        local,
                        tx,
                    },
                );
        }
        let init_res = if local {
            if self
                .bus
                .has_module_listener(&target.bundle, &target.module, channel)
            {
                execute_scoped_rpc(
                    &self.bus,
                    caller,
                    target,
                    channel,
                    "local",
                    json!({
                        "op": "subscribe",
                        "subscription_id": subscription_id,
                        "filter": filter,
                    }),
                )
                .await
                .map(drop)
            } else {
                Ok(())
            }
        } else {
            self.rpc(
                caller,
                target,
                ModuleDispatchOp::Subscribe {
                    subscription_id: subscription_id.clone(),
                    channel: channel.to_string(),
                    filter,
                },
            )
            .await
            .map(drop)
        };
        if let Err(err) = init_res {
            self.state
                .streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&subscription_id);
            return Err(err);
        }
        Ok(ModuleStreamSubscription {
            subscription_id,
            caller: caller.clone(),
            target: target.clone(),
            rx,
            channel: self.clone(),
            closed: false,
        })
    }

    async fn unsubscribe_stream(
        &self,
        subscription_id: &str,
        caller: &ModuleAddress,
        target: &ModuleAddress,
    ) {
        let removed = self
            .state
            .streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(subscription_id);
        let Some(entry) = removed else {
            return;
        };
        if entry.local {
            if self
                .bus
                .has_module_listener(&target.bundle, &target.module, &entry.channel)
            {
                let _ = execute_scoped_rpc(
                    &self.bus,
                    caller,
                    target,
                    &entry.channel,
                    "local",
                    json!({
                        "op": "unsubscribe",
                        "subscription_id": subscription_id,
                    }),
                )
                .await;
            }
        } else {
            self.unsubscribe_remote(subscription_id, caller, target)
                .await;
        }
    }

    async fn unsubscribe_remote(
        &self,
        subscription_id: &str,
        caller: &ModuleAddress,
        target: &ModuleAddress,
    ) {
        let _ = self
            .rpc(
                caller,
                target,
                ModuleDispatchOp::Unsubscribe {
                    subscription_id: subscription_id.to_string(),
                },
            )
            .await;
    }

    async fn wait_link(&self) -> Result<(), KernelError> {
        let mut linked = self.state.linked.subscribe();
        if *linked.borrow() {
            return Ok(());
        }
        tokio::time::timeout(LINK_WAIT, async {
            while linked.changed().await.is_ok() {
                if *linked.borrow() {
                    return Ok(());
                }
            }
            Err(KernelError::Transport("the daemon link closed".into()))
        })
        .await
        .map_err(|_| KernelError::Transport("daemon link not connected".into()))?
    }

    async fn rpc(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        op: ModuleDispatchOp,
    ) -> Result<Value, KernelError> {
        self.wait_link().await?;
        let hub = self
            .bus
            .connections()
            .ok_or_else(|| KernelError::Transport("client socket hub is not started".into()))?;
        let id = uuid::Uuid::new_v4().to_string();
        let payload = serde_json::to_string(&ModuleDispatchRequest {
            id: id.clone(),
            caller: caller.clone(),
            target: target.clone(),
            op,
        })
        .map_err(|err| KernelError::internal(err.to_string()))?;
        let (tx, rx) = oneshot::channel();
        self.state
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), tx);
        if let Err(err) = hub.deliver(None, MODULE_DISPATCH_CHANNEL, payload) {
            self.state
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(err);
        }
        match tokio::time::timeout(RPC_TIMEOUT, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(KernelError::Transport("the daemon link closed".into())),
            Err(_) => {
                self.state
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                Err(KernelError::Timeout("module dispatch timed out".into()))
            }
        }
    }
}
