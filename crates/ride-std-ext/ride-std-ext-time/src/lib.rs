//! Zero-permission `ride-std-ext-time` extension module.
//!
//! - On `NodeRole::Central`: tracks turn/thinking/tool stopwatches from
//!   `agent#event`, provides a static `agent#ext/instruction` legend, attaches
//!   compact write-time `[time: ...]` `ContentBlock::Info` annotations for LLM
//!   prompts (including previous turn duration) and tool results (omitting
//!   redundant same-day dates), and persists `thinking_elapsed_ms` via
//!   `agent#ext/assistant-annotate`.
//! - On `NodeRole::Peer`: progressively decorates chat rows using ONLY
//!   annotations stamped by `ride-std-ext-time` and live in-flight streaming
//!   state, and decorates agent views from the canonical `AgentView::seen_at`.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use crate::contract::AgentView;
use crate::contract::{AgentEvent, RecordEntry, State, Status};
use crate::contract::{
    AssistantAnnotateRequest, AssistantAnnotateResponse, InstructionResponse, InstructionSection,
    PromptIngestRequest, PromptIngestResponse, ToolAnnotateRequest, ToolAnnotateResponse,
};
use crate::contract::{ContentBlock, Role, ToolResult, ToolResultBlock};
use crate::ride::kernel::bus::{self, Delivery, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use wit_bindgen::rt::async_support::spawn_local;

pub(crate) mod contract {
    ride_contract::generate!("module.json");
}

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-time/time-guest@0.1.0",
    generate_all,
});

const AGENT_EVENT: &str = crate::contract::channels::AGENT_EVENTS_BUS;
const INSTRUCTION: &str = crate::contract::channels::AGENT_EXT_INSTRUCTION;
const PROMPT_INGEST: &str = crate::contract::channels::AGENT_EXT_PROMPT_INGEST;
const TOOL_ANNOTATE: &str = crate::contract::channels::AGENT_EXT_TOOL_ANNOTATE;
const ASSISTANT_ANNOTATE: &str = crate::contract::channels::AGENT_EXT_ASSISTANT_ANNOTATE;
const CHAT_EXT_DECORATE_ROW: &str = crate::contract::channels::PEER_EXT_DECORATE_ROW;
const CHAT_EXT_DECORATE_AGENTS: &str = crate::contract::channels::PEER_EXT_DECORATE_AGENTS;
const CHAT_EXT_CHANGED: &str = crate::contract::channels::PEER_EXT_CHANGED;

const THINKING_ELAPSED_KEY: &str = "thinking_elapsed_ms";
const TIME_INSTRUCTION: &str = "消息与工具结果开头可能带有 `[time: ...]` 运行时元数据：用户消息为 UTC 发送时间（附 `prev=<耗时>` 表示上一轮总耗时，非紧接发送时带 `@<结束时间>`）；工具结果为结束时间与执行耗时（同日省略日期）。据此可还原完整工作时间线，勿在回复中模仿输出。";

#[derive(Debug, Clone, Copy)]
enum LiveThinking {
    Running(i64),
    Ended(i64),
}

#[derive(Debug, Clone, Copy)]
struct ActiveTurn {
    started: DateTime<Utc>,
    prompt_time: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy)]
struct FinishedTurn {
    ended: DateTime<Utc>,
    elapsed_ms: i64,
    anchored_to_prompt: bool,
}

type ThinkingSpan = (DateTime<Utc>, Option<DateTime<Utc>>);
type ToolKey = (String, String);

static ACTIVE_THINKING: LazyLock<Mutex<HashMap<String, ThinkingSpan>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ACTIVE_TOOLS: LazyLock<Mutex<HashMap<ToolKey, DateTime<Utc>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ACTIVE_TURNS: LazyLock<Mutex<HashMap<String, ActiveTurn>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LAST_TURNS: LazyLock<Mutex<HashMap<String, FinishedTurn>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LAST_ANCHOR_DATE: LazyLock<Mutex<HashMap<String, NaiveDate>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
const MAX_LIVE_ENTRIES: usize = 256;

