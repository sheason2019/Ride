//! The turn runner. The runtime hands it a fully-rendered turn and the sink its
//! events go to: every step the loop takes is emitted there, and the fold in
//! this module writes it into the document and stamps the moment it writes. An
//! overflowing window is folded inside the loop over its own prompt list, and
//! the run goes on without resting or starting another one. It still calls
//! tools through the extension chain, since that is a real component boundary.

use super::cancel::CancelReason;
use crate::engine::{Answer, CompactRequest, Event, Fold, RunOutcome, RunRequest};
use crate::ride::std_provider::types::{ContentBlock, PromptDelta, ToolCall, Usage};
use crate::turn::journal::FoldItem;
use futures::FutureExt;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

/// Run one turn to its end. Returns when the provider stream ends: completed,
/// `Cancelled`/`Detached` if stopped, `Failed` if the stream, a tool or a fold
/// refused. A full window is folded in place and the loop goes on.
///
/// Every step goes straight onto the run's fold queue: a streamed tool
/// increment from a machine module joins the same queue, so the document takes
/// them in the order they were queued.
pub(crate) async fn run(request: RunRequest, events: UnboundedSender<FoldItem>) -> RunOutcome {
    let run_id = request.run_id.clone();
    let mut cancel = super::cancel::begin(&run_id);
    let outcome = run_inner(request, &mut cancel, &events).await;
    super::cancel::forget(&run_id);
    outcome
}

