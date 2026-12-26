//! `ride-network` bus helpers, provider delta routing, targeted tool calls,
//! in-process event projection, and coarse `ride-std::agent::event` publishing.

use crate::contract::AgentEvent;
use crate::contract::ProviderStreamRequest;
use crate::contract::{
    AssistantAnnotateRequest, AssistantAnnotateResponse, CompactionFactsRequest,
    CompactionFactsResponse, InstructionRequest, InstructionResponse, InstructionSection,
    PromptIngestRequest, PromptIngestResponse, ToolAnnotateRequest, ToolAnnotateResponse,
    ToolCatalogRequest, ToolCatalogResponse, ToolExecuteRequest, ToolExecuteResponse,
};
use crate::contract::{
    ContentBlock, Effort, Prompt, PromptDelta, Role, ToolCall, ToolResult, ToolResultBlock,
    ToolSpec,
};
use crate::ride::kernel::bus::{
    self, CongestionControl, Priority, PublishOptions, PublishTarget, RequestNode, RequestOptions,
};
use crate::storage::types::{event_agent_id, is_coarse_event};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, RwLock};
use wit_bindgen::StreamReader;

pub(crate) type EventHook =
    Arc<dyn Fn(AgentEvent) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

static EVENT_HOOK: LazyLock<RwLock<Option<EventHook>>> = LazyLock::new(|| RwLock::new(None));

pub(crate) fn set_event_hook(hook: Option<EventHook>) {
    *EVENT_HOOK.write().unwrap_or_else(|e| e.into_inner()) = hook;
}

const AGENT_EVENT: &str = crate::contract::channels::AGENT_EVENTS_BUS;
const INSTRUCTION: &str = crate::contract::channels::AGENT_EXT_INSTRUCTION;
const IDENTITY: &str = "你是 Ride 中的一个智能体。Ride 是一个多智能体工作区运行时。\n思考和推理过程使用中文；工具名、参数名、协议标记和输出格式保持原样。";
const PROMPT_INGEST: &str = crate::contract::channels::AGENT_EXT_PROMPT_INGEST;
const TOOL_CATALOG: &str = crate::contract::channels::AGENT_EXT_TOOL_CATALOG;
const TOOL_EXECUTE: &str = "agent/ext/tool-execute";
const TOOL_OUTPUT: &str = crate::contract::channels::AGENT_EXT_TOOL_OUTPUT;
const TOOL_ANNOTATE: &str = crate::contract::channels::AGENT_EXT_TOOL_ANNOTATE;
const ASSISTANT_ANNOTATE: &str = crate::contract::channels::AGENT_EXT_ASSISTANT_ANNOTATE;
const COMPACTION_FACTS: &str = crate::contract::channels::AGENT_EXT_COMPACTION_FACTS;
const STREAM_CHANNEL: &str = crate::contract::channels::PROVIDER_LLM_STREAM;

/// Streaming provider turn backed directly by `bus::request_stream`.
/// Dropping `ProviderStream` drops the underlying `StreamReader`, triggering
/// `d.wait_cancelled()` in `ride-std-provider` and aborting the HTTP SSE stream.
pub(crate) struct ProviderStream {
    pending_request: Option<Vec<u8>>,
    stream: Option<StreamReader<Result<Vec<u8>, String>>>,
    buffered: VecDeque<PromptDelta>,
    finished: bool,
}

