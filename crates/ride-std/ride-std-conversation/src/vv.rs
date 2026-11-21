//! A Loro version vector as a client names it: what a resume says it already
//! holds.
//!
//! Base64 over the vector's JSON, URL-safe and unpadded, because the text
//! rides a query string and a subscribe frame. Its own module rather than
//! `ride-std-core`'s wire helpers: core is the crate every module links, and
//! it does not depend on Loro — a version vector is the conversation's, and
//! only the conversation knows what a document's history is numbered by.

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
