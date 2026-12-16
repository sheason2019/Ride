//! `ride-network` bus helpers and provider delta routing for `ride-std-agent`.

use crate::ride::kernel::bus::{self, CallOptions, Context, GatherOptions};
use crate::ride::std_agent::agent::{
    MakeInstructionRequest, MakeInstructionResponse, MediaExternalizeRequest,
    MediaExternalizeResponse, MediaResolveRequest, MediaResolveResponse, ResolveContextRequest,
    ResolveContextResponse,
};
use crate::ride::std_agent::events::{AgentEvent, ContextMessage};
use crate::ride::std_provider::provider::{
    ProviderCancelRequest, ProviderError, ProviderStreamEvent,
};
use crate::ride::std_provider::types::{
    ContentBlock, ModelConfig, Prompt, PromptDelta, ProviderConfig, Role, ToolCall, ToolResult,
    ToolResultBlock, ToolSpec,
};
use crate::ride::std_workspace::ext::{
    CompactionFactsRequest, CompactionFactsResponse, ToolCatalogRequest, ToolCatalogResponse,
    ToolExecuteRequest, ToolExecuteResponse,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use uuid::Uuid;

const AGENT_EVENT: &str = "ride-std::agent::event";
const MAKE_INSTRUCTION: &str = "ride-std::agent::make-instruction";
const RESOLVE_CONTEXT: &str = "ride-std::agent::resolve-context";
const RESOLVE_MEDIA: &str = "ride-std::agent::resolve-media";
const EXTERNALIZE_MEDIA: &str = "ride-std::agent::externalize-media";
const TOOL_CATALOG: &str = "ride-std::ext::tool-catalog";
const TOOL_EXECUTE: &str = "ride-std::ext::tool-execute";
const TOOL_OUTPUT: &str = "ride-std::ext::tool-output";
const COMPACTION_FACTS: &str = "ride-std::ext::compaction-facts";
const STREAM_CHANNEL: &str = "ride-std::provider::stream";
const CANCEL_CHANNEL: &str = "ride-std::provider::cancel";
const DELTA_CHANNEL: &str = "ride-std::agent::provider-delta";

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
            let _ = bus::call(CANCEL_CHANNEL.to_string(), &ctx, call_opts(true)).await;
        }));
    }
}

fn call_opts(optional: bool) -> CallOptions {
    CallOptions {
        allow_draining: false,
        optional,
        target: None,
        timeout_ms: None,
    }
}

#[derive(serde::Serialize)]
struct StreamRequest<'a> {
    stream_id: &'a str,
    session_id: &'a str,
    provider: &'a ProviderConfig,
    model: &'a ModelConfig,
    prompts: &'a [Prompt],
    tools: &'a [ToolSpec],
    disable_tools: bool,
    sink_channel: &'a str,
}