static LIVE_THINKING: LazyLock<Mutex<HashMap<String, LiveThinking>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LIVE_TOOLS: LazyLock<Mutex<HashMap<ToolKey, i64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cap_live_thinking(map: &mut HashMap<String, LiveThinking>) {
    while map.len() >= MAX_LIVE_ENTRIES {
        let oldest = map
            .iter()
            .min_by_key(|(_, v)| match v {
                LiveThinking::Ended(_) => i64::MIN,
                LiveThinking::Running(ts) => *ts,
            })
            .map(|(k, _)| k.clone());
        let Some(key) = oldest else { break };
        map.remove(&key);
    }
}

fn cap_live_tools(map: &mut HashMap<ToolKey, i64>) {
    while map.len() >= MAX_LIVE_ENTRIES {
        let oldest = map
            .iter()
            .min_by_key(|(_, ts)| **ts)
            .map(|(k, _)| k.clone());
        let Some(key) = oldest else { break };
        map.remove(&key);
    }
}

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

fn parse_rfc3339_utc(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn format_timestamp(ts: DateTime<Utc>, anchor_date: Option<NaiveDate>) -> String {
    if anchor_date == Some(ts.date_naive()) {
        ts.format("%H:%M:%SZ").to_string()
    } else {
        format_rfc3339(ts)
    }
}

fn format_compact_elapsed(ms: i64) -> String {
    let ms = ms.max(0);
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let tenths = (ms + 50) / 100;
    if tenths < 600 {
        let secs = tenths / 10;
        let frac = tenths % 10;
        return if frac == 0 {
            format!("{secs}s")
        } else {
            format!("{secs}.{frac}s")
        };
    }
    let total_secs = (ms + 500) / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    let mut out = String::new();
    if hours > 0 {
        out.push_str(&format!("{hours}h"));
    }
    if mins > 0 {
        out.push_str(&format!("{mins}m"));
    }
    if secs > 0 {
        out.push_str(&format!("{secs}s"));
    }
    out
}

fn parse_compact_elapsed(raw: &str) -> Option<i64> {
    if let Some(ms_str) = raw.strip_suffix("ms") {
        return ms_str.parse::<i64>().ok().filter(|ms| *ms >= 0);
    }
    let mut rest = raw;
    let mut total_ms: i64 = 0;
    let mut matched = false;
    if let Some((h, tail)) = rest.split_once('h') {
        let hours = h.parse::<i64>().ok().filter(|v| *v >= 0)?;
        total_ms = total_ms.checked_add(hours.checked_mul(3_600_000)?)?;
        rest = tail;
        matched = true;
    }
    if let Some((m, tail)) = rest.split_once('m') {
        let mins = m.parse::<i64>().ok().filter(|v| *v >= 0)?;
        total_ms = total_ms.checked_add(mins.checked_mul(60_000)?)?;
        rest = tail;
        matched = true;
    }
    if let Some(s_str) = rest.strip_suffix('s') {
        let secs_ms = if let Some((whole, frac)) = s_str.split_once('.') {
            if frac.len() != 1 {
                return None;
            }
            let w = whole.parse::<i64>().ok().filter(|v| *v >= 0)?;
            let f = frac.parse::<i64>().ok().filter(|v| (0..=9).contains(v))?;
            w.checked_mul(1000)?.checked_add(f * 100)?
        } else {
            s_str
                .parse::<i64>()
                .ok()
                .filter(|v| *v >= 0)?
                .checked_mul(1000)?
        };
        total_ms = total_ms.checked_add(secs_ms)?;
        rest = "";
        matched = true;
    }
    (matched && rest.is_empty()).then_some(total_ms)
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
            .and_then(|inner| inner.split_whitespace().next()),
        _ => None,
    })
}

fn parse_elapsed_from_tool_info(blocks: &[ToolResultBlock]) -> Option<i64> {
    blocks.iter().find_map(|block| {
        let ToolResultBlock::Info(text) = block else {
            return None;
        };
        let inner = text
            .strip_prefix("[time:")
            .and_then(|rest| rest.strip_suffix(']'))?;
        inner
            .split_whitespace()
            .nth(1)
            .and_then(parse_compact_elapsed)
    })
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
    let dt = parse_rfc3339_utc(at)?;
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
        if !live.contains_key(&req.record.id) {
            cap_live_thinking(&mut live);
        }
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
            if !live_tools.contains_key(&key) {
                cap_live_tools(&mut live_tools);
            }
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
        if a.seen_at.is_empty() {
            continue;
        }
        if let Some(label) = format_time_label(&a.seen_at) {
            resp.agent_badges
                .insert(a.meta.id.clone(), vec![static_badge(label)]);
        }
    }
    resp
}

