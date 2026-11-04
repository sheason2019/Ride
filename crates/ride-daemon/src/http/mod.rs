//! The plumbing every domain's two ends share, and nothing of any domain.
//!
//! The serving end: [`sse`]'s streams, what a handler takes from a request
//! ([`extract`]), and how its failure answers ([`ServeError`]). The dialing
//! end: [`Session`], the daemon reached with an access token, the only place a
//! token is chosen; [`transport`], the only place a URL exists; and
//! [`ApiError`], what a refusal looks like. A domain above this speaks in
//! paths and its own shapes, on both ends.

mod api_error;
pub(crate) mod extract;
mod serve_error;
mod session;
pub(crate) mod sse;
mod transport;

pub use api_error::{ApiError, Failure};
pub use serve_error::ServeError;
pub use session::{Credential, Session};
pub(crate) use session::post_unsigned;
pub use sse::SseStream;

/// The largest frame a socket carries, either way, on both ends of it. A
/// conversation's whole export travels as one update today, and an agent
/// that has run for weeks holds a document far past the library's default
/// ceiling: the frame is refused, the link drops, and the conversation can
/// never be opened again. A gigabyte puts the ceiling out of reach until the
/// export itself is cut into pieces on the wire — the fix this stands in for.
pub(crate) const MAX_SOCKET_FRAME_BYTES: usize = 1024 * 1024 * 1024;
