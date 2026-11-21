//! The provider module's three channels: stream, cancel, and the onion
//! terminus, plus the tables that give a stream its identity — one cancel
//! flag per stream, so a cancel or a teardown reaches the loop between
//! frames.
//!
//! The wire shapes are `ride-std-core`'s: requests and packets ride in an
//! [`Envelope`], the same encoding the bus slice channels use. The sink
//! channel frames are envelopes carrying a [`ProviderDeltaPacket`], or the
//! error that ended the stream early.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use futures::{FutureExt, StreamExt};
use ride_std_core::channel::{
    Envelope, ProviderCancelRequest, ProviderDeltaPacket, ProviderStreamEvent,
    ProviderStreamRequest,
};
use ride_std_core::types::{BusError, FinishReason, PromptDelta};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::http::HttpSseRequest;
use crate::protocol::{Protocol, ToolCalls};
use crate::ride::kernel::ride_network_host::{self, Context};

/// One provider turn: onion, HTTP, and a stream of delta packets.
pub(crate) const STREAM_CHANNEL: &str = "ride-std::provider::stream";
/// A consumer gives a stream up: set its flag, the loop hears it.
pub(crate) const CANCEL_CHANNEL: &str = "ride-std::provider::cancel";
/// The request onion's default terminus: the pass-through every interceptor
/// on the bus wraps.
pub(crate) const ONION_CHANNEL: &str = "ride-std::core::provider-request";
/// Where the deltas go, one envelope per packet.
/// The channel a packet goes to when the request names none: the one a
/// reader in this workspace's own agent module listens on, kept so a request
/// from an older producer still lands somewhere.
const DEFAULT_SINK: &str = "ride-std::agent::provider-delta";

/// The context keys, the host's own, spelled once here.
const FRAME: &str = "frame";
const RESPONSE: &str = "response";
const ERROR: &str = "error";
/// Marks an emit as an event delivery, so the host keeps routing it to a
/// draining instance whose stream it belongs to.
const CALLBACK: &str = "callback";

/// The envelope a channel's frame carries, decoded into its typed request.
fn frame_request<T: DeserializeOwned>(ctx: &Context) -> Result<T, String> {
    let frame = ctx.get_value(FRAME).unwrap_or_default();
    match Envelope::decode(&frame) {
        Ok(envelope) => envelope.into_result().map_err(|err| err.message),
        Err(err) => Err(err),
    }
}

/// Whether a stream was told to stop, and where its loop is waiting to hear
/// that. The flag is checked at the top of every loop iteration, so a
/// notify that lands with no waiter registered is never lost.
struct CancelFlag {
    cancelled: AtomicBool,
    notify: tokio::sync::Notify,
}

impl CancelFlag {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            notify: tokio::sync::Notify::new(),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

static CANCELS: LazyLock<Mutex<HashMap<String, Arc<CancelFlag>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The one entry point: every channel in this bundle's `listens`.
pub(crate) async fn handle(channel: &str, ctx: &Context) -> Result<(), String> {
    // A listener is the first thing a fresh instance runs, and it may be the
    // only export that runs before a turn is served: the pump starts here too,
    // so no stream depends on `init` having been called first.
    crate::rt::ensure_pump_started();
    match channel {
        STREAM_CHANNEL => stream(ctx).await,
        CANCEL_CHANNEL => cancel(ctx),
        ONION_CHANNEL => terminus(ctx),
        other => Err(format!("the provider module does not listen on `{other}`")),
    }
}

/// The onion terminus: write the request back as the response. An
/// interceptor that called `next` now has something to wrap; one that
/// short-circuited never gets here.
fn terminus(ctx: &Context) -> Result<(), String> {
    let frame = ctx.get_value(FRAME).unwrap_or_default();
    ctx.set_value(RESPONSE, frame.as_slice());
    Ok(())
}

/// Set one stream's cancel flag. An unknown stream id is not an error: the
/// stream it named already ended, which is the state a cancel wants.
fn cancel(ctx: &Context) -> Result<(), String> {
    let request: ProviderCancelRequest = frame_request(ctx)?;
    if let Some(flag) = CANCELS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&request.stream_id)
    {
        flag.cancel();
    }
    Ok(())
}

/// Every stream still in flight stops: the loop between frames breaks, the
/// handler writes its EOF marker, and the deltas simply end.
pub(crate) fn cancel_all() {
    let flags: Vec<Arc<CancelFlag>> = CANCELS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .values()
        .cloned()
        .collect();
    for flag in flags {
        flag.cancel();
    }
}

