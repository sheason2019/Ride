//! Every stream the daemon serves, as SSE, both ends: one event per item, the
//! item's JSON as its data. The item's type is the stream's whole vocabulary,
//! so events carry no names, and a client reads each one back as that type.

use axum::response::sse::{Event, KeepAlive, Sse};
use eventsource_stream::Eventsource;
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

use super::ApiError;

/// How long a client reading a served stream waits for a byte before it
/// takes the link for dead. The keep-alive above is the link's pulse: it
/// goes out whenever `max_interval` — 15s by axum's `KeepAlive::default` —
/// passes without an event, so a live stream is never without a byte for
/// long. This window holds past twice that beat, in the socket's
/// `QUIET_AFTER` spirit, so only a link that stopped carrying bytes — one
/// that died without a word — ends the stream, as an error reopening mends.
const QUIET_AFTER: Duration = Duration::from_secs(35);

/// A daemon event stream, as a client receives one: each event read as the
/// stream's item type. A caller receives the stream itself; the URL it was
/// opened at is not its business.
pub type SseStream<T> = BoxStream<'static, Result<T, ApiError>>;

pub(crate) fn sse<T: Serialize>(
    items: impl Stream<Item = T> + Send + 'static,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let events = items.map(|item| {
        Ok(Event::default()
            .json_data(item)
            .unwrap_or_else(|_| Event::default()))
    });
    Sse::new(events).keep_alive(KeepAlive::default())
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

/// The events of a response as `T`s, until the response ends. SSE has no
/// ping of its own to answer, so the server's keep-alive comments are the
/// pulse, and the clock below is fed at the byte level — a comment is
/// bytes, but becomes no event — so a quiet link that is alive still hears
/// its beat. A silence past its window ends the stream as an error
/// reopening mends, rather than a next() that never returns on a link that
/// died half-open. The `Send` is what the watching stream holds its items
/// for; every item type this client reads one of is.
pub(super) fn events_of<T: DeserializeOwned + Send + 'static>(
    resp: reqwest::Response,
) -> SseStream<T> {
    let heard = Arc::new(Mutex::new(Instant::now()));
    let marking = heard.clone();
    let mut events = resp
        .bytes_stream()
        .inspect(move |_| {
            *marking.lock().expect("heard lock poisoned") = Instant::now();
        })
        .eventsource()
        // An event the reader cannot parse is skipped, not fatal: a daemon a
        // step ahead speaks an item this build does not know, and the stream
        // lives on to carry the next one.
        .filter_map(|event| async move {
            match event {
                Ok(item) => match serde_json::from_str(&item.data) {
                    Ok(parsed) => Some(Ok(parsed)),
                    Err(err) => {
                        eprintln!("warning: an sse event did not read: {err}");
                        None
                    }
                },
                Err(err) => Some(Err(ApiError::Other(format!("sse: {err}")))),
            }
        })
        .boxed();
    let watching = async_stream::stream! {
        loop {
            let quiet = QUIET_AFTER.saturating_sub(
                heard.lock().expect("heard lock poisoned").elapsed(),
            );
            tokio::select! {
                _ = tokio::time::sleep(quiet) => {
                    // The wait ran out on the last byte's clock: a comment
                    // that became no event still pushed the next wait out,
                    // and only a true silence ends the stream.
                    if heard.lock().expect("heard lock poisoned").elapsed() >= QUIET_AFTER {
                        yield Err(ApiError::Other("sse: the daemon went quiet".into()));
                        return;
                    }
                }
                event = events.next() => match event {
                    Some(event) => yield event,
                    None => return,
                },
            }
        }
    };
    watching.boxed()
}