fn instruction_response() -> InstructionResponse {
    InstructionResponse {
        sections: vec![InstructionSection {
            id: "time".into(),
            priority: 25,
            content: TIME_INSTRUCTION.into(),
        }],
    }
}

fn ingest_timestamp(
    req: &PromptIngestRequest,
    now: DateTime<Utc>,
) -> (String, Option<DateTime<Utc>>) {
    if let Some(raw_extra) = req.extra_json.as_deref()
        && let Ok(extra) = serde_json::from_str::<Value>(raw_extra)
        && let Some(ts) = extra
            .get("time")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return (ts.to_string(), parse_rfc3339_utc(ts));
    }
    (format_rfc3339(now), Some(now))
}

fn is_novel_source(extra_json: Option<&str>) -> bool {
    parse_extra_obj(extra_json)
        .and_then(|m| m.get("source")?.as_str().map(|s| s == "novel"))
        .unwrap_or(false)
}

fn ingest_prompt(req: &PromptIngestRequest, now: DateTime<Utc>) -> Option<ContentBlock> {
    if is_novel_source(req.extra_json.as_deref()) || has_time_info(&req.content) {
        return None;
    }
    let (ts, dt) = ingest_timestamp(req, now);
    let prev = LAST_TURNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&req.agent_id);
    let label = match prev {
        None => format!("[time: {ts}]"),
        Some(turn) => {
            let dur = format_compact_elapsed(turn.elapsed_ms);
            if turn.anchored_to_prompt {
                format!("[time: {ts} prev={dur}]")
            } else {
                let end_ts = format_timestamp(turn.ended, dt.map(|d| d.date_naive()));
                format!("[time: {ts} prev={dur}@{end_ts}]")
            }
        }
    };
    Some(ContentBlock::Info(label))
}

fn annotate_tool(agent_id: &str, call_id: &str, ended: DateTime<Utc>) -> ContentBlock {
    let started = ACTIVE_TOOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(agent_id.to_string(), call_id.to_string()))
        .unwrap_or(ended);
    let elapsed_ms = ended
        .signed_duration_since(started)
        .num_milliseconds()
        .max(0);
    let mut anchors = LAST_ANCHOR_DATE.lock().unwrap_or_else(|e| e.into_inner());
    let anchor = anchors.get(agent_id).copied();
    let ts = format_timestamp(ended, anchor);
    if anchor != Some(ended.date_naive()) {
        anchors.insert(agent_id.to_string(), ended.date_naive());
    }
    ContentBlock::Info(format!(
        "[time: {ts} {}]",
        format_compact_elapsed(elapsed_ms)
    ))
}

fn clear_turn_timers(agent_id: &str) {
    ACTIVE_THINKING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
    ACTIVE_TOOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(id, _), _| id != agent_id);
}

fn clear_agent_state(agent_id: &str) {
    clear_turn_timers(agent_id);
    ACTIVE_TURNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
    LAST_TURNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
    LAST_ANCHOR_DATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
}

