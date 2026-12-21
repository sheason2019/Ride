//! Zero-permission `ride-std-ext-time` extension module.
//!
//! - On `NodeRole::Center`: tracks thinking/tool stopwatches from `agent#event`,
//!   attaches write-time `[time: ...]` `ContentBlock::Info` annotations for LLM
//!   prompts and tool results, persists `thinking_elapsed_ms` via
//!   `agent#ext/assistant-annotate`, and stamps `time_seen_at` onto agent
//!   metadata `extra_json`.
//! - On `NodeRole::Peer`: progressively decorates chat rows and agent views
//!   using ONLY annotations stamped by `ride-std-ext-time` and live in-flight
//!   streaming state (never falling back to core `created_at` / `seen_at`).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use crate::ride::kernel::bus::{self, Delivery, ModuleContext, RequestOptions};
use crate::ride::kernel::sys::NodeRole;
use crate::ride::std_agent::api::{
    AgentView, ApiReply, ApiRequest, ApiResponse, FieldPatch, GetRequest, PutRequest,
};
use crate::ride::std_agent::events::{AgentEvent, RecordEntry, State};
use crate::ride::std_agent::ext::{
    AssistantAnnotateRequest, AssistantAnnotateResponse, PromptIngestRequest, PromptIngestResponse,
    ToolAnnotateRequest, ToolAnnotateResponse,
};
use crate::ride::std_provider::types::{ContentBlock, Role, ToolResult, ToolResultBlock};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use wit_bindgen::rt::async_support::spawn_local;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-time/time-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

const AGENT_API: &str = "ghcr.io/sheason2019/ride-api/agent#api";
const AGENT_EVENT: &str = "ghcr.io/sheason2019/ride-api/agent#event";
const PROMPT_INGEST: &str = "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest";
const TOOL_ANNOTATE: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-annotate";
const ASSISTANT_ANNOTATE: &str = "ghcr.io/sheason2019/ride-api/agent#ext/assistant-annotate";
const CHAT_EXT_DECORATE_ROW: &str = "ghcr.io/sheason2019/ride-api/chat#ext/decorate-row";
const CHAT_EXT_DECORATE_AGENTS: &str = "ghcr.io/sheason2019/ride-api/chat#ext/decorate-agents";
const CHAT_EXT_CHANGED: &str = "ghcr.io/sheason2019/ride-api/chat#ext/changed";

const THINKING_ELAPSED_KEY: &str = "thinking_elapsed_ms";
const AGENT_SEEN_KEY: &str = "time_seen_at";

#[derive(Debug, Clone, Copy)]
enum LiveThinking {
    Running(i64),
    Ended(i64),
}

type ThinkingSpan = (DateTime<Utc>, Option<DateTime<Utc>>);
type ToolKey = (String, String);

static ACTIVE_THINKING: LazyLock<Mutex<HashMap<String, ThinkingSpan>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ACTIVE_TOOLS: LazyLock<Mutex<HashMap<ToolKey, DateTime<Utc>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LIVE_THINKING: LazyLock<Mutex<HashMap<String, LiveThinking>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LIVE_TOOLS: LazyLock<Mutex<HashMap<ToolKey, i64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Serialize)]
struct SlotBadge {
    text: Option<String>,
    live_since_ms: Option<i64>,
    tone: &'static str,
}

