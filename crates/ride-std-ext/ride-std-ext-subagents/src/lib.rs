//! Pluggable multi-agent orchestration module (`sub_agent`, `sub_agents`,
//! `report`, `audit`).

mod api;
mod state;
mod tools;

use crate::ride::kernel::bus::{self, Delivery, ModuleContext, RequestOptions};
use crate::ride::kernel::sys::NodeRole;
use crate::ride::std_agent::api::AgentView;
use crate::ride::std_agent::events::{AgentEvent, RecordEntry, Status};
use crate::ride::std_agent::ext::{
    CompactionFactsRequest, CompactionFactsResponse, ToolCatalogRequest, ToolCatalogResponse,
    ToolExecuteRequest, ToolExecuteResponse,
};
use crate::ride::std_provider::types::{ContentBlock, Prompt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use state::{Relation, StateStore, SubagentState};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};
use wit_bindgen::rt::async_support::spawn_local;

pub(crate) const SUBAGENT_GROUP: &str = "subagent";

const STATE_PATH: &str = "/bundle/subagents.json";
const FINISHED_CAP: usize = 64;
const CHAT_EXT_DECORATE_ROW: &str = "ghcr.io/sheason2019/ride-api/chat#ext/decorate-row";
const CHAT_EXT_PANELS: &str = "ghcr.io/sheason2019/ride-api/chat#ext/panels";
const CHAT_EXT_PANEL_ACTION: &str = "ghcr.io/sheason2019/ride-api/chat#ext/panel-action";
const CHAT_EXT_CHROME: &str = "ghcr.io/sheason2019/ride-api/chat#ext/chrome";
const CHAT_EXT_CHANGED: &str = "ghcr.io/sheason2019/ride-api/chat#ext/changed";
const CLIENT_RPC: &str = "ghcr.io/sheason2019/ride-api/client#rpc";
const CLIENT_TARGET: &str = "interface:ghcr.io/sheason2019/ride-api/client";

static FINISHED: LazyLock<Mutex<VecDeque<(String, Status)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));
static STATE: LazyLock<Mutex<StateStore>> = LazyLock::new(|| Mutex::new(StateStore::empty()));

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-subagents/subagents-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct SubagentsComponent;

