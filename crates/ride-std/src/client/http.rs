//! Client-side HTTP/WebSocket transport types.

pub use crate::client::api_error::{ApiError, Failure};
pub use crate::client::session::{MAX_SOCKET_FRAME_BYTES, Session};
pub use crate::client::sse::SseStream;
pub use crate::server::response::{ServeError, ServerResponse};

/// The first header named `name`, whatever its case.
pub fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}
