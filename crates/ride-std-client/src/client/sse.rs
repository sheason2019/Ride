//! Client-side stream alias for SSE/WebSocket endpoints.

use super::ApiError;
use futures::stream::BoxStream;

pub type SseStream<T> = BoxStream<'static, Result<T, ApiError>>;