#[derive(Debug, Clone, Deserialize)]
struct RowDecorateRequest {
    #[serde(default)]
    agent_id: String,
    record: RecordEntry,
    #[serde(default)]
    tool_results: Vec<ToolResult>,
    #[serde(default)]
    running_tool_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
struct ToolPatch {
    badges: Vec<SlotBadge>,
}

#[derive(Debug, Clone, Default, Serialize)]
struct RowDecorateResponse {
    header_badges: Vec<SlotBadge>,
    thinking_badges: Vec<SlotBadge>,
    tool_patches: HashMap<String, ToolPatch>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct AgentsDecorateRequest {
    agents: Vec<AgentView>,
}

#[derive(Debug, Clone, Default, Serialize)]
struct AgentsDecorateResponse {
    agent_badges: HashMap<String, Vec<SlotBadge>>,
}

pub struct TimeComponent;

fn format_rfc3339(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn has_time_info(blocks: &[ContentBlock]) -> bool {
    blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::Info(text) if text.starts_with("[time:")))
}

fn extract_prompt_time(blocks: &[ContentBlock]) -> Option<&str> {
    blocks.iter().find_map(|block| match block {
        ContentBlock::Info(text) => text
            .strip_prefix("[time:")
            .and_then(|rest| rest.strip_suffix(']'))
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        _ => None,
    })
}

fn parse_elapsed_from_tool_info(blocks: &[ToolResultBlock]) -> Option<i64> {
    for block in blocks {
        let ToolResultBlock::Info(text) = block else {
            continue;
        };
        let Some(inner) = text
            .strip_prefix("[time:")
            .and_then(|rest| rest.strip_suffix(']'))
        else {
            continue;
        };
        for part in inner.split_whitespace() {
            if let Some(raw_ms) = part
                .strip_prefix("elapsed=")
                .and_then(|v| v.strip_suffix("ms"))
                && let Ok(ms) = raw_ms.parse::<i64>()
                && ms >= 0
            {
                return Some(ms);
            }
        }
    }
    None
}

fn format_elapsed_ms(ms: i64) -> String {
    if ms < 1000 {
        format!("{}ms", ms.max(1))
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

fn format_time_label(at: &str) -> Option<String> {
    let dt = DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&Utc);
    let label = if dt.date_naive() == Utc::now().date_naive() {
        dt.format("%H:%M").to_string()
    } else {
        dt.format("%m-%d %H:%M").to_string()
    };
    Some(label)
}

fn static_badge(text: String) -> SlotBadge {
    SlotBadge {
        text: Some(text),
        live_since_ms: None,
        tone: "Muted",
    }
}

fn live_badge(since_ms: i64) -> SlotBadge {
    SlotBadge {
        text: None,
        live_since_ms: Some(since_ms),
        tone: "Muted",
    }
}

fn parse_extra_obj(raw: Option<&str>) -> Option<Map<String, Value>> {
    let value: Value = serde_json::from_str(raw?).ok()?;
    match value {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn has_non_empty_thinking(blocks: &[ContentBlock]) -> bool {
    blocks
        .iter()
        .any(|b| matches!(b, ContentBlock::Thinking(t) if !t.text.trim().is_empty()))
}

fn decorate_row_at(req: &RowDecorateRequest, now_ms: i64) -> RowDecorateResponse {
    let mut resp = RowDecorateResponse::default();
    let extra = parse_extra_obj(req.record.prompt.extra_json.as_deref());

    if req.record.prompt.role == Role::User
        && let Some(extra) = extra.as_ref()
    {
        let explicit_time = extra.get("time").and_then(Value::as_str);
        let non_user = extra
            .get("source")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty() && s.trim() != "user");
        let ts = explicit_time.or_else(|| {
            non_user
                .then(|| extract_prompt_time(&req.record.prompt.content))
                .flatten()
        });
        if let Some(label) = ts.and_then(format_time_label) {
            resp.header_badges.push(static_badge(label));
        }
    }

    if let Some(elapsed_ms) = extra
        .as_ref()
        .and_then(|e| e.get(THINKING_ELAPSED_KEY))
        .and_then(Value::as_i64)
        .filter(|ms| *ms >= 0)
    {
        LIVE_THINKING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&req.record.id);
        resp.thinking_badges
            .push(static_badge(format_elapsed_ms(elapsed_ms)));
    } else if req.record.state == State::Writing
        && has_non_empty_thinking(&req.record.prompt.content)
    {
        let mut live = LIVE_THINKING.lock().unwrap_or_else(|e| e.into_inner());
        let entry = live
            .entry(req.record.id.clone())
            .or_insert(LiveThinking::Running(now_ms));
        if req.record.thinking_ended == Some(true) {
            if let LiveThinking::Running(started_ms) = *entry {
                let elapsed = (now_ms - started_ms).max(1);
                *entry = LiveThinking::Ended(elapsed);
            }
            if let LiveThinking::Ended(elapsed) = *entry {
                resp.thinking_badges
                    .push(static_badge(format_elapsed_ms(elapsed)));
            }
        } else if let LiveThinking::Running(started_ms) = *entry {
            resp.thinking_badges.push(live_badge(started_ms));
        }
    } else {
        LIVE_THINKING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&req.record.id);
    }

    {
        let mut live_tools = LIVE_TOOLS.lock().unwrap_or_else(|e| e.into_inner());
        for call_id in &req.running_tool_ids {
            let key = (req.agent_id.clone(), call_id.clone());
            let started_ms = *live_tools.entry(key).or_insert(now_ms);
            resp.tool_patches.insert(
                call_id.clone(),
                ToolPatch {
                    badges: vec![live_badge(started_ms)],
                },
            );
        }
        for tr in &req.tool_results {
            if req.running_tool_ids.iter().any(|id| id == &tr.tool_use_id) {
                continue;
            }
            live_tools.remove(&(req.agent_id.clone(), tr.tool_use_id.clone()));
            if let Some(elapsed_ms) = parse_elapsed_from_tool_info(&tr.content) {
                resp.tool_patches.insert(
                    tr.tool_use_id.clone(),
                    ToolPatch {
                        badges: vec![static_badge(format_elapsed_ms(elapsed_ms))],
                    },
                );
            }
        }
    }

    resp
}

fn decorate_agents(req: &AgentsDecorateRequest) -> AgentsDecorateResponse {
    let mut resp = AgentsDecorateResponse::default();
    for a in &req.agents {
        let Some(seen_at) = parse_extra_obj(a.meta.extra_json.as_deref()).and_then(|e| {
            e.get(AGENT_SEEN_KEY)
                .and_then(Value::as_str)
                .map(str::to_string)
        }) else {
            continue;
        };
        if let Some(label) = format_time_label(&seen_at) {
            resp.agent_badges
                .insert(a.meta.id.clone(), vec![static_badge(label)]);
        }
    }
    resp
}

fn time_tool_block(started: DateTime<Utc>, ended: DateTime<Utc>) -> ContentBlock {
    let elapsed_ms = ended
        .signed_duration_since(started)
        .num_milliseconds()
        .max(0);
    ContentBlock::Info(format!(
        "[time: started={} ended={} elapsed={}ms]",
        format_rfc3339(started),
        format_rfc3339(ended),
        elapsed_ms
    ))
}

fn ingest_timestamp(req: &PromptIngestRequest) -> String {
    if let Some(raw_extra) = req.extra_json.as_deref()
        && let Ok(extra) = serde_json::from_str::<Value>(raw_extra)
        && let Some(ts) = extra
            .get("time")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return ts.to_string();
    }
    format_rfc3339(Utc::now())
}

