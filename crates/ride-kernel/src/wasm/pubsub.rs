//! Fan-out message bus operations (`gather`, `publish`) and local/remote
//! `liveliness` registry implemented on [`Bus`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use futures::stream::BoxStream;
use tokio::sync::mpsc;

use crate::asyncapi::{ChannelLocality, OperationAction, OperationMode};
use crate::identity::{canonicalize_channel, channel_pattern_matches};
use crate::mq::MqLivelinessToken;
use crate::mq::protocol::{
    CENTRAL_NODE_SEG, DEFAULT_RPC_TIMEOUT, PubFrameHeader, WirePubMeta, WireQueryMeta,
    encode_frame, guest_liveliness_key, guest_liveliness_sub_key, peer_node_seg, pub_all_key,
    pub_node_key,
};

use super::dispatch::normalize_call_chain;
use super::lifecycle::module_pattern_is_local_only;
use super::{
    Bus, BusModule, ContributionData, Delivery, DeliveryMeta, GatherOptions, GatherScope,
    KernelError, LivelinessEventData, ModuleKey, NodeRole, PublishOptions, PublishTarget,
};

static NEXT_LIVE_TOKEN_ID: AtomicU64 = AtomicU64::new(1);

struct LocalLiveSub {
    pattern: String,
    tx: mpsc::UnboundedSender<LivelinessEventData>,
}

#[derive(Default)]
struct LocalLivelinessState {
    tokens: HashMap<u64, LivelinessEventData>,
    subs: Vec<LocalLiveSub>,
}

#[derive(Default)]
pub(super) struct LocalLivelinessRegistry {
    state: Mutex<LocalLivelinessState>,
}

impl LocalLivelinessRegistry {
    fn insert(&self, ev: LivelinessEventData) -> u64 {
        let id = NEXT_LIVE_TOKEN_ID.fetch_add(1, Ordering::Relaxed);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.tokens.insert(id, ev.clone());
        st.subs.retain(|sub| {
            if channel_pattern_matches(&sub.pattern, &ev.channel) {
                sub.tx.send(ev.clone()).is_ok()
            } else {
                true
            }
        });
        id
    }

    fn remove(&self, id: u64) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut ev) = st.tokens.remove(&id) {
            ev.alive = false;
            st.subs.retain(|sub| {
                if channel_pattern_matches(&sub.pattern, &ev.channel) {
                    sub.tx.send(ev.clone()).is_ok()
                } else {
                    true
                }
            });
        }
    }

    fn subscribe(
        &self,
        pattern: &str,
        history: bool,
    ) -> mpsc::UnboundedReceiver<LivelinessEventData> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if history {
            for ev in st.tokens.values() {
                if channel_pattern_matches(pattern, &ev.channel) {
                    let _ = tx.send(ev.clone());
                }
            }
        }
        st.subs.push(LocalLiveSub {
            pattern: pattern.to_string(),
            tx,
        });
        rx
    }
}

/// RAII liveliness presence handle covering both the local in-memory registry
/// and (when network-attached) the remote MQ transport.
pub struct BusLivelinessToken {
    local_id: u64,
    registry: Arc<LocalLivelinessRegistry>,
    _remote: Option<MqLivelinessToken>,
}

impl Drop for BusLivelinessToken {
    fn drop(&mut self) {
        self.registry.remove(self.local_id);
    }
}

impl Bus {
    pub(crate) async fn declare_liveliness(
        &self,
        caller: &ModuleKey,
        raw_channel: &str,
    ) -> Result<BusLivelinessToken, String> {
        let channel = canonicalize_channel(raw_channel)?;
        self.authorize_liveliness(caller, OperationAction::Send, &channel)
            .await
            .map_err(|err| err.guest_error())?;
        let (node_id, peer_opt) = match self.role() {
            NodeRole::Central => (CENTRAL_NODE_SEG.to_string(), None),
            NodeRole::Peer => {
                let uid = self.peer_uid();
                (uid.clone(), Some(uid))
            }
        };
        let remote = if let Some(mq) = self.mq_transport() {
            let key_expr = guest_liveliness_key(&node_id, caller.as_str(), &channel)?;
            Some(mq.declare_liveliness(&key_expr).await?)
        } else {
            None
        };
        let local_id = self.0.local_liveliness.insert(LivelinessEventData {
            channel,
            caller: caller.clone(),
            peer: peer_opt,
            alive: true,
        });
        Ok(BusLivelinessToken {
            local_id,
            registry: Arc::clone(&self.0.local_liveliness),
            _remote: remote,
        })
    }

