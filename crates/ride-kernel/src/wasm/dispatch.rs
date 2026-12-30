//! Point-to-point message bus dispatch (`request`, `request_stream`) combining
//! in-memory local routing with backend-agnostic cross-node MQ RPC.

use std::sync::Arc;
use std::time::Duration;

use crate::asyncapi::{ChannelLocality, OperationAction, OperationMode};
use crate::identity::{channel_pattern_matches, is_wildcard_channel, pattern_specificity_key};
use crate::mq::MqLink;
use crate::mq::protocol::{CENTRAL_NODE_SEG, DEFAULT_RPC_TIMEOUT, WireQueryMeta, peer_node_seg};
use crate::mq::rpc_layer::MqRpcEndpoint;

use super::authz::check_call_chain_depth;
use super::{
    Bus, BusModule, Delivery, DeliveryMeta, DeliveryStream, KernelError, ModuleKey, NodeRole,
    RequestNode, RequestOptions, guard_peer_stream, until_retired,
};

const LINK_WAIT_TIMEOUT: Duration = Duration::from_secs(15);

type MatchedHandler = (
    u64,
    ModuleKey,
    Arc<dyn BusModule>,
    String,
    Option<tokio::sync::watch::Receiver<bool>>,
);

enum DispatchTarget {
    RemotePeer {
        target_node_seg: String,
        opts: RequestOptions,
    },
    RemoteCentral,
    Local(MatchedHandler),
}

fn matching_subs(module: &dyn BusModule, channel: &str) -> Vec<String> {
    let mut matched: Vec<String> = module
        .subscriptions()
        .into_iter()
        .filter(|pat| channel_pattern_matches(pat, channel))
        .collect();
    matched.sort_by(|a, b| (pattern_specificity_key(a), a).cmp(&(pattern_specificity_key(b), b)));
    matched
}

fn pick_request_handler<'a>(
    modules: impl Iterator<
        Item = (
            u64,
            ModuleKey,
            &'a Arc<dyn BusModule>,
            Option<tokio::sync::watch::Receiver<bool>>,
        ),
    >,
    channel: &str,
    target: Option<&ModuleKey>,
) -> Option<MatchedHandler> {
    let mut candidates = Vec::new();
    for (instance_id, key, module, retired) in modules {
        if target.is_some_and(|t| t != &key) {
            continue;
        }
        let Some(sub) = matching_subs(module.as_ref(), channel).into_iter().next() else {
            continue;
        };
        let is_auth = key.is_host()
            || module
                .manifest()
                .compiled_asyncapi()
                .is_some_and(|s| s.find_authority(channel).is_some());
        let spec = pattern_specificity_key(&sub);
        candidates.push((
            !is_auth,
            is_wildcard_channel(&sub),
            spec,
            key,
            instance_id,
            Arc::clone(module),
            sub,
            retired,
        ));
    }
    candidates.sort_by(|a, b| (a.0, a.1, a.2, &a.3).cmp(&(b.0, b.1, b.2, &b.3)));
    candidates
        .into_iter()
        .next()
        .map(|(_, _, _, key, instance_id, module, sub, retired)| {
            (instance_id, key, module, sub, retired)
        })
}

fn delivery_meta(
    channel: &str,
    caller: ModuleKey,
    peer: Option<String>,
    call_chain: Vec<ModuleKey>,
) -> DeliveryMeta {
    DeliveryMeta {
        channel: channel.to_string(),
        caller,
        peer,
        call_chain,
    }
}

pub(super) fn normalize_call_chain(
    caller: &ModuleKey,
    mut chain: Vec<ModuleKey>,
) -> Vec<ModuleKey> {
    if chain.last() != Some(caller) {
        chain.push(caller.clone());
    }
    chain
}

