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
    ATTR_BYTES, Bus, BusModule, ChannelVisibility, KernelError, LINK_GONE_CHANNEL,
    ListenerInvocation, ModuleManifest, wasm_executor,
};

pub const MODULE_DISPATCH_CHANNEL: &str = "host/kernel#modules";
pub const MODULE_HTTP_CHANNEL: &str = "host/kernel#ext/http";
pub const MODULE_RPC_CHANNEL: &str = "host/kernel#module/rpc";
pub const MODULE_STREAM_CHANNEL: &str = "host/kernel#module/stream";
pub(crate) const MODULE_RETIRED_CHANNEL: &str = "host/kernel#module/retired";

pub(crate) const RPC_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const LINK_WAIT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModuleAddress(pub String);

impl ModuleAddress {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn host() -> Self {
        Self("host/host".to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_host(&self) -> bool {
        self.0 == "host"
            || self.0.starts_with("host/")
            || self.0 == "shell"
            || self.0.starts_with("shell/")
    }
}

impl std::fmt::Display for ModuleAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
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
    pub id: String,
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
        id: String,
        channel: String,
        payload: Value,
    },
    StreamClosed {
        subscription_id: String,
        #[serde(default)]
        reason: Option<String>,
    },
}

pub(crate) fn resolve_bus_target(
    bus: &Bus,
    target: &ModuleAddress,
) -> Result<ModuleAddress, KernelError> {
    if let Some(iface) = crate::bundle::parse_interface_target(target.as_str()) {
        let key = bus.resolve_interface_provider(iface)?;
        return Ok(ModuleAddress::new(key.as_str()));
    }
    Ok(target.clone())
}