impl ProviderStream {
    pub(crate) async fn next(&mut self) -> Option<Result<PromptDelta, String>> {
        if let Some(delta) = self.buffered.pop_front() {
            if matches!(delta, PromptDelta::Finish(_)) {
                self.finished = true;
            }
            return Some(Ok(delta));
        }
        if self.finished {
            return None;
        }
        if self.stream.is_none() {
            let frame = self.pending_request.take()?;
            match bus::request_stream(
                STREAM_CHANNEL.to_string(),
                frame,
                RequestOptions {
                    node: RequestNode::Local,
                    allow_draining: false,
                    target: None,
                    timeout_ms: None,
                    trace_id: None,
                },
            )
            .await
            {
                Ok(reader) => self.stream = Some(reader),
                Err(err) => {
                    self.finished = true;
                    return Some(Err(err));
                }
            }
        }
        loop {
            let item = self.stream.as_mut()?.next().await;
            match item {
                Some(Ok(bytes)) => {
                    let deltas: Vec<PromptDelta> = match serde_json::from_slice(&bytes) {
                        Ok(list) => list,
                        Err(err) => {
                            self.finished = true;
                            return Some(Err(format!("invalid provider stream chunk: {err}")));
                        }
                    };
                    if deltas.is_empty() {
                        continue;
                    }
                    self.buffered.extend(deltas);
                    if let Some(delta) = self.buffered.pop_front() {
                        if matches!(delta, PromptDelta::Finish(_)) {
                            self.finished = true;
                        }
                        return Some(Ok(delta));
                    }
                }
                Some(Err(err)) => {
                    self.finished = true;
                    return Some(Err(err));
                }
                None => {
                    self.stream = None;
                    if !self.finished {
                        self.finished = true;
                        return Some(Err("the provider stream ended without its goodbye".into()));
                    }
                    return None;
                }
            }
        }
    }
}

fn req_opts() -> RequestOptions {
    RequestOptions {
        node: RequestNode::Local,
        allow_draining: false,
        target: None,
        timeout_ms: None,
        trace_id: None,
    }
}

pub(crate) fn stream_provider(
    model: &str,
    effort: Option<Effort>,
    agent_id: &str,
    prompts: &[Prompt],
    tools: &[ToolSpec],
    disable_tools: bool,
) -> ProviderStream {
    let request = ProviderStreamRequest {
        session_id: agent_id.to_string(),
        model: model.to_string(),
        effort,
        prompts: prompts.to_vec(),
        tools: tools.to_vec(),
        disable_tools,
    };
    let pending_request = serde_json::to_vec(&request).ok();
    ProviderStream {
        pending_request,
        stream: None,
        buffered: VecDeque::new(),
        finished: false,
    }
}

