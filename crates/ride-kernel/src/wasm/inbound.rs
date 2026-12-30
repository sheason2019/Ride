//! Unified inbound MQ RPC handler serving `Probe`, `Unary`, `Stream`, and `Gather`
//! requests arriving on `ride/v1/req/<node_seg>`.

use crate::build_info::BUILD_INFO;
use crate::foundation::PROTOCOL_VERSION;
use crate::mq::protocol::{
    ProbeReply, RpcRequestKind, sanitize_remote_call_chain, sanitize_remote_caller_for_role,
};
use crate::mq::rpc_layer::{RpcInboundReply, RpcInboundRequest};

use super::{Bus, DeliveryMeta, KernelError, ModuleKey, NodeRole, RequestNode, RequestOptions};

pub(super) async fn handle_inbound_rpc(bus: Bus, req: RpcInboundRequest) -> RpcInboundReply {
    if req.kind == RpcRequestKind::Probe {
        let reply = ProbeReply {
            protocol: PROTOCOL_VERSION.to_string(),
            version: BUILD_INFO.version.to_string(),
            authenticated: true,
        };
        return match serde_json::to_vec(&reply) {
            Ok(bytes) => RpcInboundReply::Unary(Ok(bytes)),
            Err(err) => RpcInboundReply::Unary(Err(KernelError::internal(err.to_string()))),
        };
    }

    let channel = match crate::identity::canonicalize_channel(&req.channel) {
        Ok(ch) => ch,
        Err(err) => {
            let kerr = KernelError::invalid(err);
            return match req.kind {
                RpcRequestKind::Stream => RpcInboundReply::Stream(Err(kerr)),
                RpcRequestKind::Gather => RpcInboundReply::Gather(Err(kerr)),
                RpcRequestKind::Unary | RpcRequestKind::Probe => RpcInboundReply::Unary(Err(kerr)),
            };
        }
    };

    let caller = sanitize_remote_caller_for_role(bus.role(), req.meta.caller.clone());
    let call_chain = sanitize_remote_call_chain(req.meta.call_chain.clone(), &caller);
    let (peer_uid, unary_node) = match bus.role() {
        NodeRole::Central => (req.meta.peer_uid.clone(), RequestNode::Auto),
        NodeRole::Peer => (None, RequestNode::Local),
    };

    if req.kind == RpcRequestKind::Gather {
        if bus.role() != NodeRole::Central {
            return RpcInboundReply::Gather(Err(KernelError::Forbidden(
                "only central nodes accept remote gather requests".into(),
            )));
        }
        let res = bus
            .gather_from_network(
                caller,
                call_chain,
                peer_uid,
                &channel,
                req.payload,
                req.meta.timeout_ms,
            )
            .await;
        return RpcInboundReply::Gather(res);
    }

    let opts = RequestOptions {
        node: if req.kind == RpcRequestKind::Stream {
            RequestNode::Local
        } else {
            unary_node
        },
        allow_draining: req.meta.allow_draining,
        target: req.meta.target.map(ModuleKey::new),
        timeout_ms: req.meta.timeout_ms,
        trace_id: None,
    };
    let meta = DeliveryMeta {
        channel,
        caller,
        peer: peer_uid,
        call_chain,
    };
    match req.kind {
        RpcRequestKind::Stream => RpcInboundReply::Stream(
            bus.request_stream_with_chain(meta, req.payload, opts, true)
                .await,
        ),
        RpcRequestKind::Unary | RpcRequestKind::Probe => {
            RpcInboundReply::Unary(bus.request_with_chain(meta, req.payload, opts, true).await)
        }
        RpcRequestKind::Gather => unreachable!("handled above"),
    }
}
