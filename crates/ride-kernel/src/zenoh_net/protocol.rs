//! Shared Zenoh key-expression layout, wire envelopes, config builders, and
//! single-reply query helpers.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

use crate::wasm::KernelError;

pub use super::wire::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineIdentity {
    pub machine_code: String,
    pub cwd: String,
    pub os: String,
    pub arch: String,
}

impl MachineIdentity {
    pub fn local() -> Self {
        Self {
            machine_code: crate::host::host_machine_code(),
            cwd: crate::host::host_working_dir(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
        }
    }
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
    format!("{}@{connect_id}", crate::host::host_machine_code())
}

pub const CENTER_NODE_SEG: &str = "center";
pub const KEY_INFO: &str = "ride/v1/info";
pub const KEY_BUS_PUB_PREFIX: &str = "ride/v1/bus/pub/";
pub const KEY_BLOBS_SUB: &str = "ride/v1/blobs/*";
pub const KEY_LIVELINESS_PREFIX: &str = "ride/v1/liveliness/";

pub fn encode_seg(raw: &str) -> String {
    URL_SAFE_NO_PAD.encode(raw.as_bytes())
}

pub fn decode_seg(seg: &str) -> Result<String, String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(seg)
        .map_err(|err| format!("invalid key segment `{seg}`: {err}"))?;
    String::from_utf8(bytes).map_err(|err| format!("non-utf8 key segment `{seg}`: {err}"))
}

/// Encodes `<origin>#<path>` as `<base64(origin)>/<path>` so Zenoh KeyExpr
/// natively evaluates segment-level `*` and `**` wildcards across `<path>`.
pub fn encode_channel_tail(channel: &str) -> Result<String, String> {
    let (origin, path) = channel
        .split_once('#')
        .ok_or_else(|| format!("channel `{channel}` missing `#`"))?;
    if origin.is_empty() || path.is_empty() {
        return Err(format!("channel `{channel}` has empty origin or path"));
    }
    Ok(format!("{}/{path}", encode_seg(origin)))
}

/// Decodes `<prefix><base64(origin)>/<path>` back into canonical `<origin>#<path>`.
pub fn decode_channel_tail(prefix: &str, key_expr: &str) -> Result<String, String> {
    let rest = key_expr
        .strip_prefix(prefix)
        .ok_or_else(|| format!("key `{key_expr}` does not start with `{prefix}`"))?;
    let (origin_seg, path) = rest
        .split_once('/')
        .ok_or_else(|| format!("key `{key_expr}` missing channel path"))?;
    let origin = decode_seg(origin_seg)?;
    crate::bundle::canonicalize_channel(&format!("{origin}#{path}"))
}

pub fn peer_node_seg(peer_uid: &str) -> String {
    encode_seg(peer_uid)
}

pub fn node_query_prefix(node_seg: &str) -> String {
    format!("ride/v1/q/{node_seg}/")
}

pub fn node_query_sub(node_seg: &str) -> String {
    format!("ride/v1/q/{node_seg}/**")
}

pub fn node_query_key(node_seg: &str, channel: &str) -> Result<String, String> {
    Ok(format!(
        "{}{}",
        node_query_prefix(node_seg),
        encode_channel_tail(channel)?
    ))
}

pub fn bus_pub_key(channel: &str) -> Result<String, String> {
    Ok(format!(
        "{KEY_BUS_PUB_PREFIX}{}",
        encode_channel_tail(channel)?
    ))
}

pub fn node_pub_prefix(node_seg: &str) -> String {
    format!("ride/v1/pub/node/{node_seg}/")
}

pub fn node_pub_key(node_seg: &str, channel: &str) -> Result<String, String> {
    Ok(format!(
        "{}{}",
        node_pub_prefix(node_seg),
        encode_channel_tail(channel)?
    ))
}

pub fn gather_decl_key(node_seg: &str, module_id: &str, pattern: &str) -> Result<String, String> {
    Ok(format!(
        "ride/v1/g/{node_seg}/{}/{}",
        encode_seg(module_id),
        encode_channel_tail(pattern)?
    ))
}

