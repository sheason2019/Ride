//! Client-side end of the generic scoped module dispatch & stream protocol.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use crate::wasm::{
    Bus, BusModule, ChannelVisibility, KernelError, LINK_GONE_CHANNEL, LINK_UP_CHANNEL,
    ListenerInvocation, ModuleManifest, wasm_executor,
};

use super::{
    LINK_WAIT, MODULE_DISPATCH_CHANNEL, MODULE_HTTP_CHANNEL, MODULE_STREAM_CHANNEL, ModuleAddress,
    ModuleDispatchMessage, ModuleDispatchOp, ModuleDispatchRequest, RPC_TIMEOUT, ScopedHttpReply,
    ScopedHttpRequest, ScopedStreamEvent, error_from_reply, execute_scoped_http,
    execute_scoped_rpc, parse_stream_emit,
};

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

    fn handle_local_stream(&self, bus: &Bus, chain_id: u64, frame_id: u64) {
        let Some((id, channel, sub_id, payload)) = parse_stream_emit(bus, chain_id, frame_id)
        else {
            return;
        };
        let mut guard = self.state.streams.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|sub_key, entry| {
            if !entry.local || entry.target.as_str() != id || entry.channel != channel {
                return true;
            }
            if sub_id
                .as_deref()
                .is_some_and(|want| want != sub_key.as_str())
            {
                return true;
            }
            entry
                .tx
                .send(ScopedStreamEvent {
                    subscription_id: sub_key.clone(),
                    id: id.clone(),
                    channel: channel.clone(),
                    payload: payload.clone(),
                })
                .is_ok()
        });
    }
}

impl BusModule for ClientModuleDispatch {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::host("client-modules")
            .with_listen(MODULE_DISPATCH_CHANNEL, ChannelVisibility::Private)
            .with_listen(MODULE_STREAM_CHANNEL, ChannelVisibility::Public)
            .with_listen(LINK_UP_CHANNEL, ChannelVisibility::Private)
            .with_listen(LINK_GONE_CHANNEL, ChannelVisibility::Private)
    }

    fn deliver(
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
                    self.handle_local_stream(&bus, invocation.chain_id, invocation.frame_id);
                }
                _ => {
                    let raw = bus.network.request(invocation.chain_id);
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
                            id,
                            channel,
                            payload,
                        } => {
                            let mut guard = state.streams.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(entry) = guard.get(&subscription_id)
                                && entry
                                    .tx
                                    .send(ScopedStreamEvent {
                                        subscription_id: subscription_id.clone(),
                                        id,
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

fn resolve_local_target(
    bus: &Bus,
    target: &ModuleAddress,
) -> Result<Option<ModuleAddress>, KernelError> {
    if let Some(iface) = crate::bundle::parse_interface_target(target.as_str()) {
        match bus.resolve_interface_provider(iface) {
            Ok(key) => Ok(Some(ModuleAddress::new(key.as_str()))),
            Err(err) if err.status() == Some(404) => Ok(None),
            Err(err) => Err(err),
        }
    } else if bus.has_module(target.as_str()) {
        Ok(Some(target.clone()))
    } else {
        Ok(None)
    }
}

impl ModuleDispatchChannel {
    pub(crate) fn new(bus: Bus, state: Arc<ModuleDispatchState>) -> Self {
        Self { bus, state }
    }

    pub fn invalidate_target(&self, id: &str) {
        self.state
            .streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, entry| entry.target.as_str() != id);
    }

    pub async fn ext_http(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        request: ScopedHttpRequest,
    ) -> Result<ScopedHttpReply, KernelError> {
        if let Some(local_target) = resolve_local_target(&self.bus, target)?
            && self
                .bus
                .has_module_listener(local_target.as_str(), MODULE_HTTP_CHANNEL)
        {
            return execute_scoped_http(&self.bus, caller, &local_target, "local", request).await;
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
        if let Some(local_target) = resolve_local_target(&self.bus, target)?
            && self.bus.has_module_listener(local_target.as_str(), channel)
        {
            return execute_scoped_rpc(&self.bus, caller, &local_target, channel, "local", request)
                .await;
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
        let local_target = resolve_local_target(&self.bus, target)?;
        let local = local_target.is_some();
        let recorded_target = local_target.unwrap_or_else(|| target.clone());
        {
            self.state
                .streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    subscription_id.clone(),
                    ClientStreamEntry {
                        target: recorded_target.clone(),
                        channel: channel.to_string(),
                        local,
                        tx,
                    },
                );
        }
        let init_res = if local {
            if self
                .bus
                .has_module_listener(recorded_target.as_str(), channel)
            {
                execute_scoped_rpc(
                    &self.bus,
                    caller,
                    &recorded_target,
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
            target: recorded_target,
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
                .has_module_listener(target.as_str(), &entry.channel)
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