fn build_query_meta(
    peer_uid: Option<String>,
    caller: &ModuleKey,
    call_chain: &[ModuleKey],
    opts: &RequestOptions,
) -> (WireQueryMeta, Duration) {
    let meta = WireQueryMeta {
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
    (meta, timeout)
}

impl Bus {
    pub async fn request_from(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: RequestOptions,
    ) -> Result<Vec<u8>, String> {
        self.request_with_chain(
            delivery_meta(channel, caller, peer, Vec::new()),
            payload,
            opts,
            false,
        )
        .await
        .map_err(|err| err.guest_error())
    }

    pub(crate) async fn request_from_chain(
        &self,
        caller: ModuleKey,
        call_chain: Vec<ModuleKey>,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: RequestOptions,
    ) -> Result<Vec<u8>, String> {
        self.request_with_chain(
            delivery_meta(channel, caller, peer, call_chain),
            payload,
            opts,
            false,
        )
        .await
        .map_err(|err| err.guest_error())
    }

    pub(crate) async fn request_stream_from_chain(
        &self,
        caller: ModuleKey,
        call_chain: Vec<ModuleKey>,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: RequestOptions,
    ) -> Result<DeliveryStream, String> {
        self.request_stream_with_chain(
            delivery_meta(channel, caller, peer, call_chain),
            payload,
            opts,
            false,
        )
        .await
        .map(|(_, stream)| stream)
        .map_err(|err| err.guest_error())
    }

    async fn prepare_central_remote(
        &self,
        channel: &str,
        opts: &RequestOptions,
    ) -> Result<
        (
            Arc<MqRpcEndpoint>,
            String,
            tokio::sync::watch::Receiver<bool>,
        ),
        KernelError,
    > {
        let Some(peer_link) = self.peer_link() else {
            return Err(missing_handler_error(opts.target.as_ref(), channel));
        };
        peer_link.wait_linked(LINK_WAIT_TIMEOUT).await?;
        let rpc = self
            .rpc_endpoint()
            .ok_or_else(|| KernelError::Unavailable("peer link is offline".into()))?;
        Ok((
            rpc,
            peer_link.peer_uid().unwrap_or_default().to_string(),
            peer_link.linked_watch().expect("peer link provides watch"),
        ))
    }

    async fn call_central_unary(
        &self,
        caller: &ModuleKey,
        call_chain: &[ModuleKey],
        channel: &str,
        payload: Vec<u8>,
        opts: &RequestOptions,
    ) -> Result<Vec<u8>, KernelError> {
        let (rpc, peer_uid, _) = self.prepare_central_remote(channel, opts).await?;
        let (meta, timeout) = build_query_meta(Some(peer_uid), caller, call_chain, opts);
        rpc.request_unary(CENTRAL_NODE_SEG, channel, payload, meta, timeout)
            .await
    }

    async fn call_central_stream(
        &self,
        caller: &ModuleKey,
        call_chain: &[ModuleKey],
        channel: &str,
        payload: Vec<u8>,
        opts: &RequestOptions,
    ) -> Result<(ModuleKey, DeliveryStream), KernelError> {
        let (rpc, peer_uid, linked) = self.prepare_central_remote(channel, opts).await?;
        let (meta, timeout) = build_query_meta(Some(peer_uid), caller, call_chain, opts);
        let (responder, inner) = rpc
            .request_stream(CENTRAL_NODE_SEG, channel, payload, meta, timeout)
            .await?;
        Ok((responder, guard_peer_stream(inner, linked)))
    }

    fn prepare_dispatch(
        &self,
        channel: &str,
        opts: &RequestOptions,
        from_network: bool,
    ) -> Result<DispatchTarget, KernelError> {
        let can_forward_central = match &opts.node {
            RequestNode::Peer(target_peer) if !from_network => {
                if self.role() != NodeRole::Central {
                    return Err(KernelError::invalid(
                        "only central nodes can target a specific peer",
                    ));
                }
                let locality = self.effective_channel_locality(channel);
                if matches!(locality, ChannelLocality::Local | ChannelLocality::Central) {
                    return Err(KernelError::Forbidden(format!(
                        "channel `{channel}` cannot be dispatched to a peer node"
                    )));
                }
                let _: Arc<dyn MqLink> = self.central_link().ok_or_else(|| {
                    KernelError::Unavailable(format!("peer `{target_peer}` is unreachable"))
                })?;
                return Ok(DispatchTarget::RemotePeer {
                    target_node_seg: peer_node_seg(target_peer),
                    opts: RequestOptions {
                        node: RequestNode::Local,
                        ..opts.clone()
                    },
                });
            }
            RequestNode::Central if !from_network && self.role() == NodeRole::Peer => {
                if self.effective_channel_locality(channel) == ChannelLocality::Local {
                    return Err(KernelError::Forbidden(format!(
                        "channel `{channel}` is local-only"
                    )));
                }
                return Ok(DispatchTarget::RemoteCentral);
            }
            node => {
                matches!(node, RequestNode::Auto)
                    && self.role() == NodeRole::Peer
                    && !from_network
                    && self.effective_channel_locality(channel) != ChannelLocality::Local
            }
        };
        match self.pick_local_handler(channel, opts)? {
            Some(matched) => Ok(DispatchTarget::Local(matched)),
            None if can_forward_central => Ok(DispatchTarget::RemoteCentral),
            None => Err(missing_handler_error(opts.target.as_ref(), channel)),
        }
    }

    fn pick_local_handler(
        &self,
        channel: &str,
        opts: &RequestOptions,
    ) -> Result<Option<MatchedHandler>, KernelError> {
        let target_ref = opts.target.as_ref();
        let found = {
            let table = self.0.table.read().expect("orchestrator lock");
            pick_request_handler(
                table.modules.iter().map(|e| {
                    (
                        e.instance_id,
                        e.key.clone(),
                        &e.module,
                        Some(e.retired.subscribe()),
                    )
                }),
                channel,
                target_ref,
            )
        }
        .or_else(|| {
            if !opts.allow_draining {
                return None;
            }
            let draining = self.0.draining.lock().unwrap_or_else(|e| e.into_inner());
            pick_request_handler(
                draining
                    .iter()
                    .map(|e| (0, ModuleKey::new(e.module.manifest().id), &e.module, None)),
                channel,
                target_ref,
            )
        });
        if found.is_none()
            && let Some(target_key) = target_ref
            && self.is_mounted(target_key.as_str())
        {
            return Err(KernelError::not_found(format!("{target_key} ({channel})")));
        }
        Ok(found)
    }

    pub async fn request_typed(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: RequestOptions,
        from_network: bool,
    ) -> Result<Vec<u8>, KernelError> {
        self.request_with_chain(
            delivery_meta(channel, caller, peer, Vec::new()),
            payload,
            opts,
            from_network,
        )
        .await
    }

    pub(crate) async fn request_with_chain(
        &self,
        mut meta: DeliveryMeta,
        payload: Vec<u8>,
        opts: RequestOptions,
        from_network: bool,
    ) -> Result<Vec<u8>, KernelError> {
        meta.call_chain = normalize_call_chain(&meta.caller, meta.call_chain);
        check_call_chain_depth(&meta.call_chain)?;
        if !from_network {
            self.validate_local_caller_outbound(
                &meta.caller,
                OperationAction::Send,
                OperationMode::Request,
                &meta.channel,
                &payload,
            )?;
        }
        let timeout = opts.timeout_ms.map(Duration::from_millis);
        match self.prepare_dispatch(&meta.channel, &opts, from_network)? {
            DispatchTarget::RemotePeer {
                target_node_seg,
                opts: inner_opts,
            } => {
                let auth = self
                    .authorize_and_validate_outbound(super::authz::OutboundCallCtx {
                        caller: &meta.caller,
                        action: OperationAction::Send,
                        mode: OperationMode::Request,
                        channel: &meta.channel,
                        payload: &payload,
                        call_chain: &meta.call_chain,
                        timeout,
                        from_network,
                    })
                    .await?;
                let rpc = self
                    .rpc_endpoint()
                    .ok_or_else(|| KernelError::Unavailable("central session closed".into()))?;
                let (qmeta, qtimeout) =
                    build_query_meta(None, &meta.caller, &meta.call_chain, &inner_opts);
                let reply = rpc
                    .request_unary(&target_node_seg, &meta.channel, payload, qmeta, qtimeout)
                    .await?;
                Bus::validate_reply_payload(&auth, &meta.channel, &reply)?;
                Ok(reply)
            }
            DispatchTarget::RemoteCentral => {
                let auth = self
                    .authorize_and_validate_outbound(super::authz::OutboundCallCtx {
                        caller: &meta.caller,
                        action: OperationAction::Send,
                        mode: OperationMode::Request,
                        channel: &meta.channel,
                        payload: &payload,
                        call_chain: &meta.call_chain,
                        timeout,
                        from_network,
                    })
                    .await?;
                let reply = self
                    .call_central_unary(
                        &meta.caller,
                        &meta.call_chain,
                        &meta.channel,
                        payload,
                        &opts,
                    )
                    .await?;
                Bus::validate_reply_payload(&auth, &meta.channel, &reply)?;
                Ok(reply)
            }
            DispatchTarget::Local((instance_id, key, module, subscription, _retired)) => {
                let (channel, delivery, target_bus, auth) = self
                    .prepare_local_delivery(
                        (instance_id, &key, &module),
                        Delivery {
                            meta,
                            subscription,
                            payload,
                        },
                        OperationMode::Request,
                        timeout,
                        from_network,
                    )
                    .await?;
                let call = module.deliver_kernel(&target_bus, delivery);
                let reply = match timeout {
                    Some(dur) => tokio::time::timeout(dur, call).await.map_err(|_| {
                        KernelError::Timeout(format!(
                            "request to `{channel}` timed out after {}ms",
                            dur.as_millis()
                        ))
                    })?,
                    None => call.await,
                }?;
                Bus::validate_reply_payload(&auth, &channel, &reply)?;
                Ok(reply)
            }
        }
    }

    async fn prepare_local_delivery(
        &self,
        (instance_id, key, module): (u64, &ModuleKey, &Arc<dyn BusModule>),
        delivery: Delivery,
        mode: OperationMode,
        timeout: Option<Duration>,
        from_network: bool,
    ) -> Result<
        (
            String,
            Delivery,
            Bus,
            Option<super::authz::ChannelAuthority>,
        ),
        KernelError,
    > {
        let auth = self
            .authorize_and_validate_outbound(super::authz::OutboundCallCtx {
                caller: &delivery.meta.caller,
                action: OperationAction::Send,
                mode,
                channel: &delivery.meta.channel,
                payload: &delivery.payload,
                call_chain: &delivery.meta.call_chain,
                timeout,
                from_network,
            })
            .await?;
        let channel = delivery.meta.channel.clone();
        let target_bus = if key.is_host() {
            self.clone()
        } else {
            self.scoped_for_module(
                key,
                (instance_id > 0).then_some(instance_id),
                module.manifest().compiled_asyncapi(),
                &module.grants(),
            )
        };
        Ok((channel, delivery, target_bus, auth))
    }

    pub async fn request_stream_typed(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: RequestOptions,
        from_network: bool,
    ) -> Result<(ModuleKey, DeliveryStream), KernelError> {
        self.request_stream_with_chain(
            delivery_meta(channel, caller, peer, Vec::new()),
            payload,
            opts,
            from_network,
        )
        .await
    }

    pub(crate) async fn request_stream_with_chain(
        &self,
        mut meta: DeliveryMeta,
        payload: Vec<u8>,
        opts: RequestOptions,
        from_network: bool,
    ) -> Result<(ModuleKey, DeliveryStream), KernelError> {
        meta.call_chain = normalize_call_chain(&meta.caller, meta.call_chain);
        check_call_chain_depth(&meta.call_chain)?;
        if !from_network {
            self.validate_local_caller_outbound(
                &meta.caller,
                OperationAction::Send,
                OperationMode::RequestStream,
                &meta.channel,
                &payload,
            )?;
        }
        let timeout = opts.timeout_ms.map(Duration::from_millis);
        match self.prepare_dispatch(&meta.channel, &opts, from_network)? {
            DispatchTarget::RemotePeer {
                target_node_seg,
                opts: inner_opts,
            } => {
                self.authorize_and_validate_outbound(super::authz::OutboundCallCtx {
                    caller: &meta.caller,
                    action: OperationAction::Send,
                    mode: OperationMode::RequestStream,
                    channel: &meta.channel,
                    payload: &payload,
                    call_chain: &meta.call_chain,
                    timeout,
                    from_network,
                })
                .await?;
                let rpc = self
                    .rpc_endpoint()
                    .ok_or_else(|| KernelError::Unavailable("central session closed".into()))?;
                let (qmeta, qtimeout) =
                    build_query_meta(None, &meta.caller, &meta.call_chain, &inner_opts);
                rpc.request_stream(&target_node_seg, &meta.channel, payload, qmeta, qtimeout)
                    .await
            }
            DispatchTarget::RemoteCentral => {
                self.authorize_and_validate_outbound(super::authz::OutboundCallCtx {
                    caller: &meta.caller,
                    action: OperationAction::Send,
                    mode: OperationMode::RequestStream,
                    channel: &meta.channel,
                    payload: &payload,
                    call_chain: &meta.call_chain,
                    timeout,
                    from_network,
                })
                .await?;
                self.call_central_stream(
                    &meta.caller,
                    &meta.call_chain,
                    &meta.channel,
                    payload,
                    &opts,
                )
                .await
            }
            DispatchTarget::Local((instance_id, key, module, subscription, retired)) => {
                let (channel, delivery, target_bus, _auth) = self
                    .prepare_local_delivery(
                        (instance_id, &key, &module),
                        Delivery {
                            meta,
                            subscription,
                            payload,
                        },
                        OperationMode::RequestStream,
                        timeout,
                        from_network,
                    )
                    .await?;
                let open = module.deliver_stream(&target_bus, delivery);
                let stream = match timeout {
                    Some(dur) => tokio::time::timeout(dur, open)
                        .await
                        .map_err(|_| {
                            KernelError::Timeout(format!(
                                "stream request to `{channel}` timed out opening after {}ms",
                                dur.as_millis()
                            ))
                        })?
                        .map_err(KernelError::Refused)?,
                    None => open.await.map_err(KernelError::Refused)?,
                };
                Ok((key, until_retired(stream, retired)))
            }
        }
    }
}

fn missing_handler_error(target: Option<&ModuleKey>, channel: &str) -> KernelError {
    match target {
        Some(target) => KernelError::not_found(format!(
            "target module `{target}` does not listen on `{channel}`"
        )),
        None => KernelError::not_found(format!("no listener subscribes to channel `{channel}`")),
    }
}
