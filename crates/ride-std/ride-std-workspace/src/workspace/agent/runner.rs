//! The turn runner. The workspace hands it a fully-rendered turn and the host
//! that owns the document; every streamed event is folded straight into that
//! host, so no run state travels by id over a bus. It still calls tools through
//! the extension chain, since that is a real component boundary.

use crate::workspace::conversation::RuntimeHost;
use futures::FutureExt;
use ride_std_core::channel::{AgentRunEvent, AgentRunOutcome, AgentRunRequest};
use ride_std_core::frame::CancelReason;
use ride_std_core::types::{BusError, ContentBlock, PromptDelta, ToolCall, Usage};
use tokio::sync::watch;

/// Fold one event into the document. The await is the order: the next event
/// lands only after this one was written, which is what keeps a streamed draft
/// readable from the first token.
async fn emit(host: &RuntimeHost, event: AgentRunEvent) -> Result<(), String> {
    host.fold_run_event(&event).await;
    Ok(())
}

/// Run one turn to its end. Returns when the provider stream ends: completed,
/// or `NeedsCompaction` when the window is full, `Cancelled`/`Detached` if
/// stopped, `Failed` if the stream or a tool refused.
pub(crate) async fn run(request: AgentRunRequest, host: RuntimeHost) -> AgentRunOutcome {
    let run_id = request.run_id.clone();
    let mut cancel = super::cancel::begin(&run_id);
    let outcome = run_inner(request, &mut cancel, &host).await;
    super::cancel::forget(&run_id);
    outcome
}

#[allow(
    clippy::too_many_lines,
    reason = "one turn is one multi-round loop: stream, deltas, tools, repeat"
)]
async fn run_inner(
    request: AgentRunRequest,
    cancel: &mut watch::Receiver<CancelReason>,
    host: &RuntimeHost,
) -> AgentRunOutcome {
    use ride_std_core::types::{Prompt, Role};
    // The request is taken apart here: the messages the turn grows are the
    // ones it reads, so no round clones the whole conversation to send it.
    let AgentRunRequest {
        run_id,
        session_id,
        provider,
        model,
        mut messages,
        tools,
        vision,
        tool_output_sink,
        ..
    } = request;
    let ai = super::ai::AiProvider::new(provider);
    let mut total_usage = Usage::default();

    // One round: a provider stream, then the tools it asked for. Repeat while
    // the model keeps calling tools, so a turn can be several steps long.
    loop {
        if let Some(reason) = super::cancel::stopping(cancel) {
            return stopped(reason);
        }
        let stream = ai.stream(&model, &session_id, &messages, &tools, false);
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
                    if let Some(reason) = super::cancel::stopping(&peek) {
                        return stopped(reason);
                    }
                    continue;
                }
                next_item = futures::StreamExt::next(&mut stream).fuse() => {
                    let Some(item) = next_item else { break };
                    let mut delta = match item {
                Ok(delta) => delta,
                Err(err) => {
                    let msg = err.to_string();
                    if !started && is_context_overflow(&msg) {
                        return AgentRunOutcome::NeedsCompaction {
                            usage: total_usage,
                            answer_due: true,
                        };
                    }
                    return AgentRunOutcome::Failed {
                        error: BusError::internal(msg),
                    };
                }
            };
            if !started {
                started = true;
                if let Err(err) = emit(
                    host,
                    AgentRunEvent::AssistantStart {
                        run_id: run_id.clone(),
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
            if let PromptDelta::ToolCallStop(ref mut call) = delta {
                // Stamp the delta itself, not a copy: the same delta is emitted
                // to the journal below, and that is what lands in the document.
                // A card then still renders after its bundle is uninstalled.
                if call.display.is_none() {
                    call.display = tools
                        .iter()
                        .find(|spec| spec.name == call.name)
                        .and_then(|spec| spec.display.clone());
                }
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
                    host,
                    AgentRunEvent::Thinking {
                        run_id: run_id.clone(),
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
            // The workspace's fold keeps the text, the thinking and the whole
            // tool call; a start, an argument fragment or the goodbye only
            // shapes the answer here. Sending one would be a trip across the
            // bus for a reader that drops it — hundreds of them while a tool
            // call's arguments stream.
            if !matches!(
                &delta,
                PromptDelta::ToolCallStart(_)
                    | PromptDelta::ToolCallArgument(_)
                    | PromptDelta::Finish(_)
            ) && let Err(err) = emit(
                host,
                AgentRunEvent::Delta {
                    run_id: run_id.clone(),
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
        total_usage.merge(usage);

        if started
            && let Err(err) = emit(
                host,
                AgentRunEvent::AssistantDone {
                    run_id: run_id.clone(),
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
            return AgentRunOutcome::Completed { usage: total_usage };
        }

        // Persist every Writing record before any call starts. A `ToolDone`
        // rewrites the record its call id opened, so the calls can run in
        // parallel without one overwriting another's slot; `join_all` still
        // hands the results back in the order the model asked for them.
        let mut starts = Vec::with_capacity(calls.len());
        for call in calls {
            if let Some(reason) = super::cancel::stopping(cancel) {
                return stopped(reason);
            }
            let at = chrono::Utc::now();
            if let Err(err) = emit(
                host,
                AgentRunEvent::ToolStart {
                    run_id: run_id.clone(),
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
            starts.push((at, call));
        }
        let calls = starts.into_iter().map(|(at, call)| {
            let session = session_id.clone();
            let sink = tool_output_sink.clone();
            async move { super::wire::call_tool(&session, call, at, vision, sink.as_deref()).await }
        });
        let mut running = Box::pin(futures::future::join_all(calls).fuse());
        let mut changed = Box::pin(cancel.changed().fuse());
        // A stop during long calls returns without waiting for them; the tools
        // keep running under the kernel's own budget.
        let completed = futures::select_biased! {
            _ = changed => {
                if let Some(reason) = super::cancel::stopping(&peek) {
                    return stopped(reason);
                }
                running.await
            }
            done = running => done,
        };

        let mut results = Vec::with_capacity(completed.len());
        for result in completed {
            if let Err(err) = emit(
                host,
                AgentRunEvent::ToolDone {
                    run_id: run_id.clone(),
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

        // The next round reads its own answer and the tool results it owes.
        messages.push(Prompt::new(Role::Assistant, answer));
        messages.push(Prompt::new(Role::ToolResult, results));
    }
}

/// Whether a provider error says the prompt exceeded the model's context
/// window. Deliberately narrow: rate and throughput limits are not overflows.
pub(crate) fn is_context_overflow(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "context_length_exceeded",
        "context window",
        "context length",
        "maximum context length",
        "prompt is too long",
        "input is too long",
        "input tokens exceed",
        "token count exceeds",
        "exceeds the maximum number of tokens",
        "too many tokens",
        "request too large",
        "max_tokens_exceeded",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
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

#[cfg(test)]
mod tests {
    use super::is_context_overflow;

    #[test]
    fn provider_overflow_errors_are_recognised() {
        for message in [
            "This model's maximum context length is 128000 tokens",
            "context_length_exceeded",
            "prompt is too long: 210000 tokens > 200000 maximum",
            "The input token count exceeds the maximum number of tokens allowed",
            "Range of input length should be [1, 131072], input is too long",
        ] {
            assert!(is_context_overflow(message), "overflow: {message}");
        }
    }

    #[test]
    fn other_provider_errors_are_not_overflows() {
        for message in [
            "rate_limit_exceeded",
            "HTTP 429: Too Many Requests",
            "invalid_api_key",
            "connection reset",
        ] {
            assert!(!is_context_overflow(message), "not overflow: {message}");
        }
    }
}
