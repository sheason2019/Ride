//! Unified inbound Zenoh query handler for every node's `ride/v1/q/<node_seg>/**` queryable.

use crate::zenoh_proto::{
    decode_pub_channel, read_attachment, reply_kernel_err, reply_ok_bytes,
    sanitize_remote_call_chain, sanitize_remote_caller, serve_delivery_stream,
};

use super::{Bus, DeliveryMeta, KernelError, ModuleKey, NodeRole, RequestNode, RequestOptions};

pub(super) async fn handle_inbound_node_query(
    bus: Bus,
    prefix: String,
    query: zenoh::query::Query,
) {
    let att = read_attachment(&query);
    let (caller, call_chain, peer_uid, unary_node) = match bus.role() {
        NodeRole::Central => {
            let caller = sanitize_remote_caller(att.caller.clone());
            let chain = sanitize_remote_call_chain(att.call_chain.clone(), &caller);
            (caller, chain, att.peer_uid.clone(), RequestNode::Auto)
        }
        NodeRole::Peer => {
            let caller = ModuleKey::new(att.caller.clone().unwrap_or_else(|| "host/host".into()));
            let mut chain: Vec<ModuleKey> =
                att.call_chain.iter().cloned().map(ModuleKey::new).collect();
            if chain.last() != Some(&caller) {
                chain.push(caller.clone());
            }
            (caller, chain, None, RequestNode::Local)
        }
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
        trace_id: None,
    };
    let meta = DeliveryMeta {
        channel,
        caller,
        peer: peer_uid,
        call_chain,
    };
    if att.stream {
        match bus
            .request_stream_with_chain(meta, payload, opts, true)
            .await
        {
            Ok((responder, stream)) => {
                serve_delivery_stream(&query, &responder, stream).await;
            }
            Err(err) => reply_kernel_err(&query, &err).await,
        }
    } else {
        match bus.request_with_chain(meta, payload, opts, true).await {
            Ok(bytes) => reply_ok_bytes(&query, bytes).await,
            Err(err) => reply_kernel_err(&query, &err).await,
        }
    }
}