    pub(crate) async fn subscribe_liveliness(
        &self,
        pattern: &str,
        history: bool,
    ) -> Result<BoxStream<'static, LivelinessEventData>, String> {
        let canonical_pat = crate::identity::parse_channel_pattern(pattern)?;
        let local_rx = self.0.local_liveliness.subscribe(&canonical_pat, history);
        let local_stream = futures::stream::unfold(local_rx, |mut rx| async move {
            rx.recv().await.map(|ev| (ev, rx))
        })
        .boxed();

        let Some(mq) = self.mq_transport() else {
            return Ok(local_stream);
        };
        let remote_key = guest_liveliness_sub_key(&canonical_pat)?;
        let my_peer = match self.role() {
            NodeRole::Central => None,
            NodeRole::Peer => Some(self.peer_uid()),
        };
        let remote_stream = mq
            .subscribe_liveliness(&remote_key, history)
            .await?
            .filter(move |ev| {
                // Local tokens are already served directly by `local_liveliness`.
                let is_self = ev.peer == my_peer;
                std::future::ready(!is_self)
            })
            .boxed();
        Ok(futures::stream::select(local_stream, remote_stream).boxed())
    }

    pub async fn gather(
        &self,
        channel: &str,
        payload: Vec<u8>,
        opts: GatherOptions,
    ) -> Result<Vec<ContributionData>, String> {
        self.gather_from(ModuleKey::host("host"), None, channel, payload, opts)
            .await
    }

    pub async fn gather_from(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: GatherOptions,
    ) -> Result<Vec<ContributionData>, String> {
        let chain = vec![caller.clone()];
        self.gather_from_chain(caller, chain, peer, channel, payload, opts)
            .await
    }

    pub(super) async fn gather_from_network(
        &self,
        caller: ModuleKey,
        call_chain: Vec<ModuleKey>,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        timeout_ms: Option<u64>,
    ) -> Result<Vec<ContributionData>, KernelError> {
        if self.effective_channel_locality(channel) == ChannelLocality::Local {
            return Err(KernelError::Forbidden(format!(
                "channel `{channel}` is local-only"
            )));
        }
        self.authorize_and_validate_outbound(super::authz::OutboundCallCtx {
            caller: &caller,
            action: OperationAction::Send,
            mode: OperationMode::Gather,
            channel,
            payload: &payload,
            call_chain: &call_chain,
            timeout: timeout_ms.map(Duration::from_millis),
            from_network: true,
        })
        .await?;
        Ok(self
            .gather_local(
                DeliveryMeta {
                    channel: channel.to_string(),
                    caller,
                    peer,
                    call_chain,
                },
                payload,
                timeout_ms,
                true,
            )
            .await)
    }

    async fn gather_local(
        &self,
        meta: DeliveryMeta,
        payload: Vec<u8>,
        timeout_ms: Option<u64>,
        from_network: bool,
    ) -> Vec<ContributionData> {
        if from_network && self.effective_channel_locality(&meta.channel) == ChannelLocality::Local
        {
            return Vec::new();
        }
        struct LocalGatherTarget {
            key: ModuleKey,
            instance_id: u64,
            module: Arc<dyn BusModule>,
            grants: crate::permissions::PermissionGrants,
            subscription: String,
        }
        let targets: Vec<LocalGatherTarget> = {
            let table = self.0.table.read().expect("orchestrator lock");
            let mut out = Vec::new();
            for entry in &table.modules {
                for pat in entry.module.subscriptions() {
                    if !channel_pattern_matches(&pat, &meta.channel) {
                        continue;
                    }
                    if from_network && module_pattern_is_local_only(&entry.module, &meta.channel) {
                        continue;
                    }
                    let is_gather = entry.key.is_host()
                        || entry.manifest.compiled_asyncapi().is_none_or(|spec| {
                            spec.operations.iter().any(|op| {
                                op.mode == OperationMode::Gather
                                    && channel_pattern_matches(&op.pattern, &pat)
                            })
                        });
                    if is_gather {
                        out.push(LocalGatherTarget {
                            key: entry.key.clone(),
                            instance_id: entry.instance_id,
                            module: Arc::clone(&entry.module),
                            grants: entry.grants.clone(),
                            subscription: pat,
                        });
                        break;
                    }
                }
            }
            out
        };

        let dur = timeout_ms.map(Duration::from_millis);
        let futs = targets.into_iter().map(|target| {
            let LocalGatherTarget {
                key,
                instance_id,
                module,
                grants,
                subscription,
            } = target;
            let target_bus = if key.is_host() {
                self.clone()
            } else {
                self.scoped_for_module(
                    &key,
                    Some(instance_id),
                    module.manifest().compiled_asyncapi(),
                    &grants,
                )
            };
            let delivery = Delivery {
                meta: meta.clone(),
                subscription,
                payload: payload.clone(),
            };
            async move {
                let outcome = match dur {
                    Some(limit) => {
                        match tokio::time::timeout(limit, module.deliver(&target_bus, delivery))
                            .await
                        {
                            Ok(res) => res,
                            Err(_) => Err(format!(
                                "gather subscriber `{key}` timed out after {}ms",
                                limit.as_millis()
                            )),
                        }
                    }
                    None => module.deliver(&target_bus, delivery).await,
                };
                ContributionData {
                    source: key,
                    outcome,
                }
            }
        });
        futures::future::join_all(futs).await
    }

    pub(crate) async fn gather_from_chain(
        &self,
        caller: ModuleKey,
        call_chain: Vec<ModuleKey>,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: GatherOptions,
    ) -> Result<Vec<ContributionData>, String> {
        let call_chain = normalize_call_chain(&caller, call_chain);
        let auth = self
            .authorize_and_validate_outbound(super::authz::OutboundCallCtx {
                caller: &caller,
                action: OperationAction::Send,
                mode: OperationMode::Gather,
                channel,
                payload: &payload,
                call_chain: &call_chain,
                timeout: opts.timeout_ms.map(Duration::from_millis),
                from_network: false,
            })
            .await
            .map_err(|err| err.guest_error())?;
        let local_only = self.effective_channel_locality(channel) == ChannelLocality::Local;
        let (want_local, want_remote) = match opts.scope {
            GatherScope::Local => (true, false),
            GatherScope::Central if self.role() == NodeRole::Central => (true, false),
            GatherScope::Central => {
                if local_only {
                    return Err(format!("channel `{channel}` is local-only"));
                }
                (false, true)
            }
            GatherScope::All => (true, self.role() == NodeRole::Peer && !local_only),
        };
        let query_timeout = opts
            .timeout_ms
            .map(|ms| Duration::from_millis(ms.saturating_add(500)))
            .unwrap_or(DEFAULT_RPC_TIMEOUT);
        let remote_peer = if want_remote {
            match self.peer_link().filter(|p| p.is_linked()) {
                Some(peer_link) => Some(peer_link),
                None if !want_local => return Err("peer link is offline".to_string()),
                None => None,
            }
        } else {
            None
        };
        let make_remote_meta = |peer_uid: Option<String>| WireQueryMeta {
            peer_uid,
            caller: Some(caller.as_str().to_string()),
            call_chain: call_chain.iter().map(|k| k.0.clone()).collect(),
            target: None,
            allow_draining: false,
            timeout_ms: opts.timeout_ms,
        };
        let local_meta = || DeliveryMeta {
            channel: channel.to_string(),
            caller: caller.clone(),
            peer: peer.clone(),
            call_chain: call_chain.clone(),
        };
        let mut items = match (want_local, remote_peer) {
            (true, Some(peer_link)) => {
                let rpc = self
                    .rpc_endpoint()
                    .ok_or_else(|| "peer link is offline".to_string())?;
                let remote_meta = make_remote_meta(peer_link.peer_uid().map(str::to_string));
                let (local_items, remote_res) = futures::join!(
                    self.gather_local(local_meta(), payload.clone(), opts.timeout_ms, false),
                    rpc.gather(
                        CENTRAL_NODE_SEG,
                        channel,
                        payload,
                        remote_meta,
                        query_timeout
                    ),
                );
                let mut merged = local_items;
                merged.extend(remote_res.map_err(|err| err.guest_error())?);
                merged
            }
            (true, None) => {
                self.gather_local(local_meta(), payload, opts.timeout_ms, false)
                    .await
            }
            (false, Some(peer_link)) => {
                let rpc = self
                    .rpc_endpoint()
                    .ok_or_else(|| "peer link is offline".to_string())?;
                let remote_meta = make_remote_meta(peer_link.peer_uid().map(str::to_string));
                rpc.gather(
                    CENTRAL_NODE_SEG,
                    channel,
                    payload,
                    remote_meta,
                    query_timeout,
                )
                .await
                .map_err(|err| err.guest_error())?
            }
            (false, None) => Vec::new(),
        };
        if let Some(a) = &auth {
            for item in &mut items {
                if let Ok(bytes) = &item.outcome
                    && let Err(err) = a.reply_validator.validate_bytes(bytes)
                {
                    item.outcome = Err(format!("invalid gather reply on `{channel}`: {err}"));
                }
            }
        }
        items.sort_by(|a, b| a.source.cmp(&b.source));
        items.dedup_by(|a, b| a.source == b.source);
        Ok(items)
    }

    pub(crate) async fn publish_from(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: PublishOptions,
    ) -> Result<(), String> {
        let chain = vec![caller.clone()];
        self.publish_from_chain(caller, chain, peer, channel, payload, opts)
            .await
    }

    pub(crate) async fn publish_from_chain(
        &self,
        caller: ModuleKey,
        call_chain: Vec<ModuleKey>,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: PublishOptions,
    ) -> Result<(), String> {
        let call_chain = normalize_call_chain(&caller, call_chain);
        self.authorize_and_validate_outbound(super::authz::OutboundCallCtx {
            caller: &caller,
            action: OperationAction::Send,
            mode: OperationMode::Publish,
            channel,
            payload: &payload,
            call_chain: &call_chain,
            timeout: None,
            from_network: false,
        })
        .await
        .map_err(|err| err.guest_error())?;
        let locality_rule = self.effective_channel_locality(channel);
        let delivery_meta = DeliveryMeta {
            channel: channel.to_string(),
            caller: caller.clone(),
            peer: peer.clone(),
            call_chain: call_chain.clone(),
        };
        let remote_topic = match opts.target {
            PublishTarget::Local => {
                self.deliver_local_publish(delivery_meta, payload, false);
                return Ok(());
            }
            PublishTarget::Central => {
                if self.role() == NodeRole::Central {
                    self.deliver_local_publish(delivery_meta, payload, false);
                    return Ok(());
                }
                if locality_rule == ChannelLocality::Local {
                    return Err(format!("channel `{channel}` is local-only"));
                }
                if !self.peer_link().is_some_and(|p| p.is_linked()) {
                    return Err("peer link is offline".to_string());
                }
                Some(pub_node_key(CENTRAL_NODE_SEG, channel)?)
            }
            PublishTarget::Peer(target_peer) => {
                if self.role() != NodeRole::Central {
                    return Err("only central nodes can publish directly to a peer".into());
                }
                if matches!(
                    locality_rule,
                    ChannelLocality::Local | ChannelLocality::Central
                ) {
                    return Err(format!("channel `{channel}` cannot be published to a peer"));
                }
                if self.central_link().is_none() {
                    return Err(format!("peer `{target_peer}` is unreachable"));
                }
                Some(pub_node_key(&peer_node_seg(&target_peer), channel)?)
            }
            PublishTarget::Broadcast => {
                self.deliver_local_publish(delivery_meta, payload.clone(), false);
                if locality_rule != ChannelLocality::Local {
                    Some(pub_all_key(channel)?)
                } else {
                    None
                }
            }
        };
        if let Some(topic) = remote_topic
            && let Some(mq) = self.mq_transport()
        {
            let frame = encode_frame(
                &PubFrameHeader {
                    origin_node: self.node_seg().to_string(),
                    meta: WirePubMeta {
                        caller: caller.as_str().to_string(),
                        call_chain: call_chain.into_iter().map(|k| k.0).collect(),
                        peer,
                    },
                },
                &payload,
            )?;
            mq.publish(&topic, frame).await?;
        }
        Ok(())
    }

    /// Awaits completion of all in-flight asynchronous `publish` deliveries.
    pub async fn flush_observers(&self) {
        loop {
            let wait = self.0.observers_drained.notified();
            tokio::pin!(wait);
            wait.as_mut().enable();
            if self.0.observers_in_flight.load(Ordering::Acquire) == 0 {
                return;
            }
            wait.await;
        }
    }

    pub async fn publish(
        &self,
        channel: &str,
        peer: Option<&str>,
        payload: Vec<u8>,
        ordering_key: Option<&str>,
    ) -> Result<(), String> {
        self.publish_from(
            ModuleKey::host("host"),
            peer.map(str::to_string),
            channel,
            payload,
            PublishOptions {
                target: PublishTarget::Broadcast,
                ordering_key: ordering_key.map(str::to_string),
                trace_id: None,
            },
        )
        .await
    }
}