/// Notifies the registered in-process event hook and publishes coarse events
/// onto `agent#event` without re-projecting onto `storage`.
pub(crate) async fn notify_event_projected(event: &AgentEvent) {
    let hook = EVENT_HOOK.read().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(hook) = hook {
        hook(event.clone()).await;
    }
    if !is_coarse_event(event) {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(event) else {
        return;
    };
    let key = event_agent_id(event).to_string();
    let _ = bus::publish(
        AGENT_EVENT.to_string(),
        bytes,
        PublishOptions {
            target: PublishTarget::Local,
            ordering_key: Some(key),
            congestion: CongestionControl::Block,
            priority: Priority::DataHigh,
            express: false,
            trace_id: None,
        },
    )
    .await;
}

/// Projects `event` onto `storage`, notifies the registered observer hook, and
/// publishes coarse lifecycle events onto `ride-std::agent::event`.
pub(crate) async fn emit_event(event: &AgentEvent) {
    let _ = crate::storage::project(event).await;
    notify_event_projected(event).await;
}

pub(crate) async fn prompt_ingest(
    agent_id: &str,
    content: Vec<ContentBlock>,
    notification: bool,
    extra_json: Option<String>,
) -> Vec<ContentBlock> {
    let request = PromptIngestRequest {
        agent_id: agent_id.to_string(),
        content: content.clone(),
        extra_json,
        notification,
    };
    let mut prefix: Vec<ContentBlock> = Vec::new();
    for (_, resp) in gather_typed::<_, PromptIngestResponse>(PROMPT_INGEST, &request).await {
        for block in resp.content {
            if !prefix.contains(&block) && !content.contains(&block) {
                prefix.push(block);
            }
        }
    }
    prefix.extend(content);
    prefix
}

fn assemble_instruction_sections(
    mut sections: Vec<InstructionSection>,
    custom_system_prompt: Option<String>,
) -> String {
    let include_ride_identity = !sections
        .iter()
        .any(|s| s.id == "identity" && !s.content.trim().is_empty());
    if include_ride_identity {
        sections.push(InstructionSection {
            id: "ride".into(),
            priority: 0,
            content: IDENTITY.into(),
        });
    }
    if let Some(custom) = custom_system_prompt.filter(|s| !s.trim().is_empty()) {
        sections.push(InstructionSection {
            id: "agent_profile".into(),
            priority: 10,
            content: custom,
        });
    }
    sections.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.id.cmp(&b.id)));
    sections
        .iter()
        .filter(|s| !s.content.is_empty())
        .map(|s| s.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(crate) async fn system_prompt(
    agent_id: &str,
    group: Option<&str>,
    context_window: Option<u32>,
) -> Prompt {
    let request = InstructionRequest {
        agent_id: agent_id.to_string(),
        group: group.map(str::to_string),
        context_window,
    };
    let custom = match crate::schema::read_system_prompt(agent_id).await {
        Ok(prompt) => prompt,
        Err(err) => {
            eprintln!("warning: failed to read custom system_prompt for `{agent_id}`: {err}");
            None
        }
    };
    let mut sections = Vec::new();
    for (_, resp) in gather_typed::<_, InstructionResponse>(INSTRUCTION, &request).await {
        sections.extend(resp.sections);
    }
    let prompt = assemble_instruction_sections(sections, custom);
    Prompt::new(Role::System, vec![ContentBlock::Text(prompt)])
}

async fn gather_typed<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
    channel: &str,
    request: &Req,
) -> Vec<(String, Resp)> {
    let Ok(bytes) = serde_json::to_vec(request) else {
        return Vec::new();
    };
    let Ok(contributions) = bus::gather(
        channel.to_string(),
        bytes,
        bus::GatherOptions {
            scope: bus::GatherScope::Local,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await
    else {
        return Vec::new();
    };
    contributions
        .into_iter()
        .filter_map(|c| match c.outcome {
            Ok(raw) if raw.is_empty() => None,
            Ok(raw) => match serde_json::from_slice::<Resp>(&raw) {
                Ok(parsed) => Some((c.source, parsed)),
                Err(err) => {
                    eprintln!(
                        "warning: failed to parse `{channel}` from `{}`: {err}",
                        c.source
                    );
                    None
                }
            },
            Err(err) => {
                eprintln!(
                    "warning: `{channel}` contributor `{}` failed: {err}",
                    c.source
                );
                None
            }
        })
        .collect()
}

pub(crate) async fn extend_catalog(
    agent_id: &str,
    vision: bool,
    group: Option<&str>,
) -> (Vec<ToolSpec>, HashMap<String, String>) {
    let request = ToolCatalogRequest {
        agent_id: agent_id.to_string(),
        vision,
        group: group.map(str::to_string),
    };
    let mut specs: Vec<ToolSpec> = Vec::new();
    let mut owners: HashMap<String, String> = HashMap::new();
    for (source, resp) in gather_typed::<_, ToolCatalogResponse>(TOOL_CATALOG, &request).await {
        for spec in resp.specs {
            if !owners.contains_key(&spec.name) {
                owners.insert(spec.name.clone(), source.clone());
                specs.push(spec);
            }
        }
    }
    (specs, owners)
}

pub(crate) async fn compaction_facts(agent_id: &str, entries: Vec<Prompt>) -> Vec<String> {
    let request = CompactionFactsRequest {
        agent_id: agent_id.to_string(),
        entries,
    };
    gather_typed::<_, CompactionFactsResponse>(COMPACTION_FACTS, &request)
        .await
        .into_iter()
        .flat_map(|(_, resp)| resp.facts)
        .collect()
}

fn tool_error(message: impl std::fmt::Display) -> ToolExecuteResponse {
    let content = vec![ContentBlock::Text(message.to_string())];
    ToolExecuteResponse {
        content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        is_error: true,
        stop_turn: None,
    }
}

pub(crate) async fn assistant_annotate(agent_id: &str, turn_id: &str) -> Option<String> {
    let replies = gather_typed::<_, AssistantAnnotateResponse>(
        ASSISTANT_ANNOTATE,
        &AssistantAnnotateRequest {
            agent_id: agent_id.to_string(),
            turn_id: turn_id.to_string(),
        },
    )
    .await;
    let mut merged = serde_json::Map::new();
    for (_, resp) in replies {
        let Some(raw) = resp.extra_json.as_deref() else {
            continue;
        };
        if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(raw) {
            merged.extend(map);
        }
    }
    (!merged.is_empty()).then(|| serde_json::Value::Object(merged).to_string())
}

pub(crate) async fn call_tool(
    call: ToolCall,
    vision: bool,
    group: Option<&str>,
    agent_id: &str,
    owner: Option<&str>,
) -> (ToolResult, bool) {
    let outcome = match owner {
        None => tool_error(format!("unknown tool: {}", call.name)),
        Some(target_module) => {
            let request = ToolExecuteRequest {
                agent_id: agent_id.to_string(),
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                arguments_json: call.input_json.clone(),
                vision,
                group: group.map(str::to_string),
                output_sink: Some(TOOL_OUTPUT.to_string()),
            };
            match serde_json::to_vec(&request) {
                Ok(bytes) => {
                    match bus::request(format!("{TOOL_EXECUTE}/{target_module}"), bytes, req_opts())
                        .await
                    {
                        Ok(reply) if reply.is_empty() => {
                            tool_error(format!("unknown tool: {}", call.name))
                        }
                        Ok(reply) => serde_json::from_slice::<ToolExecuteResponse>(&reply)
                            .unwrap_or_else(|err| {
                                tool_error(format!("the tool's outcome did not parse: {err}"))
                            }),
                        Err(err) => tool_error(format!("tool `{}` failed: {err}", call.name)),
                    }
                }
                Err(_) => tool_error("the tool request did not encode"),
            }
        }
    };
    let is_error = outcome.is_error;
    let stop_turn = !is_error && outcome.stop_turn == Some(true);
    let mut parsed = serde_json::from_str::<Vec<ContentBlock>>(&outcome.content_json)
        .unwrap_or_else(|_| vec![ContentBlock::Text(outcome.content_json)]);
    let annotations = gather_typed::<_, ToolAnnotateResponse>(
        TOOL_ANNOTATE,
        &ToolAnnotateRequest {
            agent_id: agent_id.to_string(),
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            is_error,
        },
    )
    .await;
    let mut prefix: Vec<ContentBlock> = Vec::new();
    for (_, resp) in annotations {
        for block in resp.content {
            if !prefix.contains(&block) && !parsed.contains(&block) {
                prefix.push(block);
            }
        }
    }
    prefix.append(&mut parsed);
    let blocks = crate::media::externalize_blocks(agent_id, prefix);
    (
        ToolResult {
            tool_use_id: call.id,
            name: call.name,
            content: blocks
                .into_iter()
                .filter_map(|block| match block {
                    ContentBlock::Text(text) => Some(ToolResultBlock::Text(text)),
                    ContentBlock::Image(source) => Some(ToolResultBlock::Image(source)),
                    ContentBlock::Info(info) => Some(ToolResultBlock::Info(info)),
                    _ => None,
                })
                .collect(),
            is_error,
        },
        stop_turn,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(id: &str, priority: i32, content: &str) -> InstructionSection {
        InstructionSection {
            id: id.into(),
            priority,
            content: content.into(),
        }
    }

    #[test]
    fn identity_leads_and_priority_then_id_orders_sections_skipping_empty() {
        let prompt = assemble_instruction_sections(
            vec![
                section("zeta", 40, "z"),
                section("empty", 5, ""),
                section("machines", 60, "m"),
                section("alpha", 40, "a"),
            ],
            Some("   ".into()),
        );
        assert_eq!(prompt, format!("{IDENTITY}\n\na\n\nz\n\nm"));

        let with_custom = assemble_instruction_sections(
            vec![section("host", 20, "h"), section("identity_extra", 5, "e")],
            Some("Speak like a pirate.".into()),
        );
        assert_eq!(
            with_custom,
            format!("{IDENTITY}\n\ne\n\nSpeak like a pirate.\n\nh")
        );

        let without_identity =
            assemble_instruction_sections(vec![section("identity", 5, "Custom identity")], None);
        assert_eq!(without_identity, "Custom identity");

        let blank_identity =
            assemble_instruction_sections(vec![section("identity", 5, "   ")], None);
        assert_eq!(blank_identity, format!("{IDENTITY}\n\n   "));
    }
}
