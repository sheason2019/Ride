//! Pure multi-round turn loop over `ride-network` and prompt preparation.

use super::cancel::CancelReason;
use super::compact::{self, CompactRequest, Fold};
use crate::ride::std_agent::events::{
    AgentEvent, AssistantFinishedEvent, AssistantStartedEvent, CompactedEvent, DraftDeltaEvent,
    ThinkingMarkedEvent, ToolFinishedEvent, ToolStartedEvent,
};
use crate::ride::std_provider::types::{
    ContentBlock, Effort, Prompt, PromptDelta, Role, ToolCall, ToolSpec, Usage,
};
use futures::FutureExt;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::watch;
use uuid::Uuid;

pub(crate) struct RunRequest {
    pub(crate) run_id: String,
    pub(crate) agent_id: String,
    pub(crate) model: String,
    pub(crate) effort: Option<Effort>,
    pub(crate) max_output_tokens: u32,
    pub(crate) subagent: bool,
    pub(crate) vision: bool,
    pub(crate) context_window: Option<u32>,
    pub(crate) compact_effort: Option<Effort>,
    pub(crate) tools: Vec<ToolSpec>,
    pub(crate) tool_owners: Arc<HashMap<String, String>>,
    pub(crate) ids: Vec<String>,
    pub(crate) messages: Vec<Prompt>,
}

pub(crate) enum RunOutcome {
    Completed,
    Cancelled,
    Detached,
    Failed(String),
}

impl From<compact::Stopped> for RunOutcome {
    fn from(stopped: compact::Stopped) -> Self {
        match stopped {
            compact::Stopped::Cancelled => Self::Cancelled,
            compact::Stopped::Detached => Self::Detached,
            compact::Stopped::Failed(error) => Self::Failed(error),
        }
    }
}

pub(crate) async fn prepare_prompts(
    prompts: Vec<Prompt>,
    agent_id: &str,
    vision: bool,
) -> Vec<Prompt> {
    let mut out = Vec::with_capacity(prompts.len());
    for mut prompt in prompts {
        if compact::is_summary(&prompt) {
            let wrapped = compact::wrap_summary(&prompt.content);
            prompt.content = wrapped.content;
            prompt.extra_json = wrapped.extra_json;
        }
        out.push(prompt);
    }
    crate::entities::resolve_prompts(agent_id, out, vision).await
}

pub(crate) async fn run(request: RunRequest) -> RunOutcome {
    let run_id = request.run_id.clone();
    let mut cancel = super::cancel::begin(&run_id);
    let outcome = run_inner(request, &mut cancel).await;
    super::cancel::forget(&run_id);
    outcome
}

