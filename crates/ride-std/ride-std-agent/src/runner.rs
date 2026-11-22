//! The stateless turn runner. A `run` frame carries a fully-rendered turn and
//! a sink channel; this module streams [`AgentRunEvent`]s to that sink, calls
//! tools, and answers once with an [`AgentRunOutcome`]. It owns no history and
//! no per-conversation task — the workspace keeps both.

use futures::FutureExt;
use ride_std_core::channel::{AgentRunEvent, AgentRunOutcome, AgentRunRequest};
use ride_std_core::frame::{CALLBACK, CancelReason};
use ride_std_core::types::{BusError, ContentBlock, PromptDelta, ToolCall, Usage};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::watch;

/// Why an in-flight run was told to stop: a person's cancel, or this module
/// tearing down with the process. The outcome tells the workspace which Loro
/// transition to make — `Cancelled` settles the run, `Detached` leaves it
/// `Answering` for a restart to resume.
static RUNS: LazyLock<Mutex<HashMap<String, watch::Sender<CancelReason>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Register a run id, returning the watch its loop listens on.
fn begin(run_id: &str) -> watch::Receiver<CancelReason> {
    let (cancel, rx) = watch::channel(CancelReason::Cancelled);
    RUNS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(run_id.to_string(), cancel);
    rx
}

/// Stop one run with `reason`. An id that already ended is a no-op.
fn stop(run_id: &str, reason: CancelReason) {
    if let Some(cancel) = RUNS.lock().unwrap_or_else(|e| e.into_inner()).get(run_id) {
        let _ = cancel.send(reason);
    }
}

/// Teardown: every run hands back `Detached` so the workspace leaves the
/// document saying `Answering` and resumes it after a restart.
pub(crate) fn detach_all() {
    for cancel in RUNS.lock().unwrap_or_else(|e| e.into_inner()).values() {
        let _ = cancel.send(CancelReason::Detached);
    }
}

/// Cancel one run by id, for `ride-std::agent::cancel`.
pub(crate) fn cancel(run_id: &str) {
    stop(run_id, CancelReason::Cancelled);
}

/// Whether a flag now says to stop, and with which reason.
fn stopping(rx: &watch::Receiver<CancelReason>) -> Option<CancelReason> {
    if rx.has_changed().unwrap_or(false) {
        Some(*rx.borrow())
    } else {
        None
    }
}

fn forget(run_id: &str) {
    RUNS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(run_id);
}

/// One bare JSON event frame onto the caller's sink, marked `CALLBACK`. The
/// await is the order: the next event leaves only after this one landed.
async fn emit(sink: &str, event: AgentRunEvent) -> Result<(), String> {
    use crate::ride::kernel::ride_network_host::{self, Context};
    let bytes = serde_json::to_vec(&event).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_value("frame", bytes.as_slice());
    ctx.set_value(CALLBACK, b"1".as_slice());
    ride_network_host::emit(sink.to_string(), &ctx).await
}

/// Run one turn to its end. Returns when the provider stream ends: completed,
/// or `NeedsCompaction` when the window is full, `Cancelled`/`Detached` if
/// stopped, `Failed` if the stream or a tool refused.
pub(crate) async fn run(request: AgentRunRequest) -> AgentRunOutcome {
    let run_id = request.run_id.clone();
    let sink = request.sink_channel.clone();
    let mut cancel = begin(&run_id);
    let outcome = run_inner(request, &mut cancel, &sink).await;
    forget(&run_id);
    outcome
}