async fn emit_chat_changed() {
    let _ = bus::publish(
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
    .await;
}

async fn handle_peer_ext(channel: &str, d: &Delivery) -> Result<Vec<u8>, String> {
    match channel {
        CHAT_EXT_DECORATE_ROW => handle_decorate_row(d),
        CHAT_EXT_PANELS => handle_panels(d),
        CHAT_EXT_PANEL_ACTION => handle_panel_action(d).await,
        CHAT_EXT_CHROME => handle_chrome(d),
        other => Err(format!("unknown peer ext channel `{other}`")),
    }
}

impl exports::ride::kernel::module_guest::Guest for SubagentsComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role == NodeRole::Peer {
            let mut tasks = Vec::with_capacity(4);
            for ch in [
                CHAT_EXT_DECORATE_ROW,
                CHAT_EXT_PANELS,
                CHAT_EXT_PANEL_ACTION,
                CHAT_EXT_CHROME,
            ] {
                let mut sub = ctx.subscribe(ch.to_string()).await?;
                tasks.push(spawn_local(async move {
                    while let Some(d) = sub.next().await {
                        if ch == CHAT_EXT_PANEL_ACTION {
                            spawn_local(async move {
                                match handle_peer_ext(ch, &d).await {
                                    Ok(bytes) => d.reply(&bytes),
                                    Err(err) => d.fail(&err),
                                }
                            });
                        } else {
                            match handle_peer_ext(ch, &d).await {
                                Ok(bytes) => d.reply(&bytes),
                                Err(err) => d.fail(&err),
                            }
                        }
                    }
                }));
            }
            ctx.ready();
            emit_chat_changed().await;
            ctx.wait_teardown().await;
            drop(tasks);
            emit_chat_changed().await;
            return Ok(());
        }
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = StateStore::open(STATE_PATH);
        let channels = [
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog",
            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self",
            "ghcr.io/sheason2019/ride-api/agent#ext/compaction-facts",
            "ghcr.io/sheason2019/ride-api/agent#event",
        ];
        let mut subs = Vec::with_capacity(channels.len());
        for ch in channels {
            subs.push((ch, ctx.subscribe(ch.to_string()).await?));
        }
        for (ch, mut sub) in subs {
            spawn_local(async move {
                while let Some(d) = sub.next().await {
                    spawn_local(async move {
                        let out = match ch {
                            "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog" => {
                                tool_catalog(&d).await
                            }
                            "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self" => {
                                tool_execute(&d).await
                            }
                            "ghcr.io/sheason2019/ride-api/agent#ext/compaction-facts" => {
                                compaction_facts(&d).await
                            }
                            "ghcr.io/sheason2019/ride-api/agent#event" => {
                                let frame = d.payload();
                                on_agent_event(&frame).await;
                                Ok(Vec::new())
                            }
                            other => Err(format!(
                                "ride-std-ext-subagents does not listen on `{other}`"
                            )),
                        };
                        match out {
                            Ok(bytes) => d.reply(&bytes),
                            Err(err) => d.fail(&err),
                        }
                    });
                }
            });
        }
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

export!(SubagentsComponent);

#[derive(Debug, Deserialize)]
struct RowDecorateReq {
    record: RecordEntry,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AgentsContextReq {
    selected_agent_id: Option<String>,
    agents: Vec<AgentView>,
}

#[derive(Debug, Serialize)]
struct PanelKeyBindingWire {
    key: &'static str,
    action: &'static str,
    label: Option<&'static str>,
    blur: bool,
}

#[derive(Debug, Serialize)]
struct PanelSlotRowWire {
    id: String,
    label: String,
    active: bool,
    status_text: String,
    tone: &'static str,
    spinner: bool,
    badges: Vec<Value>,
    bindings: Vec<PanelKeyBindingWire>,
}

fn status_label(status: &Status) -> &'static str {
    match status {
        Status::Idle => "idle",
        Status::Answering => "answering",
        Status::Compacting => "compacting",
        Status::Interrupted => "interrupted",
        Status::Failed(_) => "failed",
    }
}

fn status_is_busy(status: &Status) -> bool {
    matches!(status, Status::Answering | Status::Compacting)
}

pub(crate) fn relation_of_view(
    view: &AgentView,
    state: Option<&SubagentState>,
) -> Option<Relation> {
    if view.meta.group.as_deref() != Some(SUBAGENT_GROUP) {
        return None;
    }
    if let Some(rel) = state.and_then(|s| s.relations.get(&view.meta.id)) {
        return Some(rel.clone());
    }
    let raw = view.meta.extra_json.as_deref()?;
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let parent_id = parsed
        .get("parent_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let name = parsed
        .get("subagent_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&view.meta.name)
        .to_string();
    Some(Relation { parent_id, name })
}

pub(crate) fn relation_of(view: &AgentView) -> Option<Relation> {
    let store = STATE.lock().unwrap_or_else(|e| e.into_inner());
    relation_of_view(view, Some(store.state()))
}

pub(crate) fn record_relation(child_id: &str, parent_id: &str, name: &str) {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .record_relation(child_id, parent_id, name);
}

fn build_children_map<'a>(
    agents: &'a [AgentView],
    state: Option<&SubagentState>,
) -> HashMap<String, Vec<&'a str>> {
    let ids: HashSet<&str> = agents.iter().map(|a| a.meta.id.as_str()).collect();
    let mut children: HashMap<String, Vec<&str>> = HashMap::new();
    for a in agents {
        if let Some(rel) = relation_of_view(a, state)
            && ids.contains(rel.parent_id.as_str())
        {
            children
                .entry(rel.parent_id)
                .or_default()
                .push(a.meta.id.as_str());
        }
    }
    children
}

fn collect_descendants<'a>(
    selected: &'a str,
    children: &'a HashMap<String, Vec<&'a str>>,
) -> HashSet<&'a str> {
    let mut stack = vec![selected];
    let mut descendants = HashSet::new();
    while let Some(cur) = stack.pop() {
        if let Some(kids) = children.get(cur) {
            for &kid in kids {
                if descendants.insert(kid) {
                    stack.push(kid);
                }
            }
        }
    }
    descendants
}

