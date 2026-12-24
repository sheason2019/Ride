//! Native Zenoh message bus dispatch (`request`, `request_stream`, `gather`,
//! `publish`) with explicit node routing and Zenoh QoS.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use futures::StreamExt;
use zenoh::query::{ConsolidationMode, QueryTarget};
use zenoh::sample::Locality;

use crate::foundation::{
    KERNEL_CONFIG_CHANGED_CHANNEL, KERNEL_FLUSH_CHANNEL, KERNEL_STATE_CHANGED_CHANNEL,
    KERNEL_STATE_CHANNEL, ModuleAddress,
};
use crate::identity::{
    capability_matches, channel_origin, channel_pattern_matches, is_wildcard_channel,
    parse_interface_target, pattern_specificity_key, provided_interface_matches, same_publisher,
};
use crate::zenoh_proto::{
    CENTRAL_NODE_SEG, DEFAULT_RPC_TIMEOUT, NetworkLink, RemoteQuery, WirePubMeta, WireQueryMeta,
    bus_pub_key, decode_pub_channel, gather_selector, map_congestion, map_priority, node_pub_key,
    node_query_key, peer_node_seg, query_remote_stream, query_remote_unary, read_attachment,
    reply_kernel_err, reply_ok_bytes, sanitize_remote_caller, serve_delivery_stream,
};

use super::{
    Bus, BusModule, ContributionData, Delivery, DeliveryMeta, DeliveryStream, GatherOptions,
    GatherScope, KernelError, LINK_UP_CHANNEL, ModuleKey, NodeRole, PublishOptions, PublishTarget,
    RequestNode, RequestOptions,
};

const LINK_WAIT_TIMEOUT: Duration = Duration::from_secs(15);

type MatchedHandler = (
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
    matches!(
        channel,
        KERNEL_FLUSH_CHANNEL
            | KERNEL_STATE_CHANNEL
            | KERNEL_STATE_CHANGED_CHANNEL
            | KERNEL_CONFIG_CHANGED_CHANNEL
            | LINK_UP_CHANNEL
    )
}

fn owns_origin(module: &dyn BusModule, origin: &str) -> bool {
    let m = module.manifest();
    m.id == origin
        || m.id.starts_with("host/")
        || (m.provides_interface(origin) && same_publisher(&m.id, origin))
}

fn matching_subs(module: &dyn BusModule, channel: &str) -> Vec<String> {
    let mut subs: Vec<String> = module
        .subscriptions()
        .into_iter()
        .filter(|pat| channel_pattern_matches(pat, channel))
        .collect();
    subs.sort_by(|a, b| {
        pattern_specificity_key(a)
            .cmp(&pattern_specificity_key(b))
            .then_with(|| a.cmp(b))
    });
    subs
}

fn pick_request_handler<'a>(
    modules: impl Iterator<
        Item = (
            ModuleKey,
            &'a Arc<dyn BusModule>,
            Option<tokio::sync::watch::Receiver<bool>>,
        ),
    >,
    channel: &str,
    target: Option<&ModuleKey>,
) -> Option<MatchedHandler> {
    let origin = channel_origin(channel);
    let mut candidates = Vec::new();
    for (key, module, retired) in modules {
        if target.is_some_and(|t| t != &key) {
            continue;
        }
        let Some(sub) = matching_subs(module.as_ref(), channel).into_iter().next() else {
            continue;
        };
        let spec = pattern_specificity_key(&sub);
        let is_owner = origin.is_some_and(|orig| owns_origin(module.as_ref(), orig));
        candidates.push((
            is_wildcard_channel(&sub),
            !is_owner,
            spec,
            key,
            Arc::clone(module),
            sub,
            retired,
        ));
    }
    candidates.sort_by(|a, b| (a.0, a.1, a.2, &a.3).cmp(&(b.0, b.1, b.2, &b.3)));
    candidates
        .into_iter()
        .next()
        .map(|(_, _, _, key, module, sub, retired)| (key, module, sub, retired))
}

fn until_retired(
    stream: DeliveryStream,
    retired: Option<tokio::sync::watch::Receiver<bool>>,
) -> DeliveryStream {
    let Some(retired) = retired else {
        return stream;
    };
    futures::stream::unfold(
        (Some(stream), retired),
        |(mut stream_opt, mut retired)| async move {
            if *retired.borrow() {
                return None;
            }
            let stream = stream_opt.as_mut()?;
            tokio::select! {
                _ = retired.changed() => None,
                item = stream.next() => item.map(|chunk| (chunk, (stream_opt, retired))),
            }
        },
    )
    .boxed()
}

