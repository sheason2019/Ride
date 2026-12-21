//! Provider streaming turn handler backed directly by `ride:kernel/bus`
//! multi-reply streaming queries (`d.reply_chunk` / `d.wait_cancelled`).

use std::sync::LazyLock;

use futures::{FutureExt, StreamExt};
use tokio::sync::watch;

use crate::http::HttpSseRequest;
use crate::protocol::{Protocol, ToolCalls};
use crate::ride::kernel::bus::Delivery;
use crate::ride::std_provider::provider::ProviderStreamRequest;
use crate::ride::std_provider::types::{FinishReason, PromptDelta};

/// One provider turn: HTTP SSE translated directly into `reply_chunk` frames.
pub(crate) const STREAM_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#stream";

static SHUTDOWN: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::channel(false).0);

/// Signals all in-flight provider streams to stop cleanly during teardown.
pub(crate) fn cancel_all() {
    let _ = SHUTDOWN.send(true);
}

/// Handles one streaming query on `STREAM_CHANNEL`.
/// Dropping the caller's `StreamReader` fires `d.wait_cancelled()`, dropping
/// the upstream HTTP SSE stream immediately.
pub(crate) async fn handle_stream(d: Delivery) {
    let request: ProviderStreamRequest = match serde_json::from_slice(&d.payload()) {
        Ok(req) => req,
        Err(err) => {
            d.fail(&err.to_string());
            return;
        }
    };
    let (provider_cfg, model_cfg) =
        match crate::control::resolve_stream_model(&request.model, request.effort) {
            Ok(resolved) => resolved,
            Err(err) => {
                d.fail(&err);
                return;
            }
        };
    let protocol = Protocol::new(&provider_cfg);
    let (url, headers, body_json) = protocol.http_spec(
        &model_cfg,
        &request.session_id,
        &request.prompts,
        &request.tools,
        request.disable_tools,
    );
    let mut calls = ToolCalls::default();
    let mut sse = crate::http::sse_stream(HttpSseRequest {
        url,
        headers,
        body: body_json.into_bytes(),
    });
    let mut shutdown_rx = SHUTDOWN.subscribe();
    if *shutdown_rx.borrow() {
        d.fail("provider module is shutting down");
        return;
    }
    let cancelled = d.wait_cancelled().fuse();
    let shutdown = shutdown_rx.changed().fuse();
    futures::pin_mut!(cancelled);
    futures::pin_mut!(shutdown);

    loop {
        futures::select_biased! {
            _ = cancelled => return,
            _ = shutdown => {
                d.fail("provider module is shutting down");
                return;
            }
            frame = sse.next().fuse() => match frame {
                Some(Ok(data)) => {
                    let step = match protocol.step_frame(&mut calls, &data) {
                        Ok(step) => step,
                        Err(err) => {
                            d.fail(&err.to_string());
                            return;
                        }
                    };
                    if !step.deltas.is_empty() && !send_deltas(&d, &step.deltas) {
                        return;
                    }
                    if step.done {
                        break;
                    }
                }
                Some(Err(err)) => {
                    d.fail(&err);
                    return;
                }
                None => break,
            }
        }
    }

    let mut tail = calls.stop_all();
    tail.push(PromptDelta::Finish(FinishReason::Stop));
    let _ = send_deltas(&d, &tail);
    d.reply(&[]);
}

fn send_deltas(d: &Delivery, deltas: &[PromptDelta]) -> bool {
    let Ok(bytes) = serde_json::to_vec(deltas) else {
        return false;
    };
    d.reply_chunk(&bytes).is_ok()
}
