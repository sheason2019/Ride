//! Backend-agnostic message queue wire protocol: topic hierarchy (MQTT/NATS/Zenoh
//! compatible), compact binary framing (`[u32 header_len][json_header][raw_payload]`),
//! RPC/stream/gather envelopes, and remote caller sanitization.

use std::time::Duration;

use futures::stream::BoxStream;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::foundation::{KernelError, ModuleKey};
use crate::host::host_machine_code;
use crate::identity::{decode_channel_tail, decode_seg, encode_seg, parse_channel_pattern};

pub const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(60);

pub const CENTRAL_NODE_SEG: &str = "central";
pub const KEY_PUB_ALL_PREFIX: &str = "ride/v1/pub/all/";
pub const KEY_PUB_NODE_PREFIX: &str = "ride/v1/pub/node/";
pub const KEY_REQ_PREFIX: &str = "ride/v1/req/";
pub const KEY_REPLY_PREFIX: &str = "ride/v1/reply/";
pub const KEY_CANCEL_PREFIX: &str = "ride/v1/cancel/";
pub const KEY_LIVELINESS_PREFIX: &str = "ride/v1/liveliness/";

/// Stream of reply chunks yielded by `request-stream` / `deliver_stream`.
pub type DeliveryStream = BoxStream<'static, Result<Vec<u8>, String>>;

/// Node routing target for `Bus::request_from` / `Bus::request_stream_from`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RequestNode {
    #[default]
    Auto,
    Local,
    Central,
    Peer(String),
}

/// Host options for `Bus::request_from` matching `ride:kernel/bus.request-options`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestOptions {
    pub node: RequestNode,
    pub allow_draining: bool,
    pub target: Option<ModuleKey>,
    pub timeout_ms: Option<u64>,
    pub trace_id: Option<u64>,
}

/// Scope for `Bus::gather_from` matching `ride:kernel/bus.gather-scope`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GatherScope {
    #[default]
    All,
    Local,
    Central,
}

/// Host options for `Bus::gather_from` matching `ride:kernel/bus.gather-options`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GatherOptions {
    pub scope: GatherScope,
    pub timeout_ms: Option<u64>,
    pub trace_id: Option<u64>,
}

/// Destination scope for `Bus::publish_from` matching `ride:kernel/bus.publish-target`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PublishTarget {
    #[default]
    Broadcast,
    Local,
    Central,
    Peer(String),
}

/// Presence event yielded by guest liveliness subscriptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivelinessEventData {
    pub channel: String,
    pub caller: ModuleKey,
    pub peer: Option<String>,
    pub alive: bool,
}

/// One module reply yielded by a `gather` fan-out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContributionData {
    pub source: ModuleKey,
    pub outcome: Result<Vec<u8>, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WireQueryMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default)]
    pub allow_draining: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireReplyError {
    pub code: String,
    pub message: String,
}

impl WireReplyError {
    pub fn from_kernel(err: &KernelError) -> Self {
        Self {
            code: err.code().to_string(),
            message: err.reason(),
        }
    }

