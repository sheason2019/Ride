//! `ride-network` bus helpers, provider delta routing, targeted tool calls,
//! in-process event projection, and coarse `ride-std::agent::event` publishing.

use crate::ride::kernel::bus::{self, CallOptions, Context, GatherOptions};
use crate::ride::std_agent::events::AgentEvent;
use crate::ride::std_agent::ext::{
    CompactionFactsRequest, CompactionFactsResponse, MakeInstructionRequest,
    MakeInstructionResponse, PromptIngestRequest, PromptIngestResponse, ToolCatalogRequest,
    ToolCatalogResponse, ToolExecuteRequest, ToolExecuteResponse,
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
const MAKE_INSTRUCTION: &str = "ghcr.io/sheason2019/ride-api/agent#make-instruction";
const PROMPT_INGEST: &str = "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest";
const TOOL_CATALOG: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog";
const TOOL_EXECUTE: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute";
const TOOL_OUTPUT: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-output";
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
            let ctx = Context::new();
            ctx.set_request(frame.as_slice());
            let _ = bus::call(CANCEL_CHANNEL.to_string(), &ctx, call_opts(true, None)).await;
        }));
    }
}

fn call_opts(optional: bool, target: Option<String>) -> CallOptions {
    CallOptions {
        allow_draining: false,
        optional,
        target,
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
                let ctx = Context::new();
                ctx.set_request(frame.as_slice());
                let _ = bus::call(STREAM_CHANNEL.to_string(), &ctx, call_opts(false, None)).await;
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
) -> Vec<ContentBlock> {
    let request = PromptIngestRequest {
        agent_id: agent_id.to_string(),
        content: content.clone(),
        notification,
    };
    let Ok(bytes) = serde_json::to_vec(&request) else {
        return content;
    };
    let ctx = Context::new();
    ctx.set_request(&bytes);
    if bus::call(PROMPT_INGEST.to_string(), &ctx, call_opts(true, None))
        .await
        .is_err()
    {
        return content;
    }
    ctx.response()
        .and_then(|raw| serde_json::from_slice::<PromptIngestResponse>(&raw).ok())
        .map_or(content, |resp| resp.content)
}

pub(crate) async fn system_prompt(
    agent_id: &str,
    subagent: bool,
    context_window: Option<u32>,
) -> Result<Prompt, String> {
    let request = MakeInstructionRequest {
        agent_id: agent_id.to_string(),
        subagent,
        context_window,
    };
    let bytes = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_request(&bytes);
    bus::call(MAKE_INSTRUCTION.to_string(), &ctx, call_opts(false, None)).await?;
    let reply = ctx
        .response()
        .ok_or_else(|| "the instructions module wrote no response".to_string())?;
    let response: MakeInstructionResponse = serde_json::from_slice(&reply)
        .map_err(|err| format!("the instructions did not parse: {err}"))?;
    if response.prompt.is_empty() {
        return Err("the instructions module answered without a prompt".into());
    }
    Ok(Prompt::new(
        Role::System,
        vec![ContentBlock::Text(response.prompt)],
    ))
}

async fn gather_typed<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
    channel: &str,
    request: &Req,
) -> Vec<(String, Resp)> {
    let Ok(bytes) = serde_json::to_vec(request) else {
        return Vec::new();
    };
    let ctx = Context::new();
    ctx.set_request(&bytes);
    let Ok(contributions) = bus::gather(
        channel.to_string(),
        &ctx,
        GatherOptions { timeout_ms: None },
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
    subagent: bool,
) -> (Vec<ToolSpec>, HashMap<String, String>) {
    let request = ToolCatalogRequest {
        agent_id: agent_id.to_string(),
        vision,
        subagent,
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

pub(crate) async fn call_tool(
    call: ToolCall,
    vision: bool,
    subagent: bool,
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
                subagent,
                output_sink: Some(TOOL_OUTPUT.to_string()),
            };
            match serde_json::to_vec(&request) {
                Ok(bytes) => {
                    let ctx = Context::new();
                    ctx.set_request(&bytes);
                    match bus::call(
                        TOOL_EXECUTE.to_string(),
                        &ctx,
                        call_opts(true, Some(target_module.to_string())),
                    )
                    .await
                    {
                        Ok(()) => match ctx.response() {
                            Some(reply) => serde_json::from_slice::<ToolExecuteResponse>(&reply)
                                .unwrap_or_else(|err| {
                                    tool_error(format!("the tool's outcome did not parse: {err}"))
                                }),
                            None => tool_error(format!("unknown tool: {}", call.name)),
                        },
                        Err(err) => tool_error(format!("tool `{}` failed: {err}", call.name)),
                    }
                }
                Err(_) => tool_error("the tool request did not encode"),
            }
        }
    };
    let is_error = outcome.is_error;
    let parsed = serde_json::from_str::<Vec<ContentBlock>>(&outcome.content_json)
        .unwrap_or_else(|_| vec![ContentBlock::Text(outcome.content_json)]);
    let blocks = crate::entities::externalize_blocks(agent_id, parsed).await;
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
        started_at: None,
        ended_at: None,
    }
}