pub fn gather_selector(node_seg: &str, channel: &str) -> Result<String, String> {
    Ok(format!(
        "ride/v1/g/{node_seg}/*/{}",
        encode_channel_tail(channel)?
    ))
}

/// Token key: `ride/v1/liveliness/<encode_seg(node_id)>/<encode_seg(caller)>/<encode_seg(origin)>/<path>`.
pub fn guest_liveliness_key(node_id: &str, caller: &str, channel: &str) -> Result<String, String> {
    Ok(format!(
        "{KEY_LIVELINESS_PREFIX}{}/{}/{}",
        encode_seg(node_id),
        encode_seg(caller),
        encode_channel_tail(channel)?
    ))
}

/// Subscriber key: `ride/v1/liveliness/*/*/<encode_seg(origin)>/<pattern_path>`.
pub fn guest_liveliness_sub_key(pattern: &str) -> Result<String, String> {
    Ok(format!(
        "{KEY_LIVELINESS_PREFIX}*/*/{}",
        encode_channel_tail(pattern)?
    ))
}

/// Decodes `ride/v1/liveliness/<node_seg>/<caller_seg>/<origin_seg>/<path>`.
pub fn decode_guest_liveliness_key(key_expr: &str) -> Result<(String, String, String), String> {
    let rest = key_expr
        .strip_prefix(KEY_LIVELINESS_PREFIX)
        .ok_or_else(|| format!("invalid liveliness key `{key_expr}`"))?;
    let mut parts = rest.splitn(4, '/');
    let node_seg = parts.next().ok_or("missing node segment")?;
    let caller_seg = parts.next().ok_or("missing caller segment")?;
    let origin_seg = parts.next().ok_or("missing origin segment")?;
    let path = parts.next().ok_or("missing channel path")?;
    let node_id = decode_seg(node_seg)?;
    let caller = decode_seg(caller_seg)?;
    let origin = decode_seg(origin_seg)?;
    let channel = if origin == crate::bundle::KERNEL_ORIGIN && path.starts_with("machines/") {
        format!("{origin}#{path}")
    } else {
        crate::bundle::canonicalize_channel(&format!("{origin}#{path}"))?
    };
    Ok((node_id, caller, channel))
}

pub fn blob_key(sha256: &str) -> String {
    format!("ride/v1/blobs/{sha256}")
}

pub fn trailing_segment(key_expr: &str) -> Option<&str> {
    key_expr.rsplit('/').next().filter(|seg| !seg.is_empty())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WireQueryMeta {
    #[serde(default)]
    pub stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default)]
    pub allow_draining: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireReplyError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

impl WireReplyError {
    pub fn from_kernel(err: &KernelError) -> Self {
        Self {
            code: err.code().to_string(),
            message: err.reason(),
            status: err.status(),
        }
    }

    pub fn from_message(code: &str, message: impl Into<String>, status: Option<u16>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            status,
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
            _ => match self.status {
                Some(401) => KernelError::Unauthorized(self.message),
                Some(403) => KernelError::Forbidden(self.message),
                Some(404) => KernelError::NotFound(self.message),
                _ => KernelError::Internal(self.message),
            },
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_and_forbidden_refusals_keep_codes_and_statuses_on_the_wire() {
        let auth = WireReplyError::from_kernel(&KernelError::Unauthorized("no token".into()));
        assert_eq!(auth.code, "unauthorized");
        assert_eq!(auth.message, "no token");
        assert_eq!(auth.status, Some(401));
        assert_eq!(
            auth.into_kernel(),
            KernelError::Unauthorized("no token".into())
        );

        let denied = WireReplyError::from_kernel(&KernelError::Forbidden("nope".into()));
        assert_eq!(denied.code, "forbidden");
        assert_eq!(denied.status, Some(403));
        assert_eq!(denied.into_kernel(), KernelError::Forbidden("nope".into()));
    }
}