#[allow(
    clippy::too_many_lines,
    reason = "one turn is one multi-round loop: stream, deltas, tools, repeat"
)]
async fn run_inner(request: RunRequest, cancel: &mut watch::Receiver<CancelReason>) -> RunOutcome {
    let RunRequest {
        run_id,
        agent_id,
        model,
        effort,
        max_output_tokens,
        subagent,
        vision,
        context_window,
        compact_effort,
        tools,
        tool_owners,
        mut ids,
        mut messages,
    } = request;
    let mut folds = 0;

    let instructions = crate::bus::system_prompt(&agent_id, subagent, context_window).await;
    messages.insert(0, instructions);

    'round: loop {
        if let Some(reason) = super::cancel::stopping(cancel) {
            return stopped(reason);
        }
        let mut stream =
            crate::bus::stream_provider(&model, effort, &agent_id, &messages, &tools, false);
        let mut peek = cancel.clone();

        let mut answer: Vec<ContentBlock> = Vec::new();
        let mut calls: Vec<ToolCall> = Vec::new();
        let mut usage = Usage::ZERO;
        let mut thinking_started = false;
        let mut thinking_ended = false;
        let mut thinking_started_at: Option<String> = None;
        let mut thinking_ended_at: Option<String> = None;
        let mut writing_id: Option<String> = None;

        loop {
            let changed = cancel.changed().fuse();
            futures::pin_mut!(changed);
            futures::select_biased! {
                _ = changed => {
                    if let Some(reason) = super::cancel::stopping(&peek) {
                        return stopped(reason);
                    }
                    continue;
                }
                next_item = stream.next().fuse() => {
                    let Some(item) = next_item else { break };
                    let mut delta = match item {
                        Ok(delta) => delta,
                        Err(msg) => {
                            if writing_id.is_none() && is_context_overflow(&msg) {
                                if folds == 2 {
                                    return RunOutcome::Failed(
                                        "context still exceeds the model window after compaction"
                                            .into(),
                                    );
                                }
                                folds += 1;
                                let pre_history = messages.get(1..).unwrap_or(&[]).to_vec();
                                let compact_req = CompactRequest {
                                    run_id: run_id.clone(),
                                    agent_id: agent_id.clone(),
                                    subagent,
                                    model: model.clone(),
                                    effort: compact_effort,
                                    max_output_tokens,
                                    prompts: Vec::new(),
                                    whole: folds == 2,
                                    answer_due: true,
                                    tools: tools.clone(),
                                    instructions: compact::COMPACTION.to_string(),
                                    context_window,
                                };
                                match compact::compact_in_place(
                                    compact_req,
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
                                        let kept_id = kept_from.and_then(|at| ids.get(at).cloned());
                                        let compact_id = Uuid::now_v7().to_string();
                                        let content = compact::summary_with_facts(
                                            &agent_id,
                                            &pre_history,
                                            summary,
                                        )
                                        .await;
                                        crate::bus::emit_event(&AgentEvent::Compacted(
                                            CompactedEvent {
                                                agent_id: agent_id.clone(),
                                                id: compact_id.clone(),
                                                content,
                                                kept_from: kept_id,
                                                usage: usage.counted().then_some(usage),
                                                created_at: crate::now_rfc3339(),
                                            },
                                        ))
                                        .await;
                                        let mut next_ids = vec![compact_id];
                                        if let Some(at) = kept_from
                                            && at <= ids.len()
                                        {
                                            next_ids.extend_from_slice(&ids[at..]);
                                        }
                                        ids = next_ids;
                                    }
                                    Err(stopped) => return stopped.into(),
                                }
                                continue 'round;
                            }
                            return stopped_or_failed(msg);
                        }
                    };
                    if writing_id.is_none() {
                        let id = Uuid::now_v7().to_string();
                        writing_id = Some(id.clone());
                        crate::bus::emit_event(&AgentEvent::AssistantStarted(
                            AssistantStartedEvent {
                                agent_id: agent_id.clone(),
                                id,
                                created_at: crate::now_rfc3339(),
                            },
                        ))
                        .await;
                    }
                    let thinking =
                        thinking_change(&delta, &mut thinking_started, &mut thinking_ended);
                    if let PromptDelta::Usage(count) = delta {
                        usage.merge(count);
                    }
                    if let PromptDelta::ToolCallStop(ref mut call) = delta {
                        if call.display.is_none() {
                            call.display = tools
                                .iter()
                                .find(|spec| spec.name == call.name)
                                .and_then(|spec| spec.display.clone());
                        }
                        calls.push(call.clone());
                    }
                    match thinking {
                        ThinkingChange::Started => {
                            thinking_started_at = Some(crate::now_rfc3339());
                            crate::bus::emit_event(&AgentEvent::ThinkingMarked(
                                ThinkingMarkedEvent {
                                    agent_id: agent_id.clone(),
                                    started_at: thinking_started_at.clone(),
                                    ended_at: None,
                                },
                            ))
                            .await;
                        }
                        ThinkingChange::Ended => {
                            thinking_ended_at = Some(crate::now_rfc3339());
                            crate::bus::emit_event(&AgentEvent::ThinkingMarked(
                                ThinkingMarkedEvent {
                                    agent_id: agent_id.clone(),
                                    started_at: thinking_started_at.clone(),
                                    ended_at: thinking_ended_at.clone(),
                                },
                            ))
                            .await;
                        }
                        ThinkingChange::None => {}
                    }
                    if !matches!(
                        &delta,
                        PromptDelta::ToolCallStart(_) | PromptDelta::Finish(_)
                    ) {
                        crate::bus::emit_event(&AgentEvent::DraftDelta(DraftDeltaEvent {
                            agent_id: agent_id.clone(),
                            delta: delta.clone(),
                        }))
                        .await;
                    }
                    delta.fold_into(&mut answer);
                }
            }
        }

        if let Some(id) = writing_id.take() {
            if thinking_started && !thinking_ended {
                thinking_ended_at = Some(crate::now_rfc3339());
            }
            crate::bus::emit_event(&AgentEvent::AssistantFinished(AssistantFinishedEvent {
                agent_id: agent_id.clone(),
                id: id.clone(),
                content: answer.clone(),
                usage: usage.counted().then_some(usage),
                thinking_started_at,
                thinking_ended_at,
            }))
            .await;
            ids.push(id);
        }

        if calls.is_empty() {
            return RunOutcome::Completed;
        }

        let mut starts = Vec::with_capacity(calls.len());
        let mut tool_records = Vec::with_capacity(calls.len());
        for call in calls {
            if let Some(reason) = super::cancel::stopping(cancel) {
                return stopped(reason);
            }
            let record_id = Uuid::now_v7().to_string();
            let started_at = crate::now_rfc3339();
            crate::bus::emit_event(&AgentEvent::ToolStarted(ToolStartedEvent {
                agent_id: agent_id.clone(),
                id: record_id.clone(),
                call_id: call.id.clone(),
                name: call.name.clone(),
                created_at: started_at.clone(),
            }))
            .await;
            tool_records.push((record_id, started_at));
            starts.push(call);
        }

        let running_calls = starts.into_iter().map(|call| {
            let session = agent_id.clone();
            let owners = Arc::clone(&tool_owners);
            async move {
                let owner = owners.get(&call.name).map(String::as_str);
                crate::bus::call_tool(call, vision, subagent, &session, owner).await
            }
        });
        let mut running = Box::pin(futures::future::join_all(running_calls).fuse());
        let mut changed = Box::pin(cancel.changed().fuse());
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
        let first_id = tool_records.first().map(|(id, _)| id.clone());
        for (mut result, (record_id, started_at)) in completed.into_iter().zip(tool_records) {
            let ended_at = crate::now_rfc3339();
            crate::bus::emit_event(&AgentEvent::ToolFinished(ToolFinishedEvent {
                agent_id: agent_id.clone(),
                id: record_id,
                call_id: result.tool_use_id.clone(),
                name: result.name.clone(),
                content: result.content.clone(),
                is_error: result.is_error,
                ended_at: ended_at.clone(),
            }))
            .await;
            result.started_at = Some(started_at);
            result.ended_at = Some(ended_at);
            results.push(ContentBlock::ToolResult(result));
        }
        if let Some(first_id) = first_id {
            ids.push(first_id);
        }

        let tool_prompt = prepare_prompts(
            vec![Prompt::new(Role::ToolResult, results)],
            &agent_id,
            vision,
        )
        .await;
        messages.push(Prompt::new(Role::Assistant, answer));
        messages.extend(tool_prompt);
    }
}