/// One provider turn, whole: the handler runs until the stream ends, which
/// is what makes the emitter's `emit` the stream's EOF.
async fn stream(ctx: &Context) -> Result<(), String> {
    let request: ProviderStreamRequest = frame_request(ctx)?;
    let flag = Arc::new(CancelFlag::new());
    CANCELS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(request.stream_id.clone(), Arc::clone(&flag));
    let stream_id = request.stream_id.clone();
    run_stream(request, Arc::clone(&flag)).await;
    CANCELS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&stream_id);
    // The stream is over — completed, failed, or cancelled: the reader has
    // heard every packet there is. The marker is the end of the ride, not a
    // claim that nothing went wrong; failures traveled on the sink.
    ctx.set_value(
        RESPONSE,
        serde_json::to_vec(&serde_json::json!({ "ok": true }))
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    Ok(())
}

/// The turn itself: build the request, run it through the onion, stream the
/// reply, and push every delta onto the sink. Errors leave the same way the
/// deltas do — an envelope carrying the refusal — so a consumer reads one
/// channel for both.
async fn run_stream(request: ProviderStreamRequest, flag: Arc<CancelFlag>) {
    let protocol = Protocol::new(&request.provider);
    let (url, headers, body) = protocol.http_spec(
        &request.model,
        &request.session_id,
        &request.prompts,
        &request.tools,
    );
    let Some((url, headers, body)) = onion_pass(&request, url, headers, body).await else {
        return;
    };
    let mut calls = ToolCalls::default();
    let sse = crate::http::sse_stream(HttpSseRequest { url, headers, body });
    let Ok(mut seq) = pump_frames(&protocol, &request, &flag, &mut calls, sse, 0).await else {
        // A stream that was cancelled or could not be read has already said
        // why on the sink — or owed no goodbye at all, because its reader
        // asked it to stop. A `Finish(Stop)` here would claim the stream
        // ended the way a complete one does.
        return;
    };
    // The stream ran to its own end: flush the tool calls its frames left
    // open, then name the end explicitly, so the reader stops even if the
    // last packet went astray.
    for delta in calls.stop_all() {
        emit_packet(&request, seq, delta, false).await;
        seq += 1;
    }
    emit_packet(&request, seq, PromptDelta::Finish(FinishReason::Stop), true).await;
}

/// Read SSE frames until the protocol says it is done, the stream ends, or the
/// stream is cancelled. `Ok(seq)` is the sequence number the caller left off
/// at, from a stream that ran to its own end; `Err(())` is a stream that could
/// not be read, or was cancelled.
///
/// The read is polled here rather than pumped through a task of its own. A
/// task that owns `sse` outlives the `select!` that stops waiting for it, so a
/// cancelled stream would leave the read — and the connection under it —
/// hanging until the far side finally spoke. Polling it here means the drop of
/// this future is the drop of the connection: nothing is left behind to keep
/// waiting on a stream nobody wants.
async fn pump_frames(
    protocol: &Protocol,
    request: &ProviderStreamRequest,
    flag: &Arc<CancelFlag>,
    calls: &mut ToolCalls,
    mut sse: futures::stream::BoxStream<'static, Result<String, String>>,
    mut seq: u64,
) -> Result<u64, ()> {
    loop {
        if flag.is_cancelled() {
            return Err(());
        }
        let notified = flag.notify.notified().fuse();
        futures::pin_mut!(notified);
        futures::select_biased! {
            frame = sse.next().fuse() => match frame {
                Some(Ok(data)) => {
                    let step = match protocol.step_frame(calls, &data) {
                        Ok(step) => step,
                        Err(err) => {
                            refused(request, BusError::internal(err.to_string())).await;
                            return Err(());
                        }
                    };
                    // One frame's deltas leave as one event: a frame usually
                    // carries more than one, and each envelope is a trip
                    // across a store. The `done` flag rides the last packet,
                    // so the ordering a consumer folds is unchanged.
                    let count = step.deltas.len();
                    if count > 0 {
                        let packets: Vec<_> = step
                            .deltas
                            .into_iter()
                            .enumerate()
                            .map(|(at, delta)| ProviderDeltaPacket {
                                stream_id: request.stream_id.clone(),
                                session_id: request.session_id.clone(),
                                seq: seq + at as u64,
                                delta,
                                done: false,
                            })
                            .collect();
                        seq += count as u64;
                        if !emit_batch(request, packets).await {
                            return Err(());
                        }
                    }
                    // The protocol said its goodbye: stop reading. The frames
                    // a dead connection would never bring are not worth
                    // waiting for.
                    if step.done {
                        return Ok(seq);
                    }
                }
                Some(Err(err)) => {
                    refused(request, BusError::internal(err)).await;
                    return Err(());
                }
                None => return Ok(seq),
            },
            _ = notified => {
                if flag.is_cancelled() {
                    return Err(());
                }
            }
        }
    }
}