#[allow(
    clippy::too_many_lines,
    reason = "one turn is one multi-round loop: stream, deltas, tools, repeat"
)]
async fn run_inner(
    request: AgentRunRequest,
    cancel: &mut watch::Receiver<CancelReason>,
    sink: &str,
) -> AgentRunOutcome {
    use ride_std_core::types::{Prompt, Role};
    let provider = crate::ai::AiProvider::new(request.provider.clone());
    let mut messages = request.messages.clone();
    let mut total_usage = Usage::default();

    // One round: a provider stream, then the tools it asked for. Repeat while
    // the model keeps calling tools, so a turn can be several steps long.
    loop {
        if let Some(reason) = stopping(cancel) {
            return stopped(reason);
        }
        let stream = provider.stream(
            &request.model,
            &request.session_id,
            messages.clone(),
            request.tools.clone(),
        );
        futures::pin_mut!(stream);
        let peek = cancel.clone();

        let mut answer: Vec<ContentBlock> = Vec::new();
        let mut calls: Vec<ToolCall> = Vec::new();
        let mut usage = Usage::default();
        let mut thinking_started: Option<chrono::DateTime<chrono::Utc>> = None;
        let mut thinking_ended: Option<chrono::DateTime<chrono::Utc>> = None;
        let mut started = false;

        loop {
            // A stop can arrive between frames — a held provider reply has no
            // next delta to wake the loop, so listen for the cancel too.
            let changed = cancel.changed().fuse();
            futures::pin_mut!(changed);
            futures::select_biased! {
                _ = changed => {
                    if let Some(reason) = stopping(&peek) {
                        return stopped(reason);
                    }
                    continue;
                }
                next_item = futures::StreamExt::next(&mut stream).fuse() => {
                    let Some(item) = next_item else { break };
                    let delta = match item {
                Ok(delta) => delta,
                Err(err) => {
                    return AgentRunOutcome::Failed {
                        error: BusError::internal(err.to_string()),
                    };
                }
            };
            if !started {
                started = true;
                if let Err(err) = emit(
                    sink,
                    AgentRunEvent::AssistantStart {
                        run_id: request.run_id.clone(),
                        at: chrono::Utc::now(),
                    },
                )
                .await
                {
                    return AgentRunOutcome::Failed {
                        error: BusError::internal(err),
                    };
                }
            }
            let thinking = fold_times(
                &delta,
                &mut thinking_started,
                &mut thinking_ended,
            );
            if let PromptDelta::Usage(count) = delta {
                usage.merge(count);
            }
            if let PromptDelta::ToolCallStop(call) = &delta {
                calls.push(call.clone());
            }
            // A thought opening closes no clock (`ended_at: None`); the one
            // giving way to prose closes it. The journal writes both onto the
            // draft so the UI's timer starts and stops at the real moments.
            if thinking != ThinkingChange::None
                && let Some(started_at) = thinking_started
            {
                let ended_at = if thinking == ThinkingChange::Ended {
                    thinking_ended
                } else {
                    None
                };
                if let Err(err) = emit(
                    sink,
                    AgentRunEvent::Thinking {
                        run_id: request.run_id.clone(),
                        started_at,
                        ended_at,
                    },
                )
                .await
                {
                    return AgentRunOutcome::Failed {
                        error: BusError::internal(err),
                    };
                }
            }
            if let Err(err) = emit(
                sink,
                AgentRunEvent::Delta {
                    run_id: request.run_id.clone(),
                    delta: delta.clone(),
                },
            )
            .await
            {
                return AgentRunOutcome::Failed {
                    error: BusError::internal(err),
                };
            }
                    delta.fold_into(&mut answer);
                }
            }
        }
        let round_usage = usage;
        total_usage.merge(round_usage);

        if started
            && let Err(err) = emit(
                sink,
                AgentRunEvent::AssistantDone {
                    run_id: request.run_id.clone(),
                    content: answer.clone(),
                    usage,
                    thinking_started_at: thinking_started,
                    thinking_ended_at: thinking_ended,
                },
            )
            .await
        {
            return AgentRunOutcome::Failed {
                error: BusError::internal(err),
            };
        }

        if calls.is_empty() {
            // A pure answer can also fill the window: hand it back for a
            // compaction before the turn ends, the way a tool round does.
            if window_full(&request, &round_usage) {
                return AgentRunOutcome::NeedsCompaction {
                    usage: total_usage,
                    answer_due: false,
                };
            }
            return AgentRunOutcome::Completed { usage: total_usage };
        }

        // Run the tools one by one, each result its own event, and collect the
        // results for the next round's request. ToolStart is awaited before
        // the call so the workspace persisted the Writing record first.
        let mut results = Vec::new();
        for call in calls {
            if let Some(reason) = stopping(cancel) {
                return stopped(reason);
            }
            let at = chrono::Utc::now();
            if let Err(err) = emit(
                sink,
                AgentRunEvent::ToolStart {
                    run_id: request.run_id.clone(),
                    call: call.clone(),
                    at,
                },
            )
            .await
            {
                return AgentRunOutcome::Failed {
                    error: BusError::internal(err),
                };
            }
            // A stop during a long tool call returns without waiting for it;
            // the tool keeps running under the kernel's own budget.
            let call_fut = crate::wire::call_tool(&request.session_id, call, at).fuse();
            futures::pin_mut!(call_fut);
            let changed = cancel.changed().fuse();
            futures::pin_mut!(changed);
            let result = futures::select_biased! {
                _ = changed => {
                    if let Some(reason) = stopping(&peek) {
                        return stopped(reason);
                    }
                    continue;
                }
                result = call_fut => result,
            };
            if let Err(err) = emit(
                sink,
                AgentRunEvent::ToolDone {
                    run_id: request.run_id.clone(),
                    result: result.clone(),
                },
            )
            .await
            {
                return AgentRunOutcome::Failed {
                    error: BusError::internal(err),
                };
            }
            results.push(ContentBlock::ToolResult(result));
        }

        // A full window hands the turn back for a compaction before another
        // round the model could not fit into.
        if window_full(&request, &round_usage) {
            return AgentRunOutcome::NeedsCompaction {
                usage: total_usage,
                answer_due: true,
            };
        }

        // The next round reads its own answer and the tool results it owes.
        messages.push(Prompt::new(Role::Assistant, answer));
        messages.push(Prompt::new(Role::ToolResult, results));
    }
}

/// Whether a round used enough of the window that another would be refused.
fn window_full(request: &AgentRunRequest, usage: &Usage) -> bool {
    request.context_window.is_some_and(|window| {
        let room = window.saturating_sub(window / 10);
        usage
            .prompt_tokens()
            .is_some_and(|tokens| tokens + request.model.max_output_tokens >= room)
    })
}

/// Map a cancel reason to the outcome the workspace acts on.
fn stopped(reason: CancelReason) -> AgentRunOutcome {
    match reason {
        CancelReason::Cancelled => AgentRunOutcome::Cancelled,
        CancelReason::Detached => AgentRunOutcome::Detached,
    }
}

/// Track when a thought began and gave way, for the Loro thinking marks.
#[derive(PartialEq, Eq)]
enum ThinkingChange {
    None,
    Started,
    Ended,
}

fn fold_times(
    delta: &PromptDelta,
    started: &mut Option<chrono::DateTime<chrono::Utc>>,
    ended: &mut Option<chrono::DateTime<chrono::Utc>>,
) -> ThinkingChange {
    if matches!(delta, PromptDelta::Thinking(_)) {
        if started.is_none() {
            *started = Some(chrono::Utc::now());
            ThinkingChange::Started
        } else {
            ThinkingChange::None
        }
    } else if started.is_some() && ended.is_none() {
        *ended = Some(chrono::Utc::now());
        ThinkingChange::Ended
    } else {
        ThinkingChange::None
    }
}
