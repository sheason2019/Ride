//! The provider module's three channels: stream, cancel, and the onion
//! terminus, plus the tables that give a stream its identity — one cancel
//! flag per stream, so a cancel or a teardown reaches the loop between
//! frames.
//!
//! Wire shapes are spoken as bare JSON on the chain: requests under `request`,
//! answers under `response`, packets on the sink as bare
//! [`ProviderStreamEvent`] JSON marked `callback`. No envelope wraps them.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use crate::ride::std_provider::provider::{
    ProviderCancelRequest, ProviderDeltaPacket, ProviderError, ProviderStreamEvent,
    ProviderStreamFailure, ProviderStreamRequest,
};
use crate::ride::std_provider::types::{FinishReason, PromptDelta};
use futures::task::AtomicWaker;
use futures::{FutureExt, StreamExt};
use serde::de::DeserializeOwned;
use std::task::Poll;

use crate::http::HttpSseRequest;
use crate::protocol::{Protocol, ToolCalls};
use crate::ride::kernel::bus::{self, CallOptions, Context};

/// One provider turn: onion, HTTP, and a stream of delta packets.
pub(crate) const STREAM_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#stream";
/// A consumer gives a stream up: set its flag, the loop hears it.
pub(crate) const CANCEL_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#cancel";
/// The request onion's default terminus: the pass-through every interceptor
/// on the bus wraps.
pub(crate) const ONION_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#ext/request";

/// A channel's request decoded into its typed record: bare JSON, the same
/// encoding the bus slice channels use.
fn typed_request<T: DeserializeOwned>(ctx: &Context) -> Result<T, String> {
    let request = ctx.request();
    serde_json::from_slice(&request).map_err(|err| err.to_string())
}

/// Whether a stream was told to stop, and where its loop is waiting to hear
/// that. The flag is checked at the top of every loop iteration, so a
/// notify that lands with no waiter registered is never lost.
struct CancelFlag {
    cancelled: AtomicBool,
    waker: AtomicWaker,
}