fn handle_decorate_row(d: &Delivery) -> Result<Vec<u8>, String> {
    let raw = d.payload();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let req: RowDecorateReq = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let Some(extra_raw) = req.record.prompt.extra_json.as_deref() else {
        return Ok(Vec::new());
    };
    let Ok(extra) = serde_json::from_str::<Value>(extra_raw) else {
        return Ok(Vec::new());
    };
    let source = extra.get("source").and_then(Value::as_str);
    let kind = extra.get("kind").and_then(Value::as_str);
    let mut header_badges = Vec::new();
    if let Some(src) = source
        && src.starts_with("agent:")
    {
        header_badges.push(json!({ "text": src, "tone": "Accent" }));
    }
    let fold_as = if kind == Some("report") {
        let summary = source.and_then(|s| s.strip_prefix("agent:")).unwrap_or("");
        Some(json!({
            "header": "Progress report",
            "header_i18n": [{ "lang": "zh", "text": "新进度汇报" }],
            "summary": (!summary.is_empty()).then_some(summary),
        }))
    } else {
        None
    };
    if header_badges.is_empty() && fold_as.is_none() {
        return Ok(Vec::new());
    }
    let mut out = serde_json::Map::new();
    if !header_badges.is_empty() {
        out.insert("header_badges".into(), Value::Array(header_badges));
    }
    if let Some(fold) = fold_as {
        out.insert("fold_as".into(), fold);
    }
    serde_json::to_vec(&Value::Object(out)).map_err(|err| err.to_string())
}

fn handle_panels(d: &Delivery) -> Result<Vec<u8>, String> {
    let raw = d.payload();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let req: AgentsContextReq = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let Some(selected) = req.selected_agent_id.as_deref() else {
        return Ok(Vec::new());
    };
    let children = build_children_map(&req.agents, None);
    let descendants = collect_descendants(selected, &children);
    let mut rows = Vec::new();
    for a in &req.agents {
        if !descendants.contains(a.meta.id.as_str()) {
            continue;
        }
        let busy = status_is_busy(&a.status);
        let failed = matches!(a.status, Status::Failed(_));
        if !busy && !failed {
            continue;
        }
        let tone = if failed { "Error" } else { "Accent" };
        let mut bindings = vec![PanelKeyBindingWire {
            key: "Enter",
            action: "select",
            label: Some("open"),
            blur: true,
        }];
        if busy {
            bindings.push(PanelKeyBindingWire {
                key: "x",
                action: "interrupt",
                label: Some("stop"),
                blur: false,
            });
        }
        let label = relation_of_view(a, None)
            .map(|r| r.name)
            .unwrap_or_else(|| a.meta.name.clone());
        rows.push(PanelSlotRowWire {
            id: a.meta.id.clone(),
            label,
            active: busy,
            status_text: status_label(&a.status).to_string(),
            tone,
            spinner: busy,
            badges: Vec::new(),
            bindings,
        });
    }
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::to_vec(&json!({ "rows": rows })).map_err(|err| err.to_string())
}

async fn handle_panel_action(d: &Delivery) -> Result<Vec<u8>, String> {
    #[derive(Deserialize)]
    struct PanelActionReq {
        row_id: String,
        action: String,
    }
    let req: PanelActionReq =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let op = match req.action.as_str() {
        "select" => json!({ "op": "select", "agent_id": req.row_id }),
        "interrupt" => json!({ "op": "interrupt", "agent_id": req.row_id }),
        _ => return serde_json::to_vec(&json!({ "handled": false })).map_err(|e| e.to_string()),
    };
    let payload = serde_json::to_vec(&op).map_err(|err| err.to_string())?;
    let _ = bus::request(
        CLIENT_RPC.to_string(),
        payload,
        RequestOptions {
            node: bus::RequestNode::Local,
            allow_draining: false,
            target: Some(CLIENT_TARGET.to_string()),
            timeout_ms: None,
        },
    )
    .await?;
    serde_json::to_vec(&json!({ "handled": true })).map_err(|err| err.to_string())
}

fn handle_chrome(d: &Delivery) -> Result<Vec<u8>, String> {
    let raw = d.payload();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let req: AgentsContextReq = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let children = build_children_map(&req.agents, None);
    let mut items = Vec::new();
    if let Some(selected) = req.selected_agent_id.as_deref() {
        let descendants = collect_descendants(selected, &children);
        let busy = req
            .agents
            .iter()
            .filter(|a| descendants.contains(a.meta.id.as_str()) && status_is_busy(&a.status))
            .count();
        if busy > 0 {
            items.push(json!({ "slot": "status_secondary", "text": format!("{busy} 个子任务") }));
        }
    }
    if items.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::to_vec(&json!({ "items": items })).map_err(|err| err.to_string())
}