fn clear_agent_timers(agent_id: &str) {
    ACTIVE_THINKING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
    ACTIVE_TOOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(id, _), _| id != agent_id);
}

fn record_agent_event(event: &AgentEvent, now: DateTime<Utc>) -> Option<String> {
    match event {
        AgentEvent::ThinkingMarked(ev) => {
            let mut map = ACTIVE_THINKING.lock().unwrap_or_else(|e| e.into_inner());
            if !ev.ended {
                map.entry(ev.agent_id.clone()).or_insert((now, None));
            } else if let Some(slot) = map.get_mut(&ev.agent_id) {
                slot.1.get_or_insert(now);
            }
            None
        }
        AgentEvent::ToolStarted(ev) => {
            ACTIVE_TOOLS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((ev.agent_id.clone(), ev.call_id.clone()), now);
            None
        }
        AgentEvent::AgentCreated(id) => Some(id.clone()),
        AgentEvent::RecordCut(ev) => {
            clear_agent_timers(&ev.agent_id);
            Some(ev.agent_id.clone())
        }
        AgentEvent::AgentDeleted(id) | AgentEvent::TurnDetached(id) => {
            clear_agent_timers(id);
            None
        }
        _ => None,
    }
}

async fn stamp_agent_seen(agent_id: String, ts: String) {
    let get_frame = match serde_json::to_vec(&ApiRequest::Get(GetRequest {
        id: agent_id.clone(),
        open: false,
    })) {
        Ok(bytes) => bytes,
        Err(_) => return,
    };
    let raw = match bus::request(
        AGENT_API.to_string(),
        get_frame,
        RequestOptions {
            node: bus::RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await
    {
        Ok(bytes) => bytes,
        Err(_) => return,
    };
    let Ok(ApiResponse::Ok(ApiReply::View(view))) = serde_json::from_slice::<ApiResponse>(&raw)
    else {
        return;
    };
    let mut map = parse_extra_obj(view.meta.extra_json.as_deref()).unwrap_or_default();
    map.insert(AGENT_SEEN_KEY.to_string(), Value::String(ts));
    let Ok(put_frame) = serde_json::to_vec(&ApiRequest::Put(PutRequest {
        id: agent_id,
        name: None,
        model: None,
        effort: None,
        description: None,
        avatar: None,
        group: None,
        extra_json: Some(FieldPatch::Set(Value::Object(map).to_string())),
    })) else {
        return;
    };
    let _ = bus::request(
        AGENT_API.to_string(),
        put_frame,
        RequestOptions {
            node: bus::RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await;
}

fn handle_ingest(d: &Delivery) -> Result<Vec<u8>, String> {
    let req_raw = d.payload();
    if req_raw.is_empty() {
        return Ok(Vec::new());
    }
    let req: PromptIngestRequest =
        serde_json::from_slice(&req_raw).map_err(|err| err.to_string())?;
    let ts = ingest_timestamp(&req);
    spawn_local(stamp_agent_seen(req.agent_id.clone(), ts.clone()));
    if has_time_info(&req.content) {
        return Ok(Vec::new());
    }
    let reply = PromptIngestResponse {
        content: vec![ContentBlock::Info(format!("[time: {ts}]"))],
    };
    serde_json::to_vec(&reply).map_err(|err| err.to_string())
}

fn handle_tool_annotate(d: &Delivery) -> Result<Vec<u8>, String> {
    let raw = d.payload();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let info: ToolAnnotateRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let ended = Utc::now();
    let started = ACTIVE_TOOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(info.agent_id, info.call_id))
        .unwrap_or(ended);
    let response = ToolAnnotateResponse {
        content: vec![time_tool_block(started, ended)],
    };
    serde_json::to_vec(&response).map_err(|err| err.to_string())
}

fn handle_assistant_annotate(d: &Delivery) -> Result<Vec<u8>, String> {
    let raw = d.payload();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let req: AssistantAnnotateRequest =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let now = Utc::now();
    let thinking = ACTIVE_THINKING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&req.agent_id);
    spawn_local(stamp_agent_seen(req.agent_id, format_rfc3339(now)));
    let extra_json = thinking.map(|(started, ended)| {
        let elapsed_ms = ended
            .unwrap_or(now)
            .signed_duration_since(started)
            .num_milliseconds()
            .max(0);
        json!({ THINKING_ELAPSED_KEY: elapsed_ms }).to_string()
    });
    serde_json::to_vec(&AssistantAnnotateResponse { extra_json }).map_err(|err| err.to_string())
}

fn handle_agent_event(d: &Delivery) {
    let raw = d.payload();
    if raw.is_empty() {
        return;
    }
    let Ok(event) = serde_json::from_slice::<AgentEvent>(&raw) else {
        return;
    };
    let now = Utc::now();
    if let Some(agent_id) = record_agent_event(&event, now) {
        spawn_local(stamp_agent_seen(agent_id, format_rfc3339(now)));
    }
}

fn handle_decorate_row(d: &Delivery) -> Result<Vec<u8>, String> {
    let raw = d.payload();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let req: RowDecorateRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    serde_json::to_vec(&decorate_row_at(&req, Utc::now().timestamp_millis()))
        .map_err(|err| err.to_string())
}

fn handle_decorate_agents(d: &Delivery) -> Result<Vec<u8>, String> {
    let raw = d.payload();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let req: AgentsDecorateRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    serde_json::to_vec(&decorate_agents(&req)).map_err(|err| err.to_string())
}

impl exports::ride::kernel::module_guest::Guest for TimeComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        match ctx.node_info().role {
            NodeRole::Center => {
                let mut ingest_sub = ctx.subscribe(PROMPT_INGEST.to_string()).await?;
                let mut tool_sub = ctx.subscribe(TOOL_ANNOTATE.to_string()).await?;
                let mut asst_sub = ctx.subscribe(ASSISTANT_ANNOTATE.to_string()).await?;
                let mut event_sub = ctx.subscribe(AGENT_EVENT.to_string()).await?;
                spawn_local(async move {
                    while let Some(d) = ingest_sub.next().await {
                        match handle_ingest(&d) {
                            Ok(bytes) => d.reply(&bytes),
                            Err(err) => d.fail(&err),
                        }
                    }
                });
                spawn_local(async move {
                    while let Some(d) = tool_sub.next().await {
                        match handle_tool_annotate(&d) {
                            Ok(bytes) => d.reply(&bytes),
                            Err(err) => d.fail(&err),
                        }
                    }
                });
                spawn_local(async move {
                    while let Some(d) = asst_sub.next().await {
                        match handle_assistant_annotate(&d) {
                            Ok(bytes) => d.reply(&bytes),
                            Err(err) => d.fail(&err),
                        }
                    }
                });
                spawn_local(async move {
                    while let Some(d) = event_sub.next().await {
                        handle_agent_event(&d);
                        d.reply(&[]);
                    }
                });
                ctx.ready();
                ctx.wait_teardown().await;
            }
            NodeRole::Peer => {
                let mut tasks = Vec::with_capacity(2);
                for ch in [CHAT_EXT_DECORATE_ROW, CHAT_EXT_DECORATE_AGENTS] {
                    let mut sub = ctx.subscribe(ch.to_string()).await?;
                    tasks.push(spawn_local(async move {
                        while let Some(d) = sub.next().await {
                            let res = if ch == CHAT_EXT_DECORATE_ROW {
                                handle_decorate_row(&d)
                            } else {
                                handle_decorate_agents(&d)
                            };
                            match res {
                                Ok(bytes) => d.reply(&bytes),
                                Err(err) => d.fail(&err),
                            }
                        }
                    }));
                }
                let notify_changed = || {
                    bus::publish(
                        CHAT_EXT_CHANGED.to_string(),
                        Vec::new(),
                        bus::PublishOptions {
                            target: bus::PublishTarget::Local,
                            ordering_key: None,
                            congestion: bus::CongestionControl::Drop,
                            priority: bus::Priority::Data,
                            express: false,
                        },
                    )
                };
                ctx.ready();
                let _ = notify_changed().await;
                ctx.wait_teardown().await;
                drop(tasks);
                let _ = notify_changed().await;
            }
        }
        Ok(())
    }
}