#[allow(
    clippy::too_many_lines,
    reason = "one turn is one multi-round loop: stream, deltas, tools, repeat"
)]
async fn run_inner(
    request: RunRequest,
    cancel: &mut watch::Receiver<CancelReason>,
    events: &UnboundedSender<FoldItem>,
) -> RunOutcome {
    use crate::ride::std_provider::types::{Prompt, Role};
    // The request is taken apart here: the messages the turn grows are the
    // ones it reads, so no round clones the whole conversation to send it.
    // The run id and the sink stay for the events this loop emits.
    let RunRequest {
        run_id,
        agent_id,
        provider,
        model,
        mut messages,
        tools,
        compaction,
        vision,
        resolve,
        place,
        tool_output_sink,
        subagent,
    } = request;
    // The fold runs on the other end of this channel: an event a reader has
    // gone from is an event nobody will write, which is the run being torn
    // down.
    let emit = |event| {
        let _ = events.send(FoldItem::Event(event));
    };
    let ai = super::ai::AiProvider::new(provider.clone());
    let mut total_usage = Usage {
        input_tokens: None,
        output_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
    };
    // Folds of this run's own list: two at most, the second keeping no tail.
    let mut folds = 0;

    // The instructions are the loop's to ask for, once per run: every round
    // and every fold of this run goes on the same prompt.
    let instructions =
        match crate::network::system_prompt(&agent_id, subagent, compaction.context_window).await {
            Ok(prompt) => prompt,
            Err(error) => return RunOutcome::Failed(error),
        };
    messages.insert(0, instructions);

    // One round: a provider stream, then the tools it asked for. Repeat while
    // the model keeps calling tools, so a turn can be several steps long.
    'round: loop {
        if let Some(reason) = super::cancel::stopping(cancel) {
            return stopped(reason);
        }
        let stream = ai.stream(&model, &agent_id, &messages, &tools, false);
        futures::pin_mut!(stream);
        let mut peek = cancel.clone();

        let mut answer: Vec<ContentBlock> = Vec::new();
        let mut calls: Vec<ToolCall> = Vec::new();
        let mut usage = Usage {
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
        };
        let mut thinking_started = false;
        let mut thinking_ended = false;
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
                                // The window is full: fold this run's own list
                                // and go on. Two folds at most, the second
                                // keeping no tail; a third overflow is final.
                                if folds == 2 {
                                    return RunOutcome::Failed(
                                        "context still exceeds the model window after compaction".into(),
                                    );
                                }
                                folds += 1;
                                let mut fold_model = model.clone();
                                fold_model.effort = compaction.effort;
                                let request = CompactRequest {
                                    run_id: run_id.clone(),
                                    agent_id: agent_id.clone(),
                                    subagent,
                                    provider: provider.clone(),
                                    model: fold_model,
                                    prompts: Vec::new(),
                                    whole: folds == 2,
                                    answer_due: true,
                                    tools: tools.clone(),
                                    instructions: compaction.instructions.clone(),
                                    context_window: compaction.context_window,
                                };
                                match super::compact::compact_in_place(
                                    request,
                                    &mut messages,
                                    &mut peek,
                                )
                                .await
                                {
                                    Ok(Fold {
                                        summary,
                                        usage,
                                        kept_from,
                                    }) => {
                                        emit(Event::Compacted(Fold {
                                            summary,
                                            usage,
                                            kept_from,
                                        }));
                                    }
                                    Err(super::compact::Stopped::Cancelled) => {
                                        return RunOutcome::Cancelled;
                                    }
                                    Err(super::compact::Stopped::Detached) => {
                                        return RunOutcome::Detached;
                                    }
                                    Err(super::compact::Stopped::Failed(error)) => {
                                        return RunOutcome::Failed(error);
                                    }
                                }
                                continue 'round;
                            }
                            return RunOutcome::Failed(msg);
                        }
                    };
                if !started {
                    started = true;
                    emit(Event::AssistantStart);
                }
                // The boundary rule sees every delta — including the ones the
                // fold never hears about, like arguments and usage — so it
                // stays here instead of moving into the fold.
                let thinking = thinking_change(&delta, &mut thinking_started, &mut thinking_ended);
                if let PromptDelta::Usage(count) = delta {
                    usage.merge(count);
                }
                if let PromptDelta::ToolCallStop(ref mut call) = delta {
                    // Stamp the delta itself, not a copy: the same delta is
                    // handed to the fold below, and that is what lands in the
                    // document. A card then still renders after its bundle is
                    // uninstalled.
                    if call.display.is_none() {
                        call.display = tools
                            .iter()
                            .find(|spec| spec.name == call.name)
                            .and_then(|spec| spec.display.clone());
                    }
                    calls.push(call.clone());
                }
                // A thought's boundary is queued before the delta that closed
                // it, so the fold sees the mark before the prose it belongs to.
                match thinking {
                    ThinkingChange::Started => emit(Event::ThinkingStarted),
                    ThinkingChange::Ended => emit(Event::ThinkingEnded),
                    ThinkingChange::None => {}
                }
                // The fold keeps the text, the thinking and the whole tool
                // call; a start, an argument fragment or the goodbye only
                // shapes the answer here. Sending one would be a trip across
                // the bus for a reader that drops it — hundreds of them while
                // a tool call's arguments stream.
                if !matches!(
                    &delta,
                    PromptDelta::ToolCallStart(_)
                        | PromptDelta::ToolCallArgument(_)
                        | PromptDelta::Finish(_)
                ) {
                    emit(Event::Deltas(vec![delta.clone()]));
                }
                delta.fold_into(&mut answer);
                }
            }
        }
        total_usage.merge(usage);

        if started {
            emit(Event::AssistantDone(Answer {
                content: answer.clone(),
                usage,
            }));
        }

        if calls.is_empty() {
            return RunOutcome::Completed(total_usage);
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
            emit(Event::ToolStart(call.clone()));
            starts.push(call);
        }
        let calls = starts.into_iter().map(|call| {
            let session = agent_id.clone();
            let output_sink = tool_output_sink.clone();
            let resolve = resolve.clone();
            let place = place.clone();
            async move {
                crate::network::call_tool(
                    &resolve,
                    place.as_ref(),
                    call,
                    vision,
                    subagent,
                    output_sink.as_deref(),
                    &session,
                )
                .await
            }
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
            emit(Event::ToolDone(result.clone()));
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
fn stopped(reason: CancelReason) -> RunOutcome {
    match reason {
        CancelReason::Cancelled => RunOutcome::Cancelled,
        CancelReason::Detached => RunOutcome::Detached,
    }
}

/// Whether this delta opened or closed the round's thought, which opens once
/// and closes once: a later thinking delta never moves the start again. The
/// rule sees every delta, including those the fold never hears about, so it
/// stays in the loop.
#[derive(Debug, PartialEq, Eq)]
enum ThinkingChange {
    None,
    Started,
    Ended,
}

fn thinking_change(delta: &PromptDelta, started: &mut bool, ended: &mut bool) -> ThinkingChange {
    if matches!(delta, PromptDelta::Thinking(_)) {
        if *started {
            ThinkingChange::None
        } else {
            *started = true;
            ThinkingChange::Started
        }
    } else if *started && !*ended {
        *ended = true;
        ThinkingChange::Ended
    } else {
        ThinkingChange::None
    }
}

#[cfg(test)]
mod tests {
    use super::{ThinkingChange, is_context_overflow, thinking_change};
    use crate::ride::std_provider::types::{
        FinishReason, PromptDelta, Thinking, ToolCall, ToolCallArgument, ToolCallStart, Usage,
    };

    fn thinking_delta() -> PromptDelta {
        PromptDelta::Thinking(Thinking {
            text: "reasoning".into(),
            signature: None,
        })
    }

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

    #[test]
    fn a_thought_opens_once_however_many_thinking_deltas_follow() {
        let (mut started, mut ended) = (false, false);
        assert_eq!(
            thinking_change(&thinking_delta(), &mut started, &mut ended),
            ThinkingChange::Started
        );
        assert!(started);
        assert!(!ended);
        for _ in 0..3 {
            assert_eq!(
                thinking_change(&thinking_delta(), &mut started, &mut ended),
                ThinkingChange::None
            );
            assert!(started);
            assert!(!ended);
        }
    }

    #[test]
    fn the_next_delta_of_another_kind_closes_the_thought() {
        let others = [
            PromptDelta::Text("answer".into()),
            PromptDelta::Usage(Usage {
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
            }),
            PromptDelta::ToolCallStart(ToolCallStart {
                id: "call".into(),
                name: "bash".into(),
            }),
            PromptDelta::ToolCallArgument(ToolCallArgument {
                id: "call".into(),
                partial_json: "{}".into(),
            }),
            PromptDelta::ToolCallStop(ToolCall {
                id: "call".into(),
                name: "bash".into(),
                input_json: "{}".into(),
                display: None,
            }),
            PromptDelta::Finish(FinishReason::Stop),
        ];
        for delta in others {
            let (mut started, mut ended) = (false, false);
            assert_eq!(
                thinking_change(&thinking_delta(), &mut started, &mut ended),
                ThinkingChange::Started
            );
            assert_eq!(
                thinking_change(&delta, &mut started, &mut ended),
                ThinkingChange::Ended
            );
            assert!(started);
            assert!(ended);
        }
    }

    #[test]
    fn deltas_while_nothing_is_open_change_nothing() {
        let (mut started, mut ended) = (false, false);
        for delta in [
            PromptDelta::Text("answer".into()),
            PromptDelta::Usage(Usage {
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
            }),
            PromptDelta::Finish(FinishReason::Stop),
        ] {
            assert_eq!(
                thinking_change(&delta, &mut started, &mut ended),
                ThinkingChange::None
            );
            assert!(!started);
            assert!(!ended);
        }
    }

    #[test]
    fn thinking_then_writing_then_thinking_again_does_not_reopen() {
        let (mut started, mut ended) = (false, false);
        let deltas = [
            thinking_delta(),
            PromptDelta::Text("answer".into()),
            thinking_delta(),
            PromptDelta::Text("the rest".into()),
        ];
        let observed: Vec<_> = deltas
            .iter()
            .map(|delta| thinking_change(delta, &mut started, &mut ended))
            .collect();
        assert_eq!(
            observed,
            vec![
                ThinkingChange::Started,
                ThinkingChange::Ended,
                ThinkingChange::None,
                ThinkingChange::None,
            ]
        );
    }
}