async fn tool_catalog(d: &Delivery) -> Result<Vec<u8>, String> {
    let request: ToolCatalogRequest =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let response = ToolCatalogResponse {
        specs: tools::specs(request.group.as_deref() == Some(SUBAGENT_GROUP)),
    };
    serde_json::to_vec(&response).map_err(|err| err.to_string())
}

async fn tool_execute(d: &Delivery) -> Result<Vec<u8>, String> {
    let request: ToolExecuteRequest =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let response: ToolExecuteResponse = tools::execute(&request).await?;
    serde_json::to_vec(&response).map_err(|err| err.to_string())
}

pub(crate) async fn watch_task(agent_id: &str, item_id: &str) {
    let already_finished = {
        let mut fin = FINISHED.lock().unwrap_or_else(|e| e.into_inner());
        fin.iter()
            .rposition(|(id, _)| id == item_id)
            .and_then(|pos| fin.remove(pos))
            .map(|(_, status)| status)
    };
    if let Some(status) = already_finished {
        post_finish(agent_id, &status).await;
        return;
    }
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add_watch(agent_id, item_id);
}

async fn on_agent_event(frame: &[u8]) {
    let Ok(event) = serde_json::from_slice::<AgentEvent>(frame) else {
        return;
    };
    match event {
        AgentEvent::StatusChanged(ev) => {
            if matches!(ev.status, Status::Answering | Status::Compacting) {
                return;
            }
            let Some(item_id) = ev.inbox_id else {
                return;
            };
            let due = STATE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take_watches(&ev.agent_id, &item_id);
            if due.is_empty() {
                let mut fin = FINISHED.lock().unwrap_or_else(|e| e.into_inner());
                if fin.len() >= FINISHED_CAP {
                    fin.pop_front();
                }
                fin.push_back((item_id, ev.status.clone()));
            }
            for agent_id in due {
                post_finish(&agent_id, &ev.status).await;
            }
        }
        AgentEvent::AgentDeleted(id) => {
            let extra_edges: Vec<(String, String)> = api::list()
                .await
                .unwrap_or_default()
                .into_iter()
                .filter_map(|v| {
                    let rel = relation_of_view(&v, None)?;
                    Some((v.meta.id, rel.parent_id))
                })
                .collect();
            let to_delete = STATE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .purge_subtree(&id, &extra_edges);
            for child_id in to_delete {
                let _ = api::delete(&child_id).await;
            }
        }
        _ => {}
    }
}

async fn post_finish(agent_id: &str, status: &Status) {
    let Ok(view) = api::view(agent_id).await else {
        return;
    };
    let Some(rel) = relation_of(&view) else {
        return;
    };
    let answer = if matches!(status, Status::Idle) {
        api::last_answer(agent_id).await
    } else {
        None
    };
    let line = tools::ended_line(status, answer.as_deref(), &rel.name);
    let mut extra = serde_json::Map::new();
    let source = format!("agent:{}", rel.name);
    extra.insert("source".into(), serde_json::Value::String(source.clone()));
    extra.insert("kind".into(), serde_json::Value::String("report".into()));
    let _ = api::post(
        &rel.parent_id,
        vec![
            ContentBlock::Info(format!("[source: {source}] [kind: report]")),
            ContentBlock::Text(line),
        ],
        extra,
        true,
    )
    .await;
}

const SUB_AGENTS_MAX: usize = 10;

fn push_recent(list: &mut Vec<String>, value: &str, max: usize) {
    if value.is_empty() {
        return;
    }
    list.retain(|held| held != value);
    list.push(value.to_string());
    if list.len() > max {
        list.remove(0);
    }
}

fn collect_subagent_facts(entries: &[Prompt]) -> (Vec<String>, usize) {
    let mut agents = Vec::new();
    let mut delegations = 0;
    for prompt in entries {
        let extra: Value = prompt
            .extra_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(Value::Null);
        if extra.get("kind").and_then(Value::as_str) == Some("compaction") {
            continue;
        }
        if let Some(source) = extra.get("source").and_then(Value::as_str)
            && let Some(name) = source.strip_prefix("agent:")
        {
            push_recent(&mut agents, name, SUB_AGENTS_MAX);
        }
        for block in &prompt.content {
            let ContentBlock::ToolCall(call) = block else {
                continue;
            };
            if call.name == "sub_agent" {
                let input: Value = serde_json::from_str(&call.input_json).unwrap_or(Value::Null);
                if let Some(name) = input.get("name").and_then(Value::as_str) {
                    push_recent(&mut agents, name, SUB_AGENTS_MAX);
                }
            }
            if call.name == "sub_agent" || call.name == "report" {
                delegations += 1;
            }
        }
    }
    (agents, delegations)
}