pub(crate) fn stream_provider(
    provider: &ProviderConfig,
    model: &ModelConfig,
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
    let request = StreamRequest {
        stream_id: &stream_id,
        session_id: agent_id,
        provider,
        model,
        prompts,
        tools,
        disable_tools,
        sink_channel: DELTA_CHANNEL,
    };
    match serde_json::to_vec(&request) {
        Ok(frame) => {
            let opened = stream_id.clone();
            drop(wit_bindgen::rt::async_support::spawn_local(async move {
                let ctx = Context::new();
                ctx.set_request(frame.as_slice());
                let _ = bus::call(STREAM_CHANNEL.to_string(), &ctx, call_opts(false)).await;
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

fn event_agent_id(event: &AgentEvent) -> &str {
    macro_rules! field_agent_id {
        ($ev:expr, $($variant:ident),+ $(,)?) => {
            match $ev {
                $(AgentEvent::$variant(inner) => &inner.agent_id,)+
                AgentEvent::AgentDeleted(id) | AgentEvent::TurnDetached(id) => id,
            }
        };
    }
    field_agent_id!(
        event,
        UserPrompt,
        AssistantStarted,
        DraftDelta,
        ThinkingMarked,
        AssistantFinished,
        ToolStarted,
        ToolOutput,
        ToolFinished,
        Compacted,
        NoticeAppended,
        RecordCut,
        OwedToolResults,
        RecoveryPrompted,
        StatusChanged,
        InboxQueued,
        InboxRemoved,
    )
}

pub(crate) async fn emit_event(event: &AgentEvent) {
    let Ok(bytes) = serde_json::to_vec(event) else {
        return;
    };
    let key = event_agent_id(event).to_string();
    let _ = bus::publish(AGENT_EVENT.to_string(), bytes, Some(key)).await;
}

async fn call_optional<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
    channel: &str,
    request: &Req,
) -> Result<Option<Resp>, String> {
    let bytes = serde_json::to_vec(request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_request(&bytes);
    bus::call(channel.to_string(), &ctx, call_opts(true)).await?;
    match ctx.response() {
        Some(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|err| err.to_string()),
        None => Ok(None),
    }
}

pub(crate) async fn resolve_context(agent_id: &str) -> Option<Vec<ContextMessage>> {
    match call_optional::<_, ResolveContextResponse>(
        RESOLVE_CONTEXT,
        &ResolveContextRequest {
            agent_id: agent_id.to_string(),
        },
    )
    .await
    {
        Ok(Some(response)) => Some(response.messages),
        _ => None,
    }
}

pub(crate) async fn resolve_media(
    agent_id: &str,
    prompts: Vec<Prompt>,
    vision: bool,
) -> Vec<Prompt> {
    if !has_images(&prompts) {
        return prompts;
    }
    match call_optional::<_, MediaResolveResponse>(
        RESOLVE_MEDIA,
        &MediaResolveRequest {
            agent_id: agent_id.to_string(),
            prompts: prompts.clone(),
            vision,
        },
    )
    .await
    {
        Ok(Some(response)) => response.prompts,
        _ => prompts,
    }
}

pub(crate) async fn externalize_media(
    agent_id: &str,
    blocks: Vec<ContentBlock>,
) -> Vec<ContentBlock> {
    if !blocks.iter().any(|b| matches!(b, ContentBlock::Image(_))) {
        return blocks;
    }
    match call_optional::<_, MediaExternalizeResponse>(
        EXTERNALIZE_MEDIA,
        &MediaExternalizeRequest {
            agent_id: agent_id.to_string(),
            blocks: blocks.clone(),
        },
    )
    .await
    {
        Ok(Some(response)) => response.blocks,
        _ => blocks,
    }
}

fn has_images(prompts: &[Prompt]) -> bool {
    prompts.iter().any(|p| {
        p.content.iter().any(|b| match b {
            ContentBlock::Image(_) => true,
            ContentBlock::ToolResult(r) => r
                .content
                .iter()
                .any(|rb| matches!(rb, ToolResultBlock::Image(_))),
            _ => false,
        })
    })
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
    bus::call(MAKE_INSTRUCTION.to_string(), &ctx, call_opts(false)).await?;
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
) -> Vec<Resp> {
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
            Ok(raw) => serde_json::from_slice::<Resp>(&raw)
                .map_err(|err| {
                    eprintln!(
                        "warning: failed to parse `{channel}` from `{}/{}`: {err}",
                        c.source.bundle, c.source.module
                    );
                })
                .ok(),
            Err(err) => {
                eprintln!(
                    "warning: `{channel}` contributor `{}/{}` failed: {err}",
                    c.source.bundle, c.source.module
                );
                None
            }
        })
        .collect()
}

pub(crate) async fn extend_catalog(agent_id: &str, vision: bool, subagent: bool) -> Vec<ToolSpec> {
    let request = ToolCatalogRequest {
        agent_id: agent_id.to_string(),
        vision,
        subagent,
    };
    let mut specs: Vec<ToolSpec> = Vec::new();
    for resp in gather_typed::<_, ToolCatalogResponse>(TOOL_CATALOG, &request).await {
        for spec in resp.specs {
            if !specs.iter().any(|held| held.name == spec.name) {
                specs.push(spec);
            }
        }
    }
    specs
}

pub(crate) async fn compaction_facts(agent_id: &str, entries: Vec<Prompt>) -> Vec<String> {
    let request = CompactionFactsRequest {
        agent_id: agent_id.to_string(),
        entries,
    };
    gather_typed::<_, CompactionFactsResponse>(COMPACTION_FACTS, &request)
        .await
        .into_iter()
        .flat_map(|resp| resp.facts)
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
) -> ToolResult {
    let request = ToolExecuteRequest {
        agent_id: agent_id.to_string(),
        call_id: call.id.clone(),
        tool_name: call.name.clone(),
        arguments_json: call.input_json.clone(),
        vision,
        subagent,
        output_sink: Some(TOOL_OUTPUT.to_string()),
    };
    let outcome = match serde_json::to_vec(&request) {
        Ok(bytes) => {
            let ctx = Context::new();
            ctx.set_request(&bytes);
            match bus::call(TOOL_EXECUTE.to_string(), &ctx, call_opts(true)).await {
                Ok(()) => match ctx.response() {
                    Some(reply) => serde_json::from_slice::<ToolExecuteResponse>(&reply)
                        .unwrap_or_else(|err| {
                            tool_error(format!("the tool's outcome did not parse: {err}"))
                        }),
                    None => tool_error(format!("unknown tool: {}", call.name)),
                },
                Err(_) => tool_error("the tool chain was not reached"),
            }
        }
        Err(_) => tool_error("the tool request did not encode"),
    };
    let is_error = outcome.is_error;
    let parsed = serde_json::from_str::<Vec<ContentBlock>>(&outcome.content_json)
        .unwrap_or_else(|_| vec![ContentBlock::Text(outcome.content_json)]);
    let blocks = externalize_media(agent_id, parsed).await;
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
