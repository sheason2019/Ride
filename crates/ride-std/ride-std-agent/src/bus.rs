//! `ride-network` bus helpers, provider delta routing, targeted tool calls,
//! in-process event projection, and coarse `ride-std::agent::event` publishing.

use crate::ride::kernel::bus::{self, RequestOptions};
use crate::ride::std_agent::events::AgentEvent;
use crate::ride::std_agent::ext::{
    AssistantAnnotateRequest, AssistantAnnotateResponse, CompactionFactsRequest,
    CompactionFactsResponse, InstructionRequest, InstructionResponse, InstructionSection,
    PromptIngestRequest, PromptIngestResponse, ToolAnnotateRequest, ToolAnnotateResponse,
    ToolCatalogRequest, ToolCatalogResponse, ToolExecuteRequest, ToolExecuteResponse,
};
use crate::ride::std_provider::provider::{
    ProviderCancelRequest, ProviderError, ProviderStreamEvent, ProviderStreamRequest,
};
use crate::ride::std_provider::types::{
    ContentBlock, Effort, Prompt, PromptDelta, Role, ToolCall, ToolResult, ToolResultBlock,
    ToolSpec,
};
use crate::storage::types::{event_agent_id, is_coarse_event};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use uuid::Uuid;

const AGENT_EVENT: &str = "ghcr.io/sheason2019/ride-api/agent#event";
const INSTRUCTION: &str = "ghcr.io/sheason2019/ride-api/agent#ext/instruction";
const IDENTITY: &str = "你是 Ride 中的一个智能体。Ride 是一个多智能体工作区运行时。\n思考和推理过程使用中文；工具名、参数名、协议标记和输出格式保持原样。";
const PROMPT_INGEST: &str = "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest";
const TOOL_CATALOG: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog";
const TOOL_EXECUTE: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute";
const TOOL_OUTPUT: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-output";
const TOOL_ANNOTATE: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-annotate";
const ASSISTANT_ANNOTATE: &str = "ghcr.io/sheason2019/ride-api/agent#ext/assistant-annotate";
const COMPACTION_FACTS: &str = "ghcr.io/sheason2019/ride-api/agent#ext/compaction-facts";
const STREAM_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#stream";
const CANCEL_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#cancel";
const DELTA_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#provider-delta";

struct StreamSink {
    tx: UnboundedSender<Result<PromptDelta, String>>,
    done: Arc<AtomicBool>,
}

static STREAMS: LazyLock<Mutex<HashMap<String, StreamSink>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) struct ProviderStream {
    rx: UnboundedReceiver<Result<PromptDelta, String>>,
    _cancel: CancelOnDrop,
}

impl ProviderStream {
    pub(crate) async fn next(&mut self) -> Option<Result<PromptDelta, String>> {
        self.rx.recv().await
    }
}

struct CancelOnDrop(String, Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.1.load(Ordering::Acquire) {
            return;
        }
        let Ok(frame) = serde_json::to_vec(&ProviderCancelRequest {
            stream_id: self.0.clone(),
        }) else {
            return;
        };
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let _ = bus::request(CANCEL_CHANNEL.to_string(), frame, req_opts()).await;
        }));
    }
}

