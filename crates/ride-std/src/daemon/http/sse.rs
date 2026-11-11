//! Stream helpers shared across WebSocket endpoints.

use super::ApiError;
use futures::stream::{BoxStream, Stream, StreamExt};
use serde::Serialize;
use tokio::sync::broadcast;

pub type SseStream<T> = BoxStream<'static, Result<T, ApiError>>;

pub(crate) fn json_stream<T: Serialize + Send + 'static>(
    items: impl Stream<Item = T> + Send + 'static,
) -> BoxStream<'static, String> {
    items
        .filter_map(|item| async move { serde_json::to_string(&item).ok() })
        .boxed()
}

pub(crate) fn heard<T: Clone + Send + 'static>(
    mut receiver: broadcast::Receiver<T>,
) -> impl Stream<Item = T> + Send + 'static {
    async_stream::stream! {
        while let Ok(item) = receiver.recv().await {
            yield item;
        }
    }
}