fn ensure_listener(bus: &Bus, target: &ModuleAddress, channel: &str) -> Result<(), KernelError> {
    if !bus.has_module(target.as_str()) {
        return Err(KernelError::not_found(target.to_string()));
    }
    if !bus.has_module_listener(target.as_str(), channel) {
        return Err(KernelError::not_found(format!("{target} ({channel})")));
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
        "id": target.as_str(),
        "method": request.method,
        "path": request.path,
        "query": request.query,
        "headers": request.headers,
        "body": request.body,
    }))
    .map_err(|err| KernelError::internal(err.to_string()))?;
    let mut outcome = bus
        .deliver_scoped(
            caller.as_str(),
            target.as_str(),
            MODULE_HTTP_CHANNEL,
            peer,
            encoded,
            Some(request.body),
        )
        .await
        .map_err(KernelError::Refused)?;
    let raw = outcome
        .response
        .ok_or_else(|| KernelError::internal("target module wrote no HTTP response"))?;
    let mut reply: ScopedHttpReply =
        serde_json::from_slice(&raw).map_err(|err| KernelError::internal(err.to_string()))?;
    if reply.body.is_empty()
        && let Some(bytes) = outcome.attrs.remove(ATTR_BYTES)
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
    let outcome = bus
        .deliver_scoped(
            caller.as_str(),
            target.as_str(),
            channel,
            peer,
            encoded,
            None,
        )
        .await
        .map_err(KernelError::Refused)?;
    let Some(raw) = outcome.response else {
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
                let res = match resolve_bus_target(&bus, &req.target) {
                    Ok(target) => {
                        execute_scoped_http(&bus, &req.caller, &target, &peer, request).await
                    }
                    Err(err) => Err(err),
                };
                match res {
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
                let res = match resolve_bus_target(&bus, &req.target) {
                    Ok(target) => {
                        execute_scoped_rpc(&bus, &req.caller, &target, &channel, &peer, request)
                            .await
                    }
                    Err(err) => Err(err),
                };
                match res {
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
            } => match resolve_bus_target(&bus, &req.target) {
                Err(err) => error_reply(req.id, err),
                Ok(target) if !bus.has_module(target.as_str()) => {
                    error_reply(req.id, KernelError::not_found(target.to_string()))
                }
                Ok(target) => {
                    subscriptions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(DaemonStreamSubscription {
                            peer: peer.clone(),
                            subscription_id: subscription_id.clone(),
                            target: target.clone(),
                            channel: channel.clone(),
                        });
                    let init_res = if bus.has_module_listener(target.as_str(), &channel) {
                        execute_scoped_rpc(
                            &bus,
                            &req.caller,
                            &target,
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
            },
            ModuleDispatchOp::Unsubscribe { subscription_id } => {
                let removed = {
                    let mut guard = subscriptions.lock().unwrap_or_else(|e| e.into_inner());
                    let pos = guard
                        .iter()
                        .position(|s| s.peer == peer && s.subscription_id == subscription_id);
                    pos.map(|idx| guard.remove(idx))
                };
                if let Some(sub) = removed
                    && bus.has_module_listener(sub.target.as_str(), &sub.channel)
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

    fn handle_stream_emit(&self, bus: &Bus, chain_id: u64, frame_id: u64) {
        let Some((id, channel, sub_id, payload)) = parse_stream_emit(bus, chain_id, frame_id)
        else {
            return;
        };
        let matching: Vec<DaemonStreamSubscription> = self
            .subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|sub| {
                sub.target.as_str() == id
                    && sub.channel == channel
                    && sub_id
                        .as_deref()
                        .is_none_or(|want| want == sub.subscription_id.as_str())
            })
            .cloned()
            .collect();
        if matching.is_empty() {
            return;
        }
        for sub in matching {
            let msg = ModuleDispatchMessage::StreamEvent {
                subscription_id: sub.subscription_id,
                id: id.clone(),
                channel: channel.clone(),
                payload: payload.clone(),
            };
            Self::send_to_peer(bus, &sub.peer, &msg);
        }
    }

    fn handle_module_retired(&self, bus: &Bus, chain_id: u64) {
        let raw = bus.network.request(chain_id);
        let Ok(val) = serde_json::from_slice::<Value>(&raw) else {
            return;
        };
        let Some(id) = val.get("id").and_then(|v| v.as_str()) else {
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
                if guard[idx].target.as_str() == id {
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
        ModuleManifest::host("kernel-modules")
            .with_listen(MODULE_DISPATCH_CHANNEL, ChannelVisibility::Private)
            .with_listen(MODULE_STREAM_CHANNEL, ChannelVisibility::Public)
            .with_listen(MODULE_RETIRED_CHANNEL, ChannelVisibility::Private)
            .with_listen(LINK_GONE_CHANNEL, ChannelVisibility::Private)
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
                        .network
                        .frame_meta(invocation.chain_id, invocation.frame_id)
                        .and_then(|meta| meta.peer)
                    {
                        subscriptions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .retain(|sub| sub.peer != peer);
                    }
                }
                MODULE_STREAM_CHANNEL => {
                    self.handle_stream_emit(&bus, invocation.chain_id, invocation.frame_id);
                }
                MODULE_RETIRED_CHANNEL => {
                    self.handle_module_retired(&bus, invocation.chain_id);
                }
                _ => {
                    let Some(peer) = bus
                        .network
                        .frame_meta(invocation.chain_id, invocation.frame_id)
                        .and_then(|meta| meta.peer)
                    else {
                        return Ok(());
                    };
                    let raw = bus.network.request(invocation.chain_id);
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
    frame_id: u64,
) -> Option<(String, String, Option<String>, Value)> {
    let meta = bus.network.frame_meta(chain_id, frame_id)?;
    let raw = bus.network.request(chain_id);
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
    Some((meta.caller.0, channel, sub_id, payload))
}

fn provided_interface_matches(provides: &[String], interface_id: &str) -> bool {
    provides.iter().any(|raw| {
        raw == interface_id
            || crate::bundle::ProvidedInterface::parse(raw)
                .is_ok_and(|parsed| parsed.interface == interface_id)
    })
}

pub fn capability_matches(
    declared: &[String],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    target_provides: &[String],
    kind: &str,
) -> bool {
    let same_module = caller == target;
    let target_iface = crate::bundle::parse_interface_target(target.as_str());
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
            if let Some(iface) = target_iface {
                if cap == &format!("{prefix}:interface:{iface}") {
                    return true;
                }
            } else {
                if cap == &format!("{prefix}:{}", target.as_str()) {
                    return true;
                }
                if let Some((cap_prefix, cap_rest)) = cap.split_once(':')
                    && cap_prefix == *prefix
                    && let Some(cap_iface) = crate::bundle::parse_interface_target(cap_rest)
                    && provided_interface_matches(target_provides, cap_iface)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Verifies that `caller` is allowed to invoke `kind` on `target`.
/// Host-trusted callers (`host/*` / `shell/*`) bypass module capability sandboxing.
pub fn authorize_module_call(
    caller: &ModuleAddress,
    target: &ModuleAddress,
    kind: &str,
    modules: &[crate::runtime::SyncedModule],
) -> Result<(), KernelError> {
    if caller.is_host() {
        return Ok(());
    }
    let resolved_provider =
        crate::bundle::parse_interface_target(target.as_str()).and_then(|iface| {
            let providers: Vec<&crate::runtime::SyncedModule> = modules
                .iter()
                .filter(|m| provided_interface_matches(&m.provides, iface))
                .collect();
            (providers.len() == 1).then(|| providers[0])
        });
    let target_entry =
        resolved_provider.or_else(|| modules.iter().find(|m| m.id == target.as_str()));
    let effective_target = target_entry
        .map(|m| ModuleAddress::new(&m.id))
        .unwrap_or_else(|| target.clone());
    let target_provides = target_entry.map(|m| m.provides.as_slice()).unwrap_or(&[]);

    let mut any_active = false;
    let mut matched = false;
    for m in modules.iter().filter(|e| e.id == caller.as_str()) {
        any_active = true;
        if capability_matches(&m.capabilities, caller, target, &[], kind)
            || capability_matches(
                &m.capabilities,
                caller,
                &effective_target,
                target_provides,
                kind,
            )
        {
            matched = true;
            break;
        }
    }
    if !any_active {
        return Err(KernelError::Http {
            status: 403,
            message: format!("module `{caller}` is not active"),
        });
    }
    if matched {
        return Ok(());
    }
    Err(KernelError::Http {
        status: 403,
        message: format!("capability denied ({kind}) for module `{caller}` -> `{target}`"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_matches_self_id_interface_and_rpc_prefixes() {
        let m1_caps = vec!["ext_http:self".to_string(), "rpc:self".to_string()];
        let m2_caps = vec![
            "ext_http:ghcr.io/ride/api".to_string(),
            "rpc:interface:ghcr.io/ride/ifaces/api".to_string(),
        ];
        let m1 = ModuleAddress::new("local/m1");
        let m2 = ModuleAddress::new("local/m2");
        let api = ModuleAddress::new("ghcr.io/ride/api");
        let iface_target = ModuleAddress::new("interface:ghcr.io/ride/ifaces/api");
        let api_provides = vec!["ghcr.io/ride/ifaces/api@0.1.0".to_string()];

        assert!(capability_matches(&m1_caps, &m1, &m1, &[], "ext_http"));
        assert!(capability_matches(&m1_caps, &m1, &m1, &[], "module_rpc"));
        assert!(!capability_matches(&m1_caps, &m1, &m2, &[], "ext_http"));
        assert!(!capability_matches(
            &m1_caps,
            &m1,
            &api,
            &api_provides,
            "module_rpc"
        ));

        assert!(capability_matches(
            &m2_caps,
            &m2,
            &api,
            &api_provides,
            "ext_http"
        ));
        assert!(capability_matches(
            &m2_caps,
            &m2,
            &api,
            &api_provides,
            "module_rpc"
        ));
        assert!(capability_matches(
            &m2_caps,
            &m2,
            &iface_target,
            &[],
            "module_rpc"
        ));
        assert!(!capability_matches(&m2_caps, &m2, &m1, &[], "module_rpc"));
    }
}