/// Run the built request through the `provider-request` onion, and read the
/// (possibly patched) request back. `None` means the turn is over — the
/// refusal already left on the sink.
async fn onion_pass(
    request: &ProviderStreamRequest,
    url: String,
    headers: Vec<(String, String)>,
    body: Value,
) -> Option<(String, Vec<(String, String)>, Value)> {
    let frame = serde_json::json!({
        "state": [],
        "session_id": request.session_id,
        "url": url,
        "headers": headers,
        "body_json": body.to_string(),
    });
    let ctx = Context::new();
    ctx.set_value(
        FRAME,
        serde_json::to_vec(&frame).unwrap_or_default().as_slice(),
    );
    if ride_network_host::emit(ONION_CHANNEL.to_string(), &ctx)
        .await
        .is_err()
    {
        refused(
            request,
            BusError::new("bus", "provider-request onion failed"),
        )
        .await;
        return None;
    }
    if let Some(err) = ctx.get_value(ERROR) {
        let error: BusError =
            serde_json::from_slice(&err).unwrap_or_else(|_| BusError::internal("refused"));
        refused(request, error).await;
        return None;
    }
    let patched = ctx.get_value(RESPONSE)?;
    let patched: Value = serde_json::from_slice(&patched).ok()?;
    let url = patched["url"].as_str().map(str::to_string)?;
    let headers = patched["headers"]
        .as_array()?
        .iter()
        .filter_map(|pair| {
            let pair = pair.as_array()?;
            Some((
                pair.first()?.as_str()?.to_string(),
                pair.get(1)?.as_str()?.to_string(),
            ))
        })
        .collect();
    let body: Value = serde_json::from_str(patched["body_json"].as_str()?).ok()?;
    Some((url, headers, body))
}

/// The channel this request's packets go to.
fn sink_of(request: &ProviderStreamRequest) -> &str {
    if request.sink_channel.is_empty() {
        DEFAULT_SINK
    } else {
        request.sink_channel.as_str()
    }
}

/// One frame's worth of deltas onto the sink as a single event.
async fn emit_batch(request: &ProviderStreamRequest, packets: Vec<ProviderDeltaPacket>) -> bool {
    match Envelope::carrying(&ProviderStreamEvent::Batch(packets)) {
        Ok(envelope) => emit_envelope(envelope, sink_of(request)).await,
        Err(err) => {
            refused(request, err).await;
            false
        }
    }
}

/// One delta packet onto the sink. `false` back means nobody is reading —
/// the consumer went away, so the stream stops feeding it.
async fn emit_packet(
    request: &ProviderStreamRequest,
    seq: u64,
    delta: PromptDelta,
    done: bool,
) -> bool {
    let packet = ProviderDeltaPacket {
        stream_id: request.stream_id.clone(),
        session_id: request.session_id.clone(),
        seq,
        delta,
        done,
    };
    match Envelope::carrying(&ProviderStreamEvent::Delta(packet)) {
        Ok(envelope) => emit_envelope(envelope, sink_of(request)).await,
        Err(err) => {
            refused(request, err).await;
            false
        }
    }
}

/// A turn that cannot continue: one failure event on the sink, naming the
/// stream, and the reader stops with the reason.
async fn refused(request: &ProviderStreamRequest, error: BusError) {
    let event = ProviderStreamEvent::Failed {
        stream_id: request.stream_id.clone(),
        error,
    };
    if let Ok(envelope) = Envelope::carrying(&event) {
        emit_envelope(envelope, sink_of(request)).await;
    }
}

async fn emit_envelope(envelope: Envelope, sink: &str) -> bool {
    let Ok(bytes) = envelope.encode() else {
        return false;
    };
    let ctx = Context::new();
    ctx.set_value(FRAME, bytes.as_slice());
    // A packet is an event for a stream some instance owns, not a request
    // seeking a response: the callback marker is what keeps it reachable to
    // a draining instance across a swap — the instance whose turn the
    // stream belongs to.
    ctx.set_value(CALLBACK, b"1".as_slice());
    ride_network_host::emit(sink.to_string(), &ctx)
        .await
        .is_ok()
}