fn guard_peer_stream(
    inner: DeliveryStream,
    linked: tokio::sync::watch::Receiver<bool>,
) -> DeliveryStream {
    futures::stream::unfold(Some(inner), move |mut stream_opt| {
        let mut linked = linked.clone();
        async move {
            loop {
                if !*linked.borrow() {
                    return None;
                }
                let stream = stream_opt.as_mut()?;
                tokio::select! {
                    res = linked.changed() => {
                        if res.is_err() || !*linked.borrow() {
                            return None;
                        }
                    }
                    item = stream.next() => {
                        return item.map(|chunk| (chunk, stream_opt));
                    }
                }
            }
        }
    })
    .boxed()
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

impl Bus {
    pub async fn request_from(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: RequestOptions,
    ) -> Result<Vec<u8>, String> {
        self.request_typed(caller, peer, channel, payload, opts, false)
            .await
            .map_err(|err| err.guest_error())
    }

    pub(crate) async fn request_stream_from(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: RequestOptions,
    ) -> Result<DeliveryStream, String> {
        self.request_stream_typed(caller, peer, channel, payload, opts, false)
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
            payload,
            opts,
        })
        .await
    }

    async fn call_central_stream(
        &self,
        caller: &ModuleKey,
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
            payload,
            opts,
        })
        .await?;
        Ok((responder, guard_peer_stream(inner, linked)))
    }

    fn prepare_dispatch(
        &self,
        caller: &ModuleKey,
        channel: &str,
        opts: &RequestOptions,
        from_network: bool,
        cap_kind: &str,
    ) -> Result<DispatchTarget, KernelError> {
        if !caller.is_host()
            && !from_network
            && let Some(target) = opts.target.as_ref()
        {
            self.authorize_targeted_call(caller, target, cap_kind)?;
        }
        let can_forward_central = match &opts.node {
            RequestNode::Peer(target_peer) if !from_network => {
                if self.role() != NodeRole::Central {
                    return Err(KernelError::invalid(
                        "only central nodes can target a specific peer",
                    ));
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
                if is_local_only_channel(channel) {
                    return Err(KernelError::invalid(format!(
                        "channel `{channel}` is local-only"
                    )));
                }
                return Ok(DispatchTarget::RemoteCentral);
            }
            node => {
                matches!(node, RequestNode::Auto)
                    && self.role() == NodeRole::Peer
                    && !from_network
                    && !is_local_only_channel(channel)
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
        let effective_target = match opts.target.as_ref() {
            Some(target) => match parse_interface_target(target.as_str()) {
                Some(iface) => match self.resolve_interface_provider(iface) {
                    Ok(key) => Some((key, true)),
                    Err(KernelError::NotFound(_)) => return Ok(None),
                    Err(err) => return Err(err),
                },
                None => Some((target.clone(), false)),
            },
            None => None,
        };
        let target_ref = effective_target.as_ref().map(|(k, _)| k);
        let found = {
            let table = self.0.table.read().expect("orchestrator lock");
            pick_request_handler(
                table
                    .modules
                    .iter()
                    .map(|e| (e.key.clone(), &e.module, Some(e.retired.subscribe()))),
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
                    .map(|e| (ModuleKey::new(e.module.manifest().id), &e.module, None)),
                channel,
                target_ref,
            )
        });
        if found.is_none()
            && let Some((target_key, _)) = effective_target
            && self.is_mounted(target_key.as_str())
        {
            return Err(KernelError::not_found(format!("{target_key} ({channel})")));
        }
        Ok(found)
    }

    fn authorize_targeted_call(
        &self,
        caller: &ModuleKey,
        target: &ModuleKey,
        kind: &str,
    ) -> Result<(), KernelError> {
        let caller_addr = ModuleAddress::new(caller.as_str());
        let target_addr = ModuleAddress::new(target.as_str());
        let caps = self.module_capabilities(caller).unwrap_or_default();
        let target_iface = parse_interface_target(target.as_str());
        let target_provides = self
            .0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|m| {
                m.key == *target
                    || target_iface.is_some_and(|iface| {
                        provided_interface_matches(&m.manifest.provides, iface)
                    })
            })
            .map(|m| m.manifest.provides.clone())
            .unwrap_or_default();
        if !capability_matches(&caps, &caller_addr, &target_addr, &target_provides, kind) {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` lacks `{kind}:{target}` capability"
            )));
        }
        Ok(())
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
        match self.prepare_dispatch(&caller, channel, &opts, from_network, "rpc")? {
            DispatchTarget::RemotePeer {
                central,
                key_expr,
                opts: inner_opts,
            } => {
                query_remote_unary(RemoteQuery {
                    session: &central
                        .session()
                        .ok_or_else(|| KernelError::Unavailable("central session closed".into()))?,
                    peer_uid: None,
                    key_expr: &key_expr,
                    caller: &caller,
                    payload: &payload,
                    opts: &inner_opts,
                })
                .await
            }
            DispatchTarget::RemoteCentral => {
                self.call_central_unary(&caller, channel, &payload, &opts)
                    .await
            }
            DispatchTarget::Local((key, module, subscription, _retired)) => {
                let delivery = Delivery {
                    meta: DeliveryMeta {
                        channel: channel.to_string(),
                        caller,
                        peer,
                    },
                    subscription,
                    payload,
                };
                let target_bus = if key.is_host() {
                    self.clone()
                } else {
                    self.scoped_for_module(&key, &module.manifest().capabilities)
                };
                let call = module.deliver_kernel(&target_bus, delivery);
                match opts.timeout_ms.map(Duration::from_millis) {
                    Some(dur) => tokio::time::timeout(dur, call).await.map_err(|_| {
                        KernelError::Timeout(format!(
                            "request to `{channel}` timed out after {}ms",
                            dur.as_millis()
                        ))
                    })?,
                    None => call.await,
                }
            }
        }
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
        match self.prepare_dispatch(&caller, channel, &opts, from_network, "stream")? {
            DispatchTarget::RemotePeer {
                central,
                key_expr,
                opts: inner_opts,
            } => {
                query_remote_stream(RemoteQuery {
                    session: &central
                        .session()
                        .ok_or_else(|| KernelError::Unavailable("central session closed".into()))?,
                    peer_uid: None,
                    key_expr: &key_expr,
                    caller: &caller,
                    payload: &payload,
                    opts: &inner_opts,
                })
                .await
            }
            DispatchTarget::RemoteCentral => {
                self.call_central_stream(&caller, channel, &payload, &opts)
                    .await
            }
            DispatchTarget::Local((key, module, subscription, retired)) => {
                let delivery = Delivery {
                    meta: DeliveryMeta {
                        channel: channel.to_string(),
                        caller,
                        peer,
                    },
                    subscription,
                    payload,
                };
                let target_bus = if key.is_host() {
                    self.clone()
                } else {
                    self.scoped_for_module(&key, &module.manifest().capabilities)
                };
                let open = module.deliver_stream(&target_bus, delivery);
                let stream = match opts.timeout_ms.map(Duration::from_millis) {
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

    pub(crate) async fn gather_from(
        &self,
        caller: ModuleKey,
        peer: Option<String>,
        channel: &str,
        payload: Vec<u8>,
        opts: GatherOptions,
    ) -> Result<Vec<ContributionData>, String> {
        let (session, node_seg) = self.session_and_node();
        let query_timeout = opts
            .timeout_ms
            .map(|ms| Duration::from_millis(ms.saturating_add(500)))
            .unwrap_or(DEFAULT_RPC_TIMEOUT);
        let (want_local, want_remote) = match opts.scope {
            GatherScope::Local => (true, false),
            GatherScope::Central if self.role() == NodeRole::Central => (true, false),
            GatherScope::Central => {
                if is_local_only_channel(channel) {
                    return Err(format!("channel `{channel}` is local-only"));
                }
                (false, true)
            }
            GatherScope::All => (
                true,
                self.role() == NodeRole::Peer && !is_local_only_channel(channel),
            ),
        };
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
                    timeout_ms: opts.timeout_ms,
                    local: true,
                    ..Default::default()
                })
                .map_err(|err| err.to_string())?;
                let remote_sel = gather_selector(CENTRAL_NODE_SEG, channel)?;
                let remote_att = serde_json::to_vec(&WireQueryMeta {
                    peer_uid: zpeer.peer_uid().map(str::to_string),
                    caller: Some(caller.as_str().to_string()),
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
                    if is_local_only_channel(channel) {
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
                if !is_local_only_channel(channel) {
                    (key, Locality::Any, false)
                } else {
                    (key, Locality::SessionLocal, true)
                }
            }
        };
        let meta = WirePubMeta {
            caller: caller.as_str().to_string(),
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

/// Unified inbound handler for every node's `ride/v1/q/<node_seg>/**` queryable.
pub(super) async fn handle_inbound_node_query(
    bus: Bus,
    prefix: String,
    query: zenoh::query::Query,
) {
    let att = read_attachment(&query);
    let (caller, peer_uid, unary_node) = match bus.role() {
        NodeRole::Central => (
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
    let channel = match decode_pub_channel(&prefix, key_expr) {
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