export!(TimeComponent);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_agent::api::AgentMeta;
    use crate::ride::std_agent::events::{Spent, Status};
    use crate::ride::std_provider::types::{Prompt, Thinking};

    fn base_record(
        id: &str,
        role: Role,
        state: State,
        content: Vec<ContentBlock>,
        extra_json: Option<String>,
        thinking_ended: Option<bool>,
    ) -> RecordEntry {
        RecordEntry {
            id: id.into(),
            parent_id: None,
            prompt: Prompt {
                role,
                content,
                extra_json,
            },
            created_at: "2026-12-18T11:35:00Z".into(),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state,
            thinking_ended,
        }
    }

    fn base_agent(id: &str, extra_json: Option<String>) -> AgentView {
        let zero_spent = Spent {
            input_tokens: Some(0),
            output_tokens: Some(0),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
        };
        AgentView {
            meta: AgentMeta {
                id: id.into(),
                name: id.into(),
                model: None,
                effort: None,
                description: None,
                avatar: None,
                group: None,
                created_at: "2026-12-18T12:00:00Z".into(),
                extra_json,
                cached_spent: zero_spent,
                last_active_at: None,
            },
            status: Status::Answering,
            seen_at: "2026-12-18T12:00:00Z".into(),
            spent: zero_spent,
            context: None,
            window: None,
            is_open: false,
        }
    }

    #[test]
    fn historical_records_without_time_annotations_emit_no_badges() {
        let resp = decorate_row_at(
            &RowDecorateRequest {
                agent_id: "a1".into(),
                record: base_record(
                    "r-old",
                    Role::Assistant,
                    State::Done,
                    vec![ContentBlock::Thinking(Thinking {
                        text: "old thought".into(),
                        signature: None,
                    })],
                    None,
                    None,
                ),
                tool_results: vec![ToolResult {
                    tool_use_id: "c-old".into(),
                    name: "bash".into(),
                    content: vec![ToolResultBlock::Text("ok".into())],
                    is_error: false,
                }],
                running_tool_ids: Vec::new(),
            },
            10_000,
        );
        assert!(resp.header_badges.is_empty());
        assert!(resp.thinking_badges.is_empty());
        assert!(resp.tool_patches.is_empty());

        let user_resp = decorate_row_at(
            &RowDecorateRequest {
                agent_id: "a1".into(),
                record: base_record(
                    "u-old",
                    Role::User,
                    State::Done,
                    vec![ContentBlock::Text("hello".into())],
                    Some(r#"{"source":"agent:worker"}"#.into()),
                    None,
                ),
                tool_results: Vec::new(),
                running_tool_ids: Vec::new(),
            },
            10_000,
        );
        assert!(user_resp.header_badges.is_empty());

        let agents_resp = decorate_agents(&AgentsDecorateRequest {
            agents: vec![base_agent("a-old", None)],
        });
        assert!(agents_resp.agent_badges.is_empty());
    }

    #[test]
    fn annotated_records_and_live_streaming_emit_expected_badges() {
        let resp = decorate_row_at(
            &RowDecorateRequest {
                agent_id: "a1".into(),
                record: base_record(
                    "r-ann",
                    Role::Assistant,
                    State::Done,
                    vec![],
                    Some(r#"{"thinking_elapsed_ms":350}"#.into()),
                    None,
                ),
                tool_results: vec![ToolResult {
                    tool_use_id: "c-ann".into(),
                    name: "bash".into(),
                    content: vec![ToolResultBlock::Info(
                        "[time: started=2026-12-18T11:35:01Z ended=2026-12-18T11:35:02Z elapsed=1200ms]".into(),
                    )],
                    is_error: false,
                }],
                running_tool_ids: vec!["c-live".into()],
            },
            20_000,
        );
        assert_eq!(resp.thinking_badges[0].text.as_deref(), Some("350ms"));
        assert_eq!(
            resp.tool_patches["c-ann"].badges[0].text.as_deref(),
            Some("1.2s")
        );
        assert_eq!(
            resp.tool_patches["c-live"].badges[0].live_since_ms,
            Some(20_000)
        );

        let live_resp = decorate_row_at(
            &RowDecorateRequest {
                agent_id: "a1".into(),
                record: base_record(
                    "r-live",
                    Role::Assistant,
                    State::Writing,
                    vec![ContentBlock::Thinking(Thinking {
                        text: "reasoning...".into(),
                        signature: None,
                    })],
                    None,
                    Some(false),
                ),
                tool_results: Vec::new(),
                running_tool_ids: Vec::new(),
            },
            30_000,
        );
        assert_eq!(live_resp.thinking_badges[0].live_since_ms, Some(30_000));

        let ended_resp = decorate_row_at(
            &RowDecorateRequest {
                agent_id: "a1".into(),
                record: base_record(
                    "r-live",
                    Role::Assistant,
                    State::Writing,
                    vec![ContentBlock::Thinking(Thinking {
                        text: "reasoning...".into(),
                        signature: None,
                    })],
                    None,
                    Some(true),
                ),
                tool_results: Vec::new(),
                running_tool_ids: Vec::new(),
            },
            31_400,
        );
        assert_eq!(ended_resp.thinking_badges[0].text.as_deref(), Some("1.4s"));

        let agents_resp = decorate_agents(&AgentsDecorateRequest {
            agents: vec![base_agent(
                "a-ann",
                Some(r#"{"time_seen_at":"2026-12-18T12:00:00Z"}"#.into()),
            )],
        });
        assert!(agents_resp.agent_badges["a-ann"][0].text.is_some());
    }

    #[test]
    fn ingest_timestamp_prefers_explicit_extra_time() {
        let with_explicit = PromptIngestRequest {
            agent_id: "a1".into(),
            content: vec![],
            extra_json: Some(r#"{"time":"2026-05-01T10:20:30Z"}"#.into()),
            notification: false,
        };
        assert_eq!(ingest_timestamp(&with_explicit), "2026-05-01T10:20:30Z");

        let fallback = PromptIngestRequest {
            agent_id: "a1".into(),
            content: vec![],
            extra_json: None,
            notification: false,
        };
        assert!(DateTime::parse_from_rfc3339(&ingest_timestamp(&fallback)).is_ok());
    }
}
