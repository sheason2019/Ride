//! URL-safe base64 encoding for Loro version vectors.

use base64::Engine;

pub fn encode_vv(vv: &loro::VersionVector) -> Option<String> {
    serde_json::to_vec(vv)
        .ok()
        .map(|bytes| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

pub fn decode_vv(text: &str) -> Option<loro::VersionVector> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}
