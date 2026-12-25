//! Native Zenoh message bus dispatch (`request`, `request_stream`, `gather`,
//! `publish`) with explicit node routing and Zenoh QoS.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use zenoh::query::{ConsolidationMode, QueryTarget};
use zenoh::sample::Locality;

use crate::asyncapi::kernel_spec::is_local_only_builtin;
use crate::asyncapi::{ChannelLocality, OperationAction, OperationMode};
use crate::identity::{channel_pattern_matches, is_wildcard_channel, pattern_specificity_key};
use crate::zenoh_proto::{
    CENTRAL_NODE_SEG, DEFAULT_RPC_TIMEOUT, NetworkLink, RemoteQuery, WirePubMeta, WireQueryMeta,
    bus_pub_key, gather_selector, map_congestion, map_priority, node_pub_key, node_query_key,
    peer_node_seg, query_remote_stream, query_remote_unary,
};

use super::{
    Bus, BusModule, ContributionData, Delivery, DeliveryMeta, DeliveryStream, GatherOptions,
    GatherScope, KernelError, ModuleKey, NodeRole, PublishOptions, PublishTarget, RequestNode,
    RequestOptions, guard_peer_stream, until_retired,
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
        central: Arc<dyn NetworkLink>,
        key_expr: String,
        opts: RequestOptions,
    },
    RemoteCentral,
    Local(MatchedHandler),
}

pub(super) fn is_local_only_channel(channel: &str) -> bool {
    is_local_only_builtin(channel)
}

use super::authz::check_call_chain_depth;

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

