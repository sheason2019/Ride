//! Pure multi-round turn loop over `ride-network`, plus prompt preparation and
//! deterministic `#[info(...)]` rendering.

use super::cancel::CancelReason;
use super::compact::{self, CompactRequest, Fold};
use crate::Extra;
use crate::ride::std_agent::events::{
    AgentEvent, AssistantFinishedEvent, AssistantStartedEvent, CompactedEvent, DraftDeltaEvent,
    ThinkingMarkedEvent, ToolFinishedEvent, ToolStartedEvent,
};
use crate::ride::std_provider::types::{
    ContentBlock, Effort, ModelConfig, Prompt, PromptDelta, ProviderConfig, Role, ToolCall,
    ToolSpec, Usage,
};
use futures::FutureExt;
use tokio::sync::watch;
use uuid::Uuid;

pub(crate) struct RunRequest {
    pub(crate) run_id: String,
    pub(crate) agent_id: String,
    pub(crate) provider: ProviderConfig,
    pub(crate) model: ModelConfig,
    pub(crate) subagent: bool,
    pub(crate) vision: bool,
    pub(crate) context_window: Option<u32>,
    pub(crate) compact_effort: Option<Effort>,
    pub(crate) tools: Vec<ToolSpec>,
    pub(crate) ids: Vec<String>,
    pub(crate) messages: Vec<Prompt>,
}

pub(crate) enum RunOutcome {
    Completed,
    Cancelled,
    Detached,
    Failed(String),
}

pub(crate) fn render_info_lines(prompts: &mut [Prompt]) -> bool {
    let mut rendered = false;
    for prompt in prompts.iter_mut() {
        if prompt.role == Role::System || prompt.extra().is_empty() || compact::is_summary(prompt) {
            continue;
        }
        let Ok(json_text) = serde_json::to_string(&prompt.extra()) else {
            continue;
        };
        prompt
            .content
            .insert(0, ContentBlock::Text(format!("#[info({json_text})]")));
        prompt.set_extra(&Extra::new());
        rendered = true;
    }
    rendered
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
    render_info_lines(&mut out);
    crate::bus::resolve_media(agent_id, out, vision).await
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
        provider,
        model,
        subagent,
        vision,
        context_window,
        compact_effort,
        tools,
        mut ids,
        mut messages,
    } = request;
    let mut folds = 0;

    let instructions = match crate::bus::system_prompt(&agent_id, subagent, context_window).await {
        Ok(prompt) => prompt,
        Err(error) => return stopped_or_failed(error),
    };
    messages.insert(0, instructions);

    'round: loop {
        if let Some(reason) = super::cancel::stopping(cancel) {
            return stopped(reason);
        }
        let mut stream =
            crate::bus::stream_provider(&provider, &model, &agent_id, &messages, &tools, false);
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
                                let mut fold_model = model.clone();
                                fold_model.effort = compact_effort;
                                let pre_history = messages.get(1..).unwrap_or(&[]).to_vec();
                                let compact_req = CompactRequest {
                                    run_id: run_id.clone(),
                                    agent_id: agent_id.clone(),
                                    subagent,
                                    provider: provider.clone(),
                                    model: fold_model,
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
                                    Err(compact::Stopped::Cancelled) => {
                                        return RunOutcome::Cancelled;
                                    }
                                    Err(compact::Stopped::Detached) => {
                                        return RunOutcome::Detached;
                                    }
                                    Err(compact::Stopped::Failed(error)) => {
                                        return RunOutcome::Failed(error);
                                    }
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
                        PromptDelta::ToolCallStart(_)
                            | PromptDelta::ToolCallArgument(_)
                            | PromptDelta::Finish(_)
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
        let mut tool_record_ids = Vec::with_capacity(calls.len());
        for call in calls {
            if let Some(reason) = super::cancel::stopping(cancel) {
                return stopped(reason);
            }
            let record_id = Uuid::now_v7().to_string();
            crate::bus::emit_event(&AgentEvent::ToolStarted(ToolStartedEvent {
                agent_id: agent_id.clone(),
                id: record_id.clone(),
                call_id: call.id.clone(),
                name: call.name.clone(),
                created_at: crate::now_rfc3339(),
            }))
            .await;
            tool_record_ids.push(record_id);
            starts.push(call);
        }

        let running_calls = starts.into_iter().map(|call| {
            let session = agent_id.clone();
            async move { crate::bus::call_tool(call, vision, subagent, &session).await }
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
        for (result, record_id) in completed.into_iter().zip(tool_record_ids.iter()) {
            crate::bus::emit_event(&AgentEvent::ToolFinished(ToolFinishedEvent {
                agent_id: agent_id.clone(),
                id: record_id.clone(),
                call_id: result.tool_use_id.clone(),
                name: result.name.clone(),
                content: result.content.clone(),
                is_error: result.is_error,
                ended_at: crate::now_rfc3339(),
            }))
            .await;
            results.push(ContentBlock::ToolResult(result));
        }
        if let Some(first_id) = tool_record_ids.into_iter().next() {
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
    use super::{ThinkingChange, is_context_overflow, render_info_lines, thinking_change};
    use crate::Extra;
    use crate::ride::std_provider::types::{
        ContentBlock, FinishReason, Prompt, PromptDelta, Role, Thinking, ToolCall,
        ToolCallArgument, ToolCallStart, Usage,
    };
    use serde_json::json;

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
    fn render_info_lines_prepends_deterministic_json_and_clears_extra() {
        let mut extra = Extra::new();
        extra.insert("time".into(), json!("2026-01-01T00:00:00Z"));
        extra.insert("source".into(), json!("user"));
        let mut p = Prompt::new(Role::User, vec![ContentBlock::Text("hello".into())]);
        p.set_extra(&extra);
        let mut prompts = vec![p];
        assert!(render_info_lines(&mut prompts));
        assert_eq!(
            prompts[0].content.first(),
            Some(&ContentBlock::Text(
                r#"#[info({"source":"user","time":"2026-01-01T00:00:00Z"})]"#.into()
            ))
        );
        assert!(prompts[0].extra().is_empty());
        assert!(!render_info_lines(&mut prompts));
    }

    #[test]
    fn render_info_lines_skips_system_and_compaction() {
        let mut extra = Extra::new();
        extra.insert("kind".into(), json!("compaction"));
        let mut p1 = Prompt::new(Role::System, vec![ContentBlock::Text("sys".into())]);
        p1.set_extra(&extra);
        let mut p2 = Prompt::new(Role::User, vec![ContentBlock::Text("sum".into())]);
        p2.set_extra(&extra);
        let mut prompts = vec![p1, p2];
        assert!(!render_info_lines(&mut prompts));
    }
}
