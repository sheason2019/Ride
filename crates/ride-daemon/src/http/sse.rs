//! Every stream the daemon serves, over WebSocket, both ends: one frame per
//! item, the item's JSON as its text.

use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::response::Response;
use futures::stream::BoxStream;
use futures::{SinkExt, Stream, StreamExt};
use serde::Serialize;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

use super::{ApiError, MAX_SOCKET_FRAME_BYTES};

/// How often a server stream pings its reader, and how long a reader may go
/// without answering before the socket is closed.
pub(crate) const PING_EVERY: Duration = Duration::from_secs(10);
pub(crate) const QUIET_AFTER: Duration = Duration::from_secs(30);

/// A daemon event stream, as a client receives one: each frame read as the
/// stream's item type.
pub type SseStream<T> = BoxStream<'static, Result<T, ApiError>>;

pub(crate) fn ws<T: Serialize + Send + 'static>(
    upgrade: WebSocketUpgrade,
    items: impl Stream<Item = T> + Send + 'static,
) -> Response {
    upgrade
        .max_message_size(MAX_SOCKET_FRAME_BYTES)
        .max_frame_size(MAX_SOCKET_FRAME_BYTES)
        .on_upgrade(move |socket| async move {
            let (mut out, mut input) = socket.split();
            let mut items = Box::pin(items);
            let mut beat = tokio::time::interval(PING_EVERY);
            beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut heard = Instant::now();
            loop {
                tokio::select! {
                    _ = beat.tick() => {
                        if heard.elapsed() >= QUIET_AFTER
                            || out.send(Message::Ping(Vec::new().into())).await.is_err()
                        {
                            break;
                        }
                    }
                    frame = input.next() => {
                        let Some(Ok(_)) = frame else { break };
                        heard = Instant::now();
                    }
                    item = items.next() => {
                        let Some(item) = item else { break };
                        let Ok(text) = serde_json::to_string(&item) else { continue };
                        if out.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = out.close().await;
        })
}

/// What a broadcast receiver hears, until its sender is gone or it falls
/// behind. A watcher that fell behind has missed something it cannot get back
/// from the stream, so the stream ends and the watcher reopens it from a
/// snapshot.
pub(crate) fn heard<T: Clone + Send + 'static>(
    mut receiver: broadcast::Receiver<T>,
) -> impl Stream<Item = T> + Send + 'static {
    async_stream::stream! {
        while let Ok(item) = receiver.recv().await {
            yield item;
        }
    }
}