fn record_agent_event(event: &AgentEvent, now: DateTime<Utc>) {
    match event {
        AgentEvent::UserPrompt(ev) => {
            let prompt_time = extract_prompt_time(&ev.prompt.content).and_then(parse_rfc3339_utc);
            if let Some(pt) = prompt_time {
                LAST_ANCHOR_DATE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(ev.agent_id.clone(), pt.date_naive());
            }
            ACTIVE_TURNS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    ev.agent_id.clone(),
                    ActiveTurn {
                        started: now,
                        prompt_time,
                    },
                );
            LAST_TURNS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&ev.agent_id);
        }
        AgentEvent::AssistantStarted(ev) => {
            ACTIVE_TURNS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(ev.agent_id.clone())
                .or_insert(ActiveTurn {
                    started: now,
                    prompt_time: None,
                });
        }
        AgentEvent::ThinkingMarked(ev) => {
            let mut map = ACTIVE_THINKING.lock().unwrap_or_else(|e| e.into_inner());
            if !ev.ended {
                map.entry(ev.agent_id.clone()).or_insert((now, None));
            } else if let Some(slot) = map.get_mut(&ev.agent_id) {
                slot.1.get_or_insert(now);
            }
        }
        AgentEvent::ToolStarted(ev) => {
            ACTIVE_TOOLS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((ev.agent_id.clone(), ev.call_id.clone()), now);
        }
        AgentEvent::StatusChanged(ev)
            if matches!(
                ev.status,
                Status::Idle | Status::Interrupted | Status::Failed(_)
            ) =>
        {
            clear_turn_timers(&ev.agent_id);
            if let Some(turn) = ACTIVE_TURNS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&ev.agent_id)
            {
                let elapsed_ms = now
                    .signed_duration_since(turn.started)
                    .num_milliseconds()
                    .max(0);
                let anchored_to_prompt = turn
                    .prompt_time
                    .is_some_and(|pt| (turn.started - pt).num_seconds().abs() < 2);
                LAST_TURNS.lock().unwrap_or_else(|e| e.into_inner()).insert(
                    ev.agent_id.clone(),
                    FinishedTurn {
                        ended: now,
                        elapsed_ms,
                        anchored_to_prompt,
                    },
                );
            }
        }
        AgentEvent::Compacted(ev) => {
            LAST_ANCHOR_DATE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&ev.agent_id);
            LAST_TURNS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&ev.agent_id);
            if let Some(turn) = ACTIVE_TURNS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&ev.agent_id)
            {
                turn.prompt_time = None;
            }
        }
        AgentEvent::RecordCut(ev) => {
            clear_turn_timers(&ev.agent_id);
        }
        AgentEvent::AgentDeleted(id) | AgentEvent::TurnDetached(id) => {
            clear_agent_state(id);
        }
        _ => {}
    }
}

fn handle_instruction(d: &Delivery) -> Result<Vec<u8>, String> {
    #[derive(Deserialize)]
    struct GroupOnly {
        #[serde(default)]
        group: Option<String>,
    }
    let raw = d.payload();
    if !raw.is_empty() {
        let req: GroupOnly = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
        if req.group.as_deref() == Some("novel") {
            return serde_json::to_vec(&InstructionResponse {
                sections: Vec::new(),
            })
            .map_err(|err| err.to_string());
        }
    }
    serde_json::to_vec(&instruction_response()).map_err(|err| err.to_string())
}

fn handle_ingest(d: &Delivery) -> Result<Vec<u8>, String> {
    let req_raw = d.payload();
    if req_raw.is_empty() {
        return Ok(Vec::new());
    }
    let req: PromptIngestRequest =
        serde_json::from_slice(&req_raw).map_err(|err| err.to_string())?;
    let Some(block) = ingest_prompt(&req, Utc::now()) else {
        return serde_json::to_vec(&PromptIngestResponse {
            content: Vec::new(),
        })
        .map_err(|err| err.to_string());
    };
    let reply = PromptIngestResponse {
        content: vec![block],
    };
    serde_json::to_vec(&reply).map_err(|err| err.to_string())
}