impl CancelFlag {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            waker: AtomicWaker::new(),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.waker.wake();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn cancelled(&self) -> impl std::future::Future<Output = ()> + '_ {
        std::future::poll_fn(|cx| {
            if self.is_cancelled() {
                return Poll::Ready(());
            }
            self.waker.register(cx.waker());
            if self.is_cancelled() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
    }
}

static CANCELS: LazyLock<Mutex<HashMap<String, Arc<CancelFlag>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The one entry point: every channel in this bundle's `listens`.
pub(crate) async fn handle(channel: &str, ctx: &Context) -> Result<(), String> {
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
    let request = ctx.request();
    ctx.set_response(request.as_slice());
    Ok(())
}

/// Set one stream's cancel flag. An unknown stream id is not an error: the
/// stream it named already ended, which is the state a cancel wants.
fn cancel(ctx: &Context) -> Result<(), String> {
    let request: ProviderCancelRequest = typed_request(ctx)?;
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
    let request: ProviderStreamRequest = typed_request(ctx)?;
    if request.sink_channel.is_empty() {
        return Err("a provider stream must name its sink channel".to_string());
    }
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
    ctx.set_response(
        serde_json::to_vec(&serde_json::json!({ "ok": true }))
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    Ok(())
}

/// The turn itself: resolve the named model from the provider's in-memory
/// config, run the request through the onion, stream the reply, and push every
/// delta onto the sink. Errors leave the same way the deltas do — an envelope
/// carrying the refusal — so a consumer reads one channel for both.
async fn run_stream(request: ProviderStreamRequest, flag: Arc<CancelFlag>) {
    let (provider_cfg, model_cfg) =
        match crate::control::resolve_stream_model(&request.model, request.effort) {
            Ok(resolved) => resolved,
            Err(err) => {
                refused(&request, ProviderError::Refused(err)).await;
                return;
            }
        };
    let protocol = Protocol::new(&provider_cfg);
    let (url, headers, body) = protocol.http_spec(
        &model_cfg,
        &request.session_id,
        &request.prompts,
        &request.tools,
        request.disable_tools,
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
        let notified = flag.cancelled().fuse();
        futures::pin_mut!(notified);
        futures::select_biased! {
            frame = sse.next().fuse() => match frame {
                Some(Ok(data)) => {
                    let step = match protocol.step_frame(calls, &data) {
                        Ok(step) => step,
                        Err(err) => {
                            refused(request, ProviderError::Upstream(err.to_string())).await;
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
                    refused(request, ProviderError::Upstream(err)).await;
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

/// The `ride-std::ext::provider-request` record: what an interceptor on the
/// onion reads and may rewrite, with the request body kept as JSON text. It
/// is a typed record rather than a `serde_json::Value` so the body is built
/// once, by the protocol, and handed to the transport as the bytes it already
/// is — never parsed into a DOM here to be written back out again.
#[derive(serde::Serialize, serde::Deserialize)]
struct ProviderHttpRequest {
    session_id: String,
    url: String,
    headers: Vec<(String, String)>,
    body_json: String,
}

/// Run the built request through the `provider-request` onion, and read the
/// (possibly patched) request back. `None` means the turn is over — the
/// refusal already left on the sink.
async fn onion_pass(
    request: &ProviderStreamRequest,
    url: String,
    headers: Vec<(String, String)>,
    body_json: String,
) -> Option<(String, Vec<(String, String)>, Vec<u8>)> {
    let http = ProviderHttpRequest {
        session_id: request.session_id.clone(),
        url,
        headers,
        body_json,
    };
    let ctx = Context::new();
    ctx.set_request(serde_json::to_vec(&http).unwrap_or_default().as_slice());
    if let Err(message) = bus::call(
        ONION_CHANNEL.to_string(),
        &ctx,
        CallOptions {
            allow_draining: false,
            optional: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await
    {
        refused(request, ProviderError::Refused(message)).await;
        return None;
    }
    let Some(patched) = ctx.response() else {
        refused(
            request,
            ProviderError::Internal("provider-request interceptor produced no response".into()),
        )
        .await;
        return None;
    };
    let patched: ProviderHttpRequest = match serde_json::from_slice(&patched) {
        Ok(patched) => patched,
        Err(err) => {
            refused(
                request,
                ProviderError::Internal(format!("invalid provider-request response: {err}")),
            )
            .await;
            return None;
        }
    };
    Some((patched.url, patched.headers, patched.body_json.into_bytes()))
}

/// The channel this request's packets go to.
fn sink_of(request: &ProviderStreamRequest) -> &str {
    &request.sink_channel
}

/// One frame's worth of deltas onto the sink as a single event.
async fn emit_batch(request: &ProviderStreamRequest, packets: Vec<ProviderDeltaPacket>) -> bool {
    emit_event(&ProviderStreamEvent::Batch(packets), sink_of(request)).await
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
    emit_event(&ProviderStreamEvent::Delta(packet), sink_of(request)).await
}

/// A turn that cannot continue: one failure event on the sink, naming the
/// stream, and the reader stops with the reason.
async fn refused(request: &ProviderStreamRequest, error: ProviderError) {
    let event = ProviderStreamEvent::Failed(ProviderStreamFailure {
        stream_id: request.stream_id.clone(),
        error,
    });
    emit_event(&event, sink_of(request)).await;
}

/// Push one stream event onto `sink` as bare JSON, marked `callback` so the
/// host keeps routing it to the instance whose stream it belongs to — a
/// draining instance across a swap, not the new one. The event gets its own
/// context: the inbound chain's request is not ours to overwrite.
async fn emit_event(event: &ProviderStreamEvent, sink: &str) -> bool {
    let request = match serde_json::to_vec(event) {
        Ok(request) => request,
        Err(_) => return false,
    };
    let ctx = Context::new();
    ctx.set_request(&request);
    bus::call(
        sink.to_string(),
        &ctx,
        CallOptions {
            allow_draining: true,
            optional: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await
    .is_ok()
}
