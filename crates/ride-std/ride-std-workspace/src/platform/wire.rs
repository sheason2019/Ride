//! Pure wire helpers shared by both gateways: error payloads, headers, base64
//! frames, JSON streams, and media routes come from the core library, and the
//! version vector — the one wire shape that is a document's, not a frame's —
//! from the conversation crate. Re-exported so every path this crate spells
//! keeps working unchanged.
pub use ride_std_conversation::wire::*;
pub use ride_std_conversation::{decode_vv, encode_vv};