async fn collect_gather(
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

fn normalize_call_chain(caller: &ModuleKey, mut chain: Vec<ModuleKey>) -> Vec<ModuleKey> {
    if chain.last() != Some(caller) {
        chain.push(caller.clone());
    }
    chain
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
            zenoh::Session,
            String,
            String,
            tokio::sync::watch::Receiver<bool>,
        ),
        KernelError,
    > {
        let Some(zpeer) = self.peer_link() else {
            return Err(missing_handler_error(opts.target.as_ref(), channel));
        };
        zpeer.wait_linked(LINK_WAIT_TIMEOUT).await?;
        let session = zpeer
            .session()
            .ok_or_else(|| KernelError::Unavailable("peer link is offline".into()))?;
        let key_expr = node_query_key(CENTRAL_NODE_SEG, channel).map_err(KernelError::invalid)?;
        Ok((
            session,
            zpeer.peer_uid().unwrap_or_default().to_string(),
            key_expr,
            zpeer.linked_watch().expect("peer link provides watch"),
        ))
    }

    async fn call_central_unary(
        &self,
        caller: &ModuleKey,
        call_chain: &[ModuleKey],
        channel: &str,
        payload: &[u8],
        opts: &RequestOptions,
    ) -> Result<Vec<u8>, KernelError> {
        let (session, peer_uid, key_expr, _) = self.prepare_central_remote(channel, opts).await?;
        query_remote_unary(RemoteQuery {
            session: &session,
            peer_uid: Some(peer_uid),
            key_expr: &key_expr,
            caller,
            call_chain,
            payload,
            opts,
        })
        .await
    }

    async fn call_central_stream(
        &self,
        caller: &ModuleKey,
        call_chain: &[ModuleKey],
        channel: &str,
        payload: &[u8],
        opts: &RequestOptions,
    ) -> Result<(ModuleKey, DeliveryStream), KernelError> {
        let (session, peer_uid, key_expr, linked) =
            self.prepare_central_remote(channel, opts).await?;
        let (responder, inner) = query_remote_stream(RemoteQuery {
            session: &session,
            peer_uid: Some(peer_uid),
            key_expr: &key_expr,
            caller,
            call_chain,
            payload,
            opts,
        })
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
                let central = self.central_link().ok_or_else(|| {
                    KernelError::Unavailable(format!("peer `{target_peer}` is unreachable"))
                })?;
                let key_expr = node_query_key(&peer_node_seg(target_peer), channel)
                    .map_err(KernelError::invalid)?;
                return Ok(DispatchTarget::RemotePeer {
                    central,
                    key_expr,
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
                central,
                key_expr,
                opts: inner_opts,
            } => {
                self.authorize_and_validate_outbound(super::authz::OutboundCallCtx {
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
                query_remote_unary(RemoteQuery {
                    session: &central
                        .session()
                        .ok_or_else(|| KernelError::Unavailable("central session closed".into()))?,
                    peer_uid: None,
                    key_expr: &key_expr,
                    caller: &meta.caller,
                    call_chain: &meta.call_chain,
                    payload: &payload,
                    opts: &inner_opts,
                })
                .await
            }
            DispatchTarget::RemoteCentral => {
                self.authorize_and_validate_outbound(super::authz::OutboundCallCtx {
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
                self.call_central_unary(
                    &meta.caller,
                    &meta.call_chain,
                    &meta.channel,
                    &payload,
                    &opts,
                )
                .await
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
                if let Some(auth) = auth {
                    auth.reply_validator.validate_bytes(&reply).map_err(|err| {
                        KernelError::invalid(format!("invalid reply payload on `{channel}`: {err}"))
                    })?;
                }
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
                central,
                key_expr,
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
                query_remote_stream(RemoteQuery {
                    session: &central
                        .session()
                        .ok_or_else(|| KernelError::Unavailable("central session closed".into()))?,
                    peer_uid: None,
                    key_expr: &key_expr,
                    caller: &meta.caller,
                    call_chain: &meta.call_chain,
                    payload: &payload,
                    opts: &inner_opts,
                })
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
                    &payload,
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

    pub async fn gather(
        &self,
        channel: &str,
        payload: Vec<u8>,
        opts: GatherOptions,
    ) -> Result<Vec<ContributionData>, String> {
        self.gather_from(ModuleKey::host("host"), None, channel, payload, opts)
            .await
    }

    pub(crate) async fn gather_from(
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
        self.authorize_and_validate_outbound(super::authz::OutboundCallCtx {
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
        let call_chain_raw: Vec<String> = call_chain.iter().map(|k| k.0.clone()).collect();
        let (session, node_seg) = self.session_and_node();
        let query_timeout = opts
            .timeout_ms
            .map(|ms| Duration::from_millis(ms.saturating_add(500)))
            .unwrap_or(DEFAULT_RPC_TIMEOUT);
        let remote_peer = if want_remote {
            match self.peer_link().filter(|p| p.is_linked()) {
                Some(zpeer) => Some(zpeer),
                None if !want_local => return Err("peer link is offline".to_string()),
                None => None,
            }
        } else {
            None
        };
        let mut items = match (want_local, remote_peer) {
            (true, Some(zpeer)) => {
                let selector = gather_selector(node_seg, channel)?;
                let local_att = serde_json::to_vec(&WireQueryMeta {
                    peer_uid: peer,
                    caller: Some(caller.as_str().to_string()),
                    call_chain: call_chain_raw.clone(),
                    timeout_ms: opts.timeout_ms,
                    local: true,
                    ..Default::default()
                })
                .map_err(|err| err.to_string())?;
                let remote_sel = gather_selector(CENTRAL_NODE_SEG, channel)?;
                let remote_att = serde_json::to_vec(&WireQueryMeta {
                    peer_uid: zpeer.peer_uid().map(str::to_string),
                    caller: Some(caller.as_str().to_string()),
                    call_chain: call_chain_raw,
                    timeout_ms: opts.timeout_ms,
                    local: false,
                    ..Default::default()
                })
                .map_err(|err| err.to_string())?;
                let (local_res, remote_res) = futures::join!(
                    collect_gather(
                        session,
                        &selector,
                        Locality::SessionLocal,
                        query_timeout,
                        local_att,
                        payload.clone(),
                    ),
                    collect_gather(
                        session,
                        &remote_sel,
                        Locality::Remote,
                        query_timeout,
                        remote_att,
                        payload,
                    ),
                );
                let mut merged = local_res?;
                merged.extend(remote_res?);
                merged
            }
            (true, None) => {
                let selector = gather_selector(node_seg, channel)?;
                let local_att = serde_json::to_vec(&WireQueryMeta {
                    peer_uid: peer,
                    caller: Some(caller.as_str().to_string()),
                    call_chain: call_chain_raw,
                    timeout_ms: opts.timeout_ms,
                    local: true,
                    ..Default::default()
                })
                .map_err(|err| err.to_string())?;
                collect_gather(
                    session,
                    &selector,
                    Locality::SessionLocal,
                    query_timeout,
                    local_att,
                    payload,
                )
                .await?
            }
            (false, Some(zpeer)) => {
                let remote_sel = gather_selector(CENTRAL_NODE_SEG, channel)?;
                let remote_att = serde_json::to_vec(&WireQueryMeta {
                    peer_uid: zpeer.peer_uid().map(str::to_string),
                    caller: Some(caller.as_str().to_string()),
                    call_chain: call_chain_raw,
                    timeout_ms: opts.timeout_ms,
                    local: false,
                    ..Default::default()
                })
                .map_err(|err| err.to_string())?;
                collect_gather(
                    session,
                    &remote_sel,
                    Locality::Remote,
                    query_timeout,
                    remote_att,
                    payload,
                )
                .await?
            }
            (false, None) => Vec::new(),
        };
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
        let (session, node_seg) = self.session_and_node();
        let (key_expr, locality, is_local) = match opts.target {
            PublishTarget::Local => (
                node_pub_key(node_seg, channel)?,
                Locality::SessionLocal,
                true,
            ),
            PublishTarget::Central => {
                if self.role() == NodeRole::Central {
                    (
                        node_pub_key(CENTRAL_NODE_SEG, channel)?,
                        Locality::SessionLocal,
                        true,
                    )
                } else {
                    if locality_rule == ChannelLocality::Local {
                        return Err(format!("channel `{channel}` is local-only"));
                    }
                    if !self.peer_link().is_some_and(|p| p.is_linked()) {
                        return Err("peer link is offline".to_string());
                    }
                    (
                        node_pub_key(CENTRAL_NODE_SEG, channel)?,
                        Locality::Remote,
                        false,
                    )
                }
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
                (
                    node_pub_key(&peer_node_seg(&target_peer), channel)?,
                    Locality::Remote,
                    false,
                )
            }
            PublishTarget::Broadcast => {
                let key = bus_pub_key(channel)?;
                if locality_rule != ChannelLocality::Local {
                    (key, Locality::Any, false)
                } else {
                    (key, Locality::SessionLocal, true)
                }
            }
        };
        let meta = WirePubMeta {
            caller: caller.as_str().to_string(),
            call_chain: call_chain.into_iter().map(|k| k.0).collect(),
            peer,
            local: is_local,
        };
        let meta_bytes = serde_json::to_vec(&meta).map_err(|err| err.to_string())?;
        session
            .put(&key_expr, payload)
            .attachment(meta_bytes)
            .allowed_destination(locality)
            .congestion_control(map_congestion(opts.congestion))
            .priority(map_priority(opts.priority))
            .express(opts.express)
            .await
            .map_err(|err| err.to_string())
    }

    /// Awaits completion of all in-flight asynchronous `publish` deliveries.
    pub async fn flush_observers(&self) {
        loop {
            let wait = self.0.observers_drained.notified();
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
                ..PublishOptions::default()
            },
        )
        .await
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
