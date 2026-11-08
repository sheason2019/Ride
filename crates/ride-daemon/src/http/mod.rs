//! The plumbing every domain's two ends share, and nothing of any domain.
//!
//! The serving end: [`sse`]'s streams, what a handler takes from a request
//! ([`extract`]), and how its failure answers ([`ServeError`]). The dialing
//! end: [`Session`], the daemon reached with an access token — the only place
//! a token is chosen and the only place a URL exists — and [`ApiError`], what
//! a refusal looks like. A domain above this speaks in paths and its own
//! shapes, on both ends.

mod api_error;
pub(crate) mod extract;
mod serve_error;
mod session;
pub(crate) mod sse;

pub use api_error::{ApiError, Failure};
pub use serve_error::ServeError;
pub(crate) use session::post_unsigned;
pub use session::{Credential, MAX_SOCKET_FRAME_BYTES, Session};
pub use sse::SseStream;