    pub fn from_message(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub fn into_kernel(self) -> KernelError {
        match self.code.as_str() {
            "unauthorized" => KernelError::Unauthorized(self.message),
            "not_found" => KernelError::NotFound(self.message),
            "invalid_request" => KernelError::Invalid(self.message),
            "unavailable" => KernelError::Unavailable(self.message),
            "transport" => KernelError::Transport(self.message),
            "timeout" => KernelError::Timeout(self.message),
            "forbidden" => KernelError::Forbidden(self.message),
            "refused" => KernelError::Refused(self.message),
            _ => KernelError::Internal(self.message),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeReply {
    pub protocol: String,
    pub version: String,
    pub authenticated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WirePubMeta {
    pub caller: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
}

/// Wire header for cross-node pub/sub messages (origin node prevents self-echo
/// on brokers without MQTT 5 `No Local`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PubFrameHeader {
    pub origin_node: String,
    pub meta: WirePubMeta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RpcRequestKind {
    Probe,
    Unary,
    Stream,
    Gather,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequestHeader {
    pub req_id: u64,
    pub reply_to: String,
    pub kind: RpcRequestKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub channel: String,
    #[serde(default)]
    pub meta: WireQueryMeta,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RpcReplyHeader {
    Ok { req_id: u64 },
    Err { req_id: u64, error: WireReplyError },
    StreamStart { req_id: u64, responder: String },
    StreamChunk { req_id: u64, seq: u64 },
    StreamEnd { req_id: u64 },
    GatherOk { req_id: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcCancelFrame {
    pub reply_to: String,
    pub req_id: u64,
}

/// Encodes `(header, payload)` into a self-delimited binary frame:
/// `[u32 BE header_len][utf8 JSON header][raw payload bytes]`.
pub fn encode_frame<H: Serialize>(header: &H, payload: &[u8]) -> Result<Vec<u8>, String> {
    let hdr_bytes = serde_json::to_vec(header).map_err(|err| err.to_string())?;
    let hdr_len = u32::try_from(hdr_bytes.len())
        .map_err(|_| "MQ frame header exceeds u32::MAX".to_string())?;
    let mut out = Vec::with_capacity(4 + hdr_bytes.len() + payload.len());
    out.extend_from_slice(&hdr_len.to_be_bytes());
    out.extend_from_slice(&hdr_bytes);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Decodes a binary frame produced by [`encode_frame`].
pub fn decode_frame<H: DeserializeOwned>(raw: &[u8]) -> Result<(H, Vec<u8>), String> {
    if raw.len() < 4 {
        return Err("truncated MQ frame header length".into());
    }
    let hdr_len = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    let body_start = 4usize
        .checked_add(hdr_len)
        .filter(|&end| end <= raw.len())
        .ok_or_else(|| "truncated MQ frame header body".to_string())?;
    let header: H = serde_json::from_slice(&raw[4..body_start])
        .map_err(|err| format!("malformed MQ frame header JSON: {err}"))?;
    Ok((header, raw[body_start..].to_vec()))
}

/// Packs `Vec<ContributionData>` into compact binary bytes without base64 overhead.
pub fn encode_contributions(items: &[ContributionData]) -> Result<Vec<u8>, String> {
    let count =
        u32::try_from(items.len()).map_err(|_| "too many gather contributions".to_string())?;
    let mut out = Vec::with_capacity(4 + items.len() * 32);
    out.extend_from_slice(&count.to_be_bytes());
    for item in items {
        let src = item.source.as_str().as_bytes();
        let src_len = u32::try_from(src.len()).map_err(|_| "source key too long".to_string())?;
        out.extend_from_slice(&src_len.to_be_bytes());
        out.extend_from_slice(src);
        match &item.outcome {
            Ok(bytes) => {
                let len = u32::try_from(bytes.len())
                    .map_err(|_| "gather payload too large".to_string())?;
                out.push(1);
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(bytes);
            }
            Err(msg) => {
                let bytes = msg.as_bytes();
                let len =
                    u32::try_from(bytes.len()).map_err(|_| "gather error too large".to_string())?;
                out.push(0);
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(bytes);
            }
        }
    }
    Ok(out)
}

/// Decodes a binary payload produced by [`encode_contributions`].
pub fn decode_contributions(raw: &[u8]) -> Result<Vec<ContributionData>, String> {
    let mut pos = 0usize;
    let take_u32 = |pos: &mut usize| -> Result<usize, String> {
        let end = pos
            .checked_add(4)
            .filter(|&e| e <= raw.len())
            .ok_or_else(|| "truncated gather contribution frame".to_string())?;
        let val = u32::from_be_bytes([raw[*pos], raw[*pos + 1], raw[*pos + 2], raw[*pos + 3]]);
        *pos = end;
        Ok(val as usize)
    };
    let take_slice = |pos: &mut usize, len: usize| -> Result<&[u8], String> {
        let end = pos
            .checked_add(len)
            .filter(|&e| e <= raw.len())
            .ok_or_else(|| "truncated gather contribution entry".to_string())?;
        let slice = &raw[*pos..end];
        *pos = end;
        Ok(slice)
    };
    let count = take_u32(&mut pos)?;
    let mut items = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let src_len = take_u32(&mut pos)?;
        let src = std::str::from_utf8(take_slice(&mut pos, src_len)?)
            .map_err(|err| format!("invalid utf-8 gather source: {err}"))?;
        let tag = *take_slice(&mut pos, 1)?.first().expect("len 1");
        let data_len = take_u32(&mut pos)?;
        let data = take_slice(&mut pos, data_len)?;
        let outcome = match tag {
            1 => Ok(data.to_vec()),
            0 => Err(String::from_utf8_lossy(data).into_owned()),
            other => return Err(format!("invalid gather outcome tag {other}")),
        };
        items.push(ContributionData {
            source: ModuleKey::new(src),
            outcome,
        });
    }
    Ok(items)
}

pub fn fresh_connect_id() -> String {
    uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect()
}

pub fn format_peer_uid(connect_id: &str) -> String {
    format!("{}@{connect_id}", host_machine_code())
}

pub fn peer_node_seg(peer_uid: &str) -> String {
    encode_seg(peer_uid)
}

pub fn is_valid_node_seg(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 128
        && seg != "."
        && seg != ".."
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn pub_all_key(channel: &str) -> Result<String, String> {
    Ok(format!(
        "{KEY_PUB_ALL_PREFIX}{}",
        parse_channel_pattern(channel)?
    ))
}

pub fn pub_node_prefix(node_seg: &str) -> String {
    format!("{KEY_PUB_NODE_PREFIX}{node_seg}/")
}

pub fn pub_node_key(node_seg: &str, channel: &str) -> Result<String, String> {
    Ok(format!(
        "{}{}",
        pub_node_prefix(node_seg),
        parse_channel_pattern(channel)?
    ))
}

pub fn pub_node_sub(node_seg: &str) -> String {
    format!("{KEY_PUB_NODE_PREFIX}{node_seg}/**")
}

pub fn rpc_req_topic(node_seg: &str) -> String {
    format!("{KEY_REQ_PREFIX}{node_seg}")
}

pub fn rpc_reply_topic(node_seg: &str) -> String {
    format!("{KEY_REPLY_PREFIX}{node_seg}")
}

pub fn rpc_cancel_topic(node_seg: &str) -> String {
    format!("{KEY_CANCEL_PREFIX}{node_seg}")
}

pub fn guest_liveliness_key(node_id: &str, caller: &str, channel: &str) -> Result<String, String> {
    Ok(format!(
        "{KEY_LIVELINESS_PREFIX}{}/{}/{}",
        encode_seg(node_id),
        encode_seg(caller),
        parse_channel_pattern(channel)?
    ))
}

pub fn guest_liveliness_sub_key(pattern: &str) -> Result<String, String> {
    Ok(format!(
        "{KEY_LIVELINESS_PREFIX}*/*/{}",
        parse_channel_pattern(pattern)?
    ))
}

pub fn decode_guest_liveliness_key(key_expr: &str) -> Result<(String, String, String), String> {
    let rest = key_expr
        .strip_prefix(KEY_LIVELINESS_PREFIX)
        .ok_or_else(|| format!("invalid liveliness key `{key_expr}`"))?;
    let mut parts = rest.splitn(3, '/');
    let node_seg = parts.next().ok_or("missing node segment")?;
    let caller_seg = parts.next().ok_or("missing caller segment")?;
    let path = parts.next().ok_or("missing channel path")?;
    let node_id = decode_seg(node_seg)?;
    let caller = decode_seg(caller_seg)?;
    let channel = crate::identity::canonicalize_channel(path)?;
    Ok((node_id, caller, channel))
}

pub fn decode_pub_channel(prefix: &str, topic: &str) -> Result<String, String> {
    decode_channel_tail(prefix, topic)
}

pub fn sanitize_remote_caller_for_role(
    role: crate::wasm::NodeRole,
    raw: Option<String>,
) -> ModuleKey {
    match raw {
        Some(id)
            if role == crate::wasm::NodeRole::Central
                && matches!(id.as_str(), "host/host" | "host/peer" | "host/cli") =>
        {
            ModuleKey::new(id)
        }
        Some(id)
            if role == crate::wasm::NodeRole::Peer
                && matches!(id.as_str(), "host/kernel" | "host/host") =>
        {
            ModuleKey::new(id)
        }
        Some(id) if !id.is_empty() && id != "host" && !id.starts_with("host/") => {
            ModuleKey::new(id)
        }
        _ if role == crate::wasm::NodeRole::Peer => ModuleKey::new("remote/central"),
        _ => ModuleKey::new("remote/peer"),
    }
}

pub fn sanitize_remote_caller(raw: Option<String>) -> ModuleKey {
    sanitize_remote_caller_for_role(crate::wasm::NodeRole::Central, raw)
}

/// Sanitizes an untrusted remote `call_chain` received over the MQ transport:
/// caps depth and ensures the final hop matches the authenticated `caller`.
pub fn sanitize_remote_call_chain(raw: Vec<String>, caller: &ModuleKey) -> Vec<ModuleKey> {
    let max_hops = crate::permissions::MAX_CALL_CHAIN_DEPTH;
    let mut chain: Vec<ModuleKey> = raw
        .into_iter()
        .take(max_hops)
        .map(|hop| sanitize_remote_caller(Some(hop)))
        .collect();
    if chain.last() != Some(caller) {
        if chain.len() >= max_hops {
            chain.pop();
        }
        chain.push(caller.clone());
    }
    chain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_and_forbidden_refusals_keep_codes_and_statuses_on_the_wire() {
        let auth = WireReplyError::from_kernel(&KernelError::Unauthorized("no token".into()));
        assert_eq!(auth.code, "unauthorized");
        assert_eq!(auth.message, "no token");
        assert_eq!(
            auth.into_kernel(),
            KernelError::Unauthorized("no token".into())
        );

        let denied = WireReplyError::from_kernel(&KernelError::Forbidden("nope".into()));
        assert_eq!(denied.code, "forbidden");
        assert_eq!(denied.into_kernel(), KernelError::Forbidden("nope".into()));
    }

    #[test]
    fn binary_frame_and_contributions_roundtrip_arbitrary_bytes() {
        let hdr = RpcRequestHeader {
            req_id: 42,
            reply_to: "peer_a".into(),
            kind: RpcRequestKind::Unary,
            channel: "demo/echo".into(),
            meta: WireQueryMeta::default(),
        };
        let raw_payload = vec![0u8, 255, 1, 2, 128];
        let encoded = encode_frame(&hdr, &raw_payload).unwrap();
        let (decoded, payload): (RpcRequestHeader, Vec<u8>) = decode_frame(&encoded).unwrap();
        assert_eq!(decoded.req_id, 42);
        assert_eq!(decoded.reply_to, "peer_a");
        assert_eq!(payload, raw_payload);

        let items = vec![
            ContributionData {
                source: ModuleKey::new("local/a"),
                outcome: Ok(vec![0, 1, 255]),
            },
            ContributionData {
                source: ModuleKey::new("local/b"),
                outcome: Err("boom".into()),
            },
        ];
        let packed = encode_contributions(&items).unwrap();
        assert_eq!(decode_contributions(&packed).unwrap(), items);
    }
}