fn req_opts() -> RequestOptions {
    RequestOptions {
        allow_draining: false,
        target: None,
        timeout_ms: None,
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
    let stream_id = Uuid::new_v4().to_string();
    let (tx, rx) = unbounded_channel();
    let done = Arc::new(AtomicBool::new(false));
    STREAMS.lock().unwrap_or_else(|e| e.into_inner()).insert(
        stream_id.clone(),
        StreamSink {
            tx,
            done: done.clone(),
        },
    );
    let request = ProviderStreamRequest {
        stream_id: stream_id.clone(),
        session_id: agent_id.to_string(),
        model: model.to_string(),
        effort,
        prompts: prompts.to_vec(),
        tools: tools.to_vec(),
        disable_tools,
        sink_channel: DELTA_CHANNEL.to_string(),
    };
    match serde_json::to_vec(&request) {
        Ok(frame) => {
            let opened = stream_id.clone();
            drop(wit_bindgen::rt::async_support::spawn_local(async move {
                let _ = bus::request(STREAM_CHANNEL.to_string(), frame, req_opts()).await;
                let sink = STREAMS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&opened);
                if let Some(sink) = sink
                    && !sink.done.swap(true, Ordering::SeqCst)
                {
                    let _ = sink
                        .tx
                        .send(Err("the provider stream ended without its goodbye".into()));
                }
            }));
        }
        Err(err) => {
            if let Some(sink) = STREAMS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&stream_id)
            {
                let _ = sink.tx.send(Err(err.to_string()));
            }
        }
    }
    ProviderStream {
        rx,
        _cancel: CancelOnDrop(stream_id, done),
    }
}

pub(crate) fn provider_delta(frame: &[u8]) {
    let Ok(packet) = serde_json::from_slice::<ProviderStreamEvent>(frame) else {
        return;
    };
    match packet {
        ProviderStreamEvent::Delta(delta) => deliver_delta(delta),
        ProviderStreamEvent::Batch(batch) => {
            for delta in batch {
                deliver_delta(delta);
            }
        }
        ProviderStreamEvent::Failed(failure) => {
            let sink = STREAMS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&failure.stream_id);
            if let Some(sink) = sink {
                sink.done.store(true, Ordering::SeqCst);
                let _ = sink.tx.send(Err(provider_error_message(failure.error)));
            }
        }
    }
}

fn deliver_delta(packet: crate::ride::std_provider::provider::ProviderDeltaPacket) {
    let mut streams = STREAMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sink) = streams.get(&packet.stream_id) else {
        return;
    };
    if packet.done {
        sink.done.store(true, Ordering::SeqCst);
    }
    let broken = sink.tx.send(Ok(packet.delta)).is_err();
    if packet.done || broken {
        streams.remove(&packet.stream_id);
    }
}

fn provider_error_message(error: ProviderError) -> String {
    match error {
        ProviderError::Upstream(message)
        | ProviderError::Refused(message)
        | ProviderError::Internal(message) => message,
    }
}

/// Projects `event` in-process onto `storage` and `entities` immediately, then
/// publishes coarse lifecycle events onto `ride-std::agent::event`.
pub(crate) async fn emit_event(event: &AgentEvent) {
    let _ = crate::storage::project(event).await;
    crate::entities::apply_event(event).await;
    if !is_coarse_event(event) {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(event) else {
        return;
    };
    let key = event_agent_id(event).to_string();
    let _ = bus::publish(AGENT_EVENT.to_string(), bytes, Some(key)).await;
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

fn assemble_instruction_sections(mut sections: Vec<InstructionSection>) -> String {
    sections.push(InstructionSection {
        id: "ride".into(),
        priority: 0,
        content: IDENTITY.into(),
    });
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
    let mut sections = Vec::new();
    for (_, resp) in gather_typed::<_, InstructionResponse>(INSTRUCTION, &request).await {
        sections.extend(resp.sections);
    }
    let prompt = assemble_instruction_sections(sections);
    Prompt::new(Role::System, vec![ContentBlock::Text(prompt)])
}

async fn gather_typed<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
    channel: &str,
    request: &Req,
) -> Vec<(String, Resp)> {
    let Ok(bytes) = serde_json::to_vec(request) else {
        return Vec::new();
    };
    let Ok(contributions) = bus::gather(channel.to_string(), bytes, None).await else {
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
) -> ToolResult {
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
    let blocks = crate::entities::externalize_blocks(agent_id, prefix).await;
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
    }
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
        let prompt = assemble_instruction_sections(vec![
            section("zeta", 40, "z"),
            section("empty", 5, ""),
            section("machines", 60, "m"),
            section("alpha", 40, "a"),
        ]);
        assert_eq!(prompt, format!("{IDENTITY}\n\na\n\nz\n\nm"));
    }
}