fn handle_tool_annotate(d: &Delivery) -> Result<Vec<u8>, String> {
    let raw = d.payload();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let info: ToolAnnotateRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if info.tool_name == "novel_present_turn" {
        return serde_json::to_vec(&ToolAnnotateResponse {
            content: Vec::new(),
        })
        .map_err(|err| err.to_string());
    }
    let response = ToolAnnotateResponse {
        content: vec![annotate_tool(&info.agent_id, &info.call_id, Utc::now())],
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
    record_agent_event(&event, Utc::now());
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
            NodeRole::Central => {
                for ch in [
                    INSTRUCTION,
                    PROMPT_INGEST,
                    TOOL_ANNOTATE,
                    ASSISTANT_ANNOTATE,
                    crate::contract::channels::KERNEL_EXT_LICENSES,
                ] {
                    let mut sub = ctx.subscribe(ch.to_string()).await?;
                    spawn_local(async move {
                        while let Some(d) = sub.next().await {
                            let res = match ch {
                                INSTRUCTION => handle_instruction(&d),
                                PROMPT_INGEST => handle_ingest(&d),
                                TOOL_ANNOTATE => handle_tool_annotate(&d),
                                crate::contract::channels::KERNEL_EXT_LICENSES => {
                                    Ok(include_bytes!(concat!(env!("OUT_DIR"), "/licenses.json"))
                                        .to_vec())
                                }
                                _ => handle_assistant_annotate(&d),
                            };
                            match res {
                                Ok(bytes) => d.reply(&bytes),
                                Err(err) => d.fail(&err),
                            }
                        }
                    });
                }
                let mut event_sub = ctx.subscribe(AGENT_EVENT.to_string()).await?;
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
                    bus::request(
                        CHAT_EXT_CHANGED.to_string(),
                        Vec::new(),
                        bus::RequestOptions {
                            node: bus::RequestNode::Local,
                            allow_draining: false,
                            target: None,
                            timeout_ms: Some(1_000),
                            trace_id: None,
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
    use crate::contract::AgentMeta;
    use crate::contract::{Prompt, Thinking};
    use crate::contract::{Spent, Status};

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

        let mut old_agent = base_agent("a-old", None);
        old_agent.seen_at.clear();
        let agents_resp = decorate_agents(&AgentsDecorateRequest {
            agents: vec![old_agent],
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
                    content: vec![ToolResultBlock::Info("[time: 11:35:02Z 1.2s]".into())],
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

        let user_with_prev = decorate_row_at(
            &RowDecorateRequest {
                agent_id: "a1".into(),
                record: base_record(
                    "u-prev",
                    Role::User,
                    State::Done,
                    vec![
                        ContentBlock::Info("[time: 2026-12-18T11:35:00Z prev=22s]".into()),
                        ContentBlock::Text("hello".into()),
                    ],
                    Some(r#"{"source":"agent:worker"}"#.into()),
                    None,
                ),
                tool_results: Vec::new(),
                running_tool_ids: Vec::new(),
            },
            20_000,
        );
        assert_eq!(
            user_with_prev.header_badges[0].text.as_deref(),
            Some("12-18 11:35")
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
            agents: vec![base_agent("a-ann", None)],
        });
        assert!(agents_resp.agent_badges["a-ann"][0].text.is_some());
    }

    fn utc(raw: &str) -> DateTime<Utc> {
        parse_rfc3339_utc(raw).expect("valid rfc3339")
    }

    #[test]
    fn ingest_timestamp_prefers_explicit_extra_time() {
        let now = utc("2026-05-01T12:00:00Z");
        let with_explicit = PromptIngestRequest {
            agent_id: "a-ts".into(),
            content: vec![],
            extra_json: Some(r#"{"time":"2026-05-01T10:20:30Z"}"#.into()),
            notification: false,
        };
        assert_eq!(
            ingest_timestamp(&with_explicit, now).0,
            "2026-05-01T10:20:30Z"
        );

        let fallback = PromptIngestRequest {
            agent_id: "a-ts".into(),
            content: vec![],
            extra_json: None,
            notification: false,
        };
        assert_eq!(ingest_timestamp(&fallback, now).0, "2026-05-01T12:00:00Z");
    }

    #[test]
    fn compact_elapsed_round_trips_and_rejects_invalid() {
        let cases = [
            (0, "0ms", 0),
            (350, "350ms", 350),
            (1000, "1s", 1000),
            (1200, "1.2s", 1200),
            (59_940, "59.9s", 59_900),
            (59_960, "1m", 60_000),
            (125_000, "2m5s", 125_000),
            (3_600_000, "1h", 3_600_000),
            (3_665_000, "1h1m5s", 3_665_000),
        ];
        for (input, formatted, parsed) in cases {
            assert_eq!(format_compact_elapsed(input), formatted);
            assert_eq!(parse_compact_elapsed(formatted), Some(parsed));
        }
        for bad in ["", "ms", "-5s", "12:30:07Z", "1.23s", "1m2m"] {
            assert_eq!(parse_compact_elapsed(bad), None, "should reject {bad}");
        }
    }

    #[test]
    fn full_timeline_tracks_tools_turn_duration_and_midnight() {
        use crate::contract::{StatusChangedEvent, ToolStartedEvent, UserPromptEvent};

        let agent = "timeline-full";
        let t0 = utc("2026-12-23T23:59:40Z");
        let turn1_block = ingest_prompt(
            &PromptIngestRequest {
                agent_id: agent.into(),
                content: vec![ContentBlock::Text("run build".into())],
                extra_json: None,
                notification: false,
            },
            t0,
        );
        assert_eq!(
            turn1_block,
            Some(ContentBlock::Info("[time: 2026-12-23T23:59:40Z]".into()))
        );

        record_agent_event(
            &AgentEvent::UserPrompt(UserPromptEvent {
                agent_id: agent.into(),
                id: "u1".into(),
                prompt: Prompt {
                    role: Role::User,
                    content: vec![turn1_block.unwrap(), ContentBlock::Text("run build".into())],
                    extra_json: None,
                },
                created_at: format_rfc3339(t0),
                inbox_id: None,
            }),
            t0,
        );

        // Same-day tool call omits date.
        record_agent_event(
            &AgentEvent::ToolStarted(ToolStartedEvent {
                agent_id: agent.into(),
                id: "tr1".into(),
                call_id: "c1".into(),
                name: "bash".into(),
                created_at: "2026-12-23T23:59:45Z".into(),
            }),
            utc("2026-12-23T23:59:45Z"),
        );
        assert_eq!(
            annotate_tool(agent, "c1", utc("2026-12-23T23:59:46.200Z")),
            ContentBlock::Info("[time: 23:59:46Z 1.2s]".into())
        );

        // Crossing UTC midnight re-anchors full date automatically.
        record_agent_event(
            &AgentEvent::ToolStarted(ToolStartedEvent {
                agent_id: agent.into(),
                id: "tr2".into(),
                call_id: "c2".into(),
                name: "bash".into(),
                created_at: "2026-12-23T23:59:55Z".into(),
            }),
            utc("2026-12-23T23:59:55Z"),
        );
        assert_eq!(
            annotate_tool(agent, "c2", utc("2026-12-24T00:00:05Z")),
            ContentBlock::Info("[time: 2026-12-24T00:00:05Z 10s]".into())
        );

        // Turn 1 (uncompacted) finishes at 00:00:20Z -> 40s total duration, anchored to prompt.
        record_agent_event(
            &AgentEvent::StatusChanged(StatusChangedEvent {
                agent_id: agent.into(),
                status: Status::Idle,
                inbox_id: None,
            }),
            utc("2026-12-24T00:00:20Z"),
        );

        // Duplicate ingest on already-stamped content must not consume prev turn.
        assert_eq!(
            ingest_prompt(
                &PromptIngestRequest {
                    agent_id: agent.into(),
                    content: vec![ContentBlock::Info("[time: 2026-12-24T00:01:00Z]".into())],
                    extra_json: None,
                    notification: false,
                },
                utc("2026-12-24T00:01:00Z"),
            ),
            None
        );

        // Next user prompt carries prev=40s once.
        let turn2_block = ingest_prompt(
            &PromptIngestRequest {
                agent_id: agent.into(),
                content: vec![ContentBlock::Text("next".into())],
                extra_json: None,
                notification: false,
            },
            utc("2026-12-24T00:01:00Z"),
        );
        assert_eq!(
            turn2_block,
            Some(ContentBlock::Info(
                "[time: 2026-12-24T00:01:00Z prev=40s]".into()
            ))
        );

        clear_agent_state(agent);
    }

    #[test]
    fn mid_turn_compaction_reanchors_tool_date_and_prev_end() {
        use crate::contract::{
            CompactedEvent, StatusChangedEvent, ToolStartedEvent, UserPromptEvent,
        };

        let agent = "timeline-compact";
        let t2 = utc("2026-12-24T00:01:00Z");
        record_agent_event(
            &AgentEvent::UserPrompt(UserPromptEvent {
                agent_id: agent.into(),
                id: "u2".into(),
                prompt: Prompt {
                    role: Role::User,
                    content: vec![
                        ContentBlock::Info("[time: 2026-12-24T00:01:00Z]".into()),
                        ContentBlock::Text("next".into()),
                    ],
                    extra_json: None,
                },
                created_at: format_rfc3339(t2),
                inbox_id: None,
            }),
            t2,
        );
        record_agent_event(
            &AgentEvent::Compacted(CompactedEvent {
                agent_id: agent.into(),
                id: "cmp1".into(),
                content: vec![],
                kept_from: None,
                usage: None,
                created_at: "2026-12-24T00:01:05Z".into(),
            }),
            utc("2026-12-24T00:01:05Z"),
        );
        record_agent_event(
            &AgentEvent::ToolStarted(ToolStartedEvent {
                agent_id: agent.into(),
                id: "tr3".into(),
                call_id: "c3".into(),
                name: "read".into(),
                created_at: "2026-12-24T00:01:07Z".into(),
            }),
            utc("2026-12-24T00:01:07Z"),
        );
        assert_eq!(
            annotate_tool(agent, "c3", utc("2026-12-24T00:01:07.350Z")),
            ContentBlock::Info("[time: 2026-12-24T00:01:07Z 350ms]".into())
        );
        record_agent_event(
            &AgentEvent::StatusChanged(StatusChangedEvent {
                agent_id: agent.into(),
                status: Status::Idle,
                inbox_id: None,
            }),
            utc("2026-12-24T00:01:20Z"),
        );
        assert_eq!(
            ingest_prompt(
                &PromptIngestRequest {
                    agent_id: agent.into(),
                    content: vec![ContentBlock::Text("after compact".into())],
                    extra_json: None,
                    notification: false,
                },
                utc("2026-12-24T00:02:00Z"),
            ),
            Some(ContentBlock::Info(
                "[time: 2026-12-24T00:02:00Z prev=20s@00:01:20Z]".into()
            ))
        );
        clear_agent_state(agent);
    }

    #[test]
    fn queued_ingest_across_midnight_does_not_corrupt_active_turn_date_anchor() {
        use crate::contract::{ToolStartedEvent, UserPromptEvent};

        let agent = "timeline-midnight-queue";
        let t0 = utc("2026-12-23T23:59:30Z");
        record_agent_event(
            &AgentEvent::UserPrompt(UserPromptEvent {
                agent_id: agent.into(),
                id: "u1".into(),
                prompt: Prompt {
                    role: Role::User,
                    content: vec![
                        ContentBlock::Info("[time: 2026-12-23T23:59:30Z]".into()),
                        ContentBlock::Text("work".into()),
                    ],
                    extra_json: None,
                },
                created_at: format_rfc3339(t0),
                inbox_id: None,
            }),
            t0,
        );

        // A queued follow-up is ingested after UTC midnight before UserPrompt is committed.
        assert_eq!(
            ingest_prompt(
                &PromptIngestRequest {
                    agent_id: agent.into(),
                    content: vec![ContentBlock::Text("queued follow-up".into())],
                    extra_json: None,
                    notification: false,
                },
                utc("2026-12-24T00:00:05Z"),
            ),
            Some(ContentBlock::Info("[time: 2026-12-24T00:00:05Z]".into()))
        );

        // Turn 1's active tool finishing on 2026-12-24 must still emit the full date anchor.
        record_agent_event(
            &AgentEvent::ToolStarted(ToolStartedEvent {
                agent_id: agent.into(),
                id: "tr1".into(),
                call_id: "c1".into(),
                name: "bash".into(),
                created_at: "2026-12-24T00:00:05Z".into(),
            }),
            utc("2026-12-24T00:00:05Z"),
        );
        assert_eq!(
            annotate_tool(agent, "c1", utc("2026-12-24T00:00:10Z")),
            ContentBlock::Info("[time: 2026-12-24T00:00:10Z 5s]".into())
        );
        clear_agent_state(agent);
    }

    #[test]
    fn queued_interrupted_and_resumed_turns_preserve_prev_and_static_instruction() {
        use crate::contract::{
            AssistantStartedEvent, RecordCutEvent, StatusChangedEvent, UserPromptEvent,
        };

        let agent = "timeline-queued";
        // Prompt was sent at 12:30:00Z, queued until 12:30:50Z, ended at 12:31:00Z (10s).
        record_agent_event(
            &AgentEvent::UserPrompt(UserPromptEvent {
                agent_id: agent.into(),
                id: "uq1".into(),
                prompt: Prompt {
                    role: Role::User,
                    content: vec![
                        ContentBlock::Info("[time: 2026-12-23T12:30:00Z]".into()),
                        ContentBlock::Text("queued".into()),
                    ],
                    extra_json: None,
                },
                created_at: "2026-12-23T12:30:00Z".into(),
                inbox_id: None,
            }),
            utc("2026-12-23T12:30:50Z"),
        );
        record_agent_event(
            &AgentEvent::StatusChanged(StatusChangedEvent {
                agent_id: agent.into(),
                status: Status::Idle,
                inbox_id: None,
            }),
            utc("2026-12-23T12:31:00Z"),
        );
        let same_day_next = ingest_prompt(
            &PromptIngestRequest {
                agent_id: agent.into(),
                content: vec![ContentBlock::Text("after queue".into())],
                extra_json: None,
                notification: false,
            },
            utc("2026-12-23T12:32:00Z"),
        );
        assert_eq!(
            same_day_next,
            Some(ContentBlock::Info(
                "[time: 2026-12-23T12:32:00Z prev=10s@12:31:00Z]".into()
            ))
        );

        // Real user interrupt sequence: UserPrompt -> AssistantStarted -> StatusChanged(Interrupted) -> RecordCut.
        let ti = utc("2026-12-23T12:32:00Z");
        record_agent_event(
            &AgentEvent::UserPrompt(UserPromptEvent {
                agent_id: agent.into(),
                id: "ui1".into(),
                prompt: Prompt {
                    role: Role::User,
                    content: vec![
                        same_day_next.unwrap(),
                        ContentBlock::Text("after queue".into()),
                    ],
                    extra_json: None,
                },
                created_at: format_rfc3339(ti),
                inbox_id: None,
            }),
            ti,
        );
        record_agent_event(
            &AgentEvent::AssistantStarted(AssistantStartedEvent {
                agent_id: agent.into(),
                id: "ai1".into(),
                created_at: "2026-12-23T12:32:01Z".into(),
            }),
            utc("2026-12-23T12:32:01Z"),
        );
        record_agent_event(
            &AgentEvent::StatusChanged(StatusChangedEvent {
                agent_id: agent.into(),
                status: Status::Interrupted,
                inbox_id: None,
            }),
            utc("2026-12-23T12:32:15Z"),
        );
        record_agent_event(
            &AgentEvent::RecordCut(RecordCutEvent {
                agent_id: agent.into(),
                id: "ai1".into(),
                content: None,
                ended_at: "2026-12-23T12:32:15Z".into(),
            }),
            utc("2026-12-23T12:32:15Z"),
        );
        assert_eq!(
            ingest_prompt(
                &PromptIngestRequest {
                    agent_id: agent.into(),
                    content: vec![ContentBlock::Text("retry".into())],
                    extra_json: None,
                    notification: false,
                },
                utc("2026-12-23T12:33:00Z"),
            ),
            Some(ContentBlock::Info(
                "[time: 2026-12-23T12:33:00Z prev=15s]".into()
            ))
        );

        // Resumed turn without UserPrompt interrupted across UTC midnight (with RecordCut)
        // carries full end timestamp.
        record_agent_event(
            &AgentEvent::AssistantStarted(AssistantStartedEvent {
                agent_id: agent.into(),
                id: "ra1".into(),
                created_at: "2026-12-23T23:59:45Z".into(),
            }),
            utc("2026-12-23T23:59:45Z"),
        );
        record_agent_event(
            &AgentEvent::StatusChanged(StatusChangedEvent {
                agent_id: agent.into(),
                status: Status::Interrupted,
                inbox_id: None,
            }),
            utc("2026-12-23T23:59:55Z"),
        );
        record_agent_event(
            &AgentEvent::RecordCut(RecordCutEvent {
                agent_id: agent.into(),
                id: "ra1".into(),
                content: None,
                ended_at: "2026-12-23T23:59:55Z".into(),
            }),
            utc("2026-12-23T23:59:55Z"),
        );
        let next_day = ingest_prompt(
            &PromptIngestRequest {
                agent_id: agent.into(),
                content: vec![ContentBlock::Text("morning".into())],
                extra_json: None,
                notification: false,
            },
            utc("2026-12-24T08:00:00Z"),
        );
        assert_eq!(
            next_day,
            Some(ContentBlock::Info(
                "[time: 2026-12-24T08:00:00Z prev=10s@2026-12-23T23:59:55Z]".into()
            ))
        );

        // Instruction is static and deterministic for prefix cache stability.
        let inst = instruction_response();
        assert_eq!(inst.sections.len(), 1);
        assert_eq!(inst.sections[0].id, "time");
        assert_eq!(inst.sections[0].priority, 25);
        assert_eq!(inst.sections[0].content, TIME_INSTRUCTION);
        clear_agent_state(agent);
    }
}
