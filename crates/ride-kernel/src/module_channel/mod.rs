//! Generic scoped module dispatch & stream protocol over the kernel bus and
//! `ConnectionHub` WebSocket.
//!
//! Any bundle module (daemon `Kernel` or client `Client`) can answer scoped HTTP
//! requests (`kernel::ext_http`), scoped RPC calls, and scoped stream events
//! (`kernel::module_stream`) addressed by `(bundle, module)` without depending on
//! any specific bundle's WIT contract.

mod client;
pub(crate) use client::{ClientModuleDispatch, ModuleDispatchState};
pub use client::{ModuleDispatchChannel, ModuleStreamSubscription};

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::wasm::{
    Bus, BusModule, CHAIN_BYTES, CHAIN_CALLER_BUNDLE, CHAIN_CALLER_MODULE, CHAIN_PEER,
    CHAIN_REQUEST, KernelError, LINK_GONE_CHANNEL, ListenerInvocation, ModuleManifest, ModulePhase,
    wasm_executor,
};

pub const MODULE_DISPATCH_CHANNEL: &str = "kernel::modules";
pub const MODULE_HTTP_CHANNEL: &str = "kernel::ext_http";
pub const MODULE_RPC_CHANNEL: &str = "kernel::module_rpc";
pub const MODULE_STREAM_CHANNEL: &str = "kernel::module_stream";
pub(crate) const MODULE_RETIRED_CHANNEL: &str = "kernel::module_retired";

pub(crate) const RPC_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const LINK_WAIT: Duration = Duration::from_secs(15);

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

    fn handle_module_retired(&self, bus: &Bus, chain_id: u64) {
        let Some(raw) = bus.chain_value(chain_id, CHAIN_REQUEST) else {
            return;
        };
        let Ok(val) = serde_json::from_slice::<Value>(&raw) else {
            return;
        };
        let Some(bundle) = val.get("bundle").and_then(|v| v.as_str()) else {
            return;
        };
        let Some(module) = val.get("module").and_then(|v| v.as_str()) else {
            return;
        };
        let reason = val
            .get("reason")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let removed: Vec<DaemonStreamSubscription> = {
            let mut guard = self.subscriptions.lock().unwrap_or_else(|e| e.into_inner());
            let mut drained = Vec::new();
            let mut idx = 0;
            while idx < guard.len() {
                if guard[idx].target.bundle == bundle && guard[idx].target.module == module {
                    drained.push(guard.remove(idx));
                } else {
                    idx += 1;
                }
            }
            drained
        };
        for sub in removed {
            Self::send_to_peer(
                bus,
                &sub.peer,
                &ModuleDispatchMessage::StreamClosed {
                    subscription_id: sub.subscription_id,
                    reason: reason.clone(),
                },
            );
        }
    }
}

impl BusModule for KernelModuleDispatch {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("kernel-modules")
            .with_phase(ModulePhase::Core)
            .with_listen(MODULE_DISPATCH_CHANNEL)
            .with_listen(MODULE_STREAM_CHANNEL)
            .with_listen(MODULE_RETIRED_CHANNEL)
            .with_listen(LINK_GONE_CHANNEL)
    }

    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        let subscriptions = Arc::clone(&self.subscriptions);
        Box::pin(async move {
            match invocation.channel.as_str() {
                LINK_GONE_CHANNEL => {
                    if let Some(peer) = bus
                        .chain_value(invocation.chain_id, CHAIN_PEER)
                        .and_then(|b| String::from_utf8(b).ok())
                    {
                        subscriptions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .retain(|sub| sub.peer != peer);
                    }
                    bus.run_network_frame(
                        invocation.chain_id,
                        invocation.frame_id,
                        invocation.step_index + 1,
                    )
                    .await?;
                }
                MODULE_STREAM_CHANNEL => {
                    self.handle_stream_emit(&bus, invocation.chain_id);
                }
                MODULE_RETIRED_CHANNEL => {
                    self.handle_module_retired(&bus, invocation.chain_id);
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

pub(crate) fn error_from_reply(status: Option<u16>, error: Option<String>) -> KernelError {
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

pub(crate) fn parse_stream_emit(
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

pub fn capability_matches(
    declared: &[String],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    kind: &str,
) -> bool {
    let same_module = caller == target;
    let same_bundle = caller.bundle == target.bundle;
    let prefixes: &[&str] = match kind {
        "ext_http" => &["ext_http", "ext.http"],
        "module_rpc" => &["module_rpc", "rpc"],
        "module_stream" => &["module_stream"],
        _ => &[kind],
    };
    for cap in declared {
        if cap == "*" {
            return true;
        }
        for prefix in prefixes {
            if cap == &format!("{prefix}:*") {
                return true;
            }
            if same_module && cap == &format!("{prefix}:self") {
                return true;
            }
            if cap == &format!("{prefix}:{}/*", target.bundle) {
                return true;
            }
            if cap == &format!("{prefix}:{}/{}", target.bundle, target.module) {
                return true;
            }
            if same_bundle && cap == &format!("{prefix}:{}", target.module) {
                return true;
            }
        }
    }
    false
}

/// Verifies that `caller` is allowed to invoke `kind` on `target`.
/// Host-trusted callers (`host` / `shell`) bypass module capability sandboxing.
pub fn authorize_module_call(
    caller: &ModuleAddress,
    target: &ModuleAddress,
    kind: &str,
    modules: &[crate::runtime::SyncedModule],
) -> Result<(), KernelError> {
    if caller.bundle == "host" || caller.bundle == "shell" {
        return Ok(());
    }
    let mut any_active = false;
    let mut matched = false;
    for m in modules
        .iter()
        .filter(|e| e.bundle == caller.bundle && e.module == caller.module)
    {
        any_active = true;
        if capability_matches(&m.capabilities, caller, target, kind) {
            matched = true;
            break;
        }
    }
    if !any_active {
        return Err(KernelError::Http {
            status: 403,
            message: format!(
                "module `{}::{}` is not active",
                caller.bundle, caller.module
            ),
        });
    }
    if matched {
        return Ok(());
    }
    Err(KernelError::Http {
        status: 403,
        message: format!(
            "capability denied ({kind}) for module `{}::{}` -> `{}::{}`",
            caller.bundle, caller.module, target.bundle, target.module
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_matches_self_bundle_wildcard_and_rpc_prefixes() {
        let m1_caps = vec!["ext_http:self".to_string(), "rpc:self".to_string()];
        let m2_caps = vec!["ext_http:b2/*".to_string(), "rpc:b2/api".to_string()];
        let m1 = ModuleAddress::new("b1", "m1");
        let m2 = ModuleAddress::new("b1", "m2");
        let b2_api = ModuleAddress::new("b2", "api");
        let b2_other = ModuleAddress::new("b2", "other");

        assert!(capability_matches(&m1_caps, &m1, &m1, "ext_http"));
        assert!(capability_matches(&m1_caps, &m1, &m1, "module_rpc"));
        assert!(!capability_matches(&m1_caps, &m1, &m2, "ext_http"));
        assert!(!capability_matches(&m1_caps, &m1, &b2_api, "module_rpc"));

        assert!(capability_matches(&m2_caps, &m2, &b2_api, "ext_http"));
        assert!(capability_matches(&m2_caps, &m2, &b2_other, "ext_http"));
        assert!(capability_matches(&m2_caps, &m2, &b2_api, "module_rpc"));
        assert!(!capability_matches(&m2_caps, &m2, &b2_other, "module_rpc"));
    }
}
