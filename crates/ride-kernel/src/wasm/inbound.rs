//! Unified inbound Zenoh query handler for every node's `ride/v1/q/<node_seg>/**` queryable.

use crate::zenoh_proto::{
    decode_pub_channel, reply_kernel_err, reply_ok_bytes, sanitize_remote_call_chain,
    sanitize_remote_caller_for_role, serve_delivery_stream, try_read_attachment,
};

use super::{Bus, DeliveryMeta, KernelError, ModuleKey, NodeRole, RequestNode, RequestOptions};

pub(super) async fn handle_inbound_node_query(
    bus: Bus,
    prefix: String,
    query: zenoh::query::Query,
) {
    let att = match try_read_attachment(&query) {
        Ok(att) => att,
        Err(err) => {
            reply_kernel_err(&query, &KernelError::invalid(err)).await;
            return;
        }
    };
    let caller = sanitize_remote_caller_for_role(bus.role(), att.caller.clone());
    let call_chain = sanitize_remote_call_chain(att.call_chain.clone(), &caller);
    let (peer_uid, unary_node) = match bus.role() {
        NodeRole::Central => (att.peer_uid.clone(), RequestNode::Auto),
        NodeRole::Peer => (None, RequestNode::Local),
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