fn stopped_or_failed(message: String) -> RunOutcome {
    if crate::is_retiring() {
        RunOutcome::Detached
    } else {
        RunOutcome::Failed(message)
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

fn stopped(reason: CancelReason) -> RunOutcome {
    match reason {
        CancelReason::Cancelled => RunOutcome::Cancelled,
        CancelReason::Detached => RunOutcome::Detached,
    }
}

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
        FinishReason, PromptDelta, Thinking, ToolCall, ToolCallStart, Usage,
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
            PromptDelta::Usage(Usage::ZERO),
            PromptDelta::ToolCallStart(ToolCallStart {
                id: "call".into(),
                name: "bash".into(),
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
            PromptDelta::Usage(Usage::ZERO),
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

    #[test]
    fn now_rfc3339_formats_millisecond_precision() {
        let ts = crate::now_rfc3339();
        let parsed = chrono::DateTime::parse_from_rfc3339(&ts).expect("valid RFC3339");
        assert!(ts.ends_with('Z'), "expected UTC Z suffix, got {ts}");
        assert!(ts.contains('.'), "expected millisecond fraction, got {ts}");
        assert_eq!(ts.len(), 24, "expected YYYY-MM-DDTHH:MM:SS.sssZ, got {ts}");
        assert_eq!(
            parsed.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            ts
        );
    }
}