async fn compaction_facts(d: &Delivery) -> Result<Vec<u8>, String> {
    let request: CompactionFactsRequest =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let mut facts = Vec::new();
    let (agents, delegations) = collect_subagent_facts(&request.entries);
    if !agents.is_empty() {
        let quoted: Vec<String> = agents.iter().map(|a| format!("`{a}`")).collect();
        facts.push(format!("- **关联子 agent**：{}", quoted.join("、")));
    }
    if delegations > 0 {
        facts.push(format!("本次对话委派了 {delegations} 次子 agent 任务。"));
    }
    if facts.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::to_vec(&CompactionFactsResponse { facts }).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{Role, ToolCall};

    fn mk_view(id: &str, name: &str, group: Option<&str>, extra: Option<Value>) -> AgentView {
        use crate::ride::std_agent::api::AgentMeta;
        use crate::ride::std_agent::events::Spent;
        let zero = Spent {
            input_tokens: Some(0),
            output_tokens: Some(0),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
        };
        AgentView {
            meta: AgentMeta {
                id: id.into(),
                name: name.into(),
                model: None,
                effort: None,
                created_at: "2026-12-18T12:00:00Z".into(),
                group: group.map(str::to_string),
                description: None,
                avatar: None,
                extra_json: extra.map(|v| v.to_string()),
                cached_spent: zero,
                last_active_at: None,
            },
            status: Status::Idle,
            seen_at: "2026-12-18T12:00:00Z".into(),
            spent: zero,
            context: None,
            window: None,
            is_open: false,
        }
    }

    #[test]
    fn children_map_only_claims_subagent_group_under_main_roots() {
        let agents = vec![
            mk_view("root", "root", None, None),
            mk_view(
                "child",
                "agent-11111111",
                Some(SUBAGENT_GROUP),
                Some(json!({ "parent_id": "root", "subagent_name": "helper" })),
            ),
            mk_view(
                "other",
                "other",
                Some("custom-group"),
                Some(json!({ "parent_id": "root" })),
            ),
        ];
        let children = build_children_map(&agents, None);
        assert_eq!(
            children.get("root").map(Vec::as_slice),
            Some(&["child"][..])
        );
        assert!(!children.values().any(|v| v.contains(&"other")));
    }

    #[test]
    fn distinct_roots_can_each_own_a_subagent_with_the_same_alias() {
        let agents = vec![
            mk_view("root-a", "alpha", None, None),
            mk_view("root-b", "beta", None, None),
            mk_view(
                "agent-11111111",
                "agent-11111111",
                Some(SUBAGENT_GROUP),
                Some(json!({ "parent_id": "root-a", "subagent_name": "researcher" })),
            ),
            mk_view(
                "agent-22222222",
                "agent-22222222",
                Some(SUBAGENT_GROUP),
                Some(json!({ "parent_id": "root-b", "subagent_name": "researcher" })),
            ),
        ];

        let desc_a = api::descendants_of(&agents, "root-a");
        assert_eq!(desc_a.len(), 1);
        assert_eq!(desc_a[0].agent_id, "agent-11111111");
        assert_eq!(desc_a[0].name, "researcher");

        let desc_b = api::descendants_of(&agents, "root-b");
        assert_eq!(desc_b.len(), 1);
        assert_eq!(desc_b[0].agent_id, "agent-22222222");
        assert_eq!(desc_b[0].name, "researcher");
    }

    #[test]
    fn subagent_facts_are_extracted_and_deduplicated() {
        let entries = vec![
            Prompt {
                role: Role::User,
                content: vec![ContentBlock::Text("hi".into())],
                extra_json: Some(serde_json::json!({ "source": "agent:worker" }).to_string()),
            },
            Prompt {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolCall(ToolCall {
                    id: "c1".into(),
                    name: "sub_agent".into(),
                    input_json: serde_json::json!({ "name": "helper", "prompt": "x" }).to_string(),
                    display: None,
                })],
                extra_json: None,
            },
        ];
        let (agents, delegations) = collect_subagent_facts(&entries);
        assert_eq!(agents, vec!["worker", "helper"]);
        assert_eq!(delegations, 1);
    }
}
