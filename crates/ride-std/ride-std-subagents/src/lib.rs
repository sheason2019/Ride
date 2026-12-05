//! Pluggable multi-agent orchestration module (`sub_agent`, `sub_agents`,
//! `report`, `audit`).

mod api;
mod tools;

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_agent::events::{AgentEvent, Status};
use crate::ride::std_provider::types::{ContentBlock, Prompt};
use crate::ride::std_workspace::ext::{
    CompactionFactsRequest, CompactionFactsResponse, ToolCatalogRequest, ToolCatalogResponse,
    ToolExecuteRequest, ToolExecuteResponse,
};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

const FINISHED_CAP: usize = 64;

struct FinishWatch {
    agent_id: String,
    item_id: String,
    taken: bool,
}

static ACTIVE_ITEMS: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static FINISHED: LazyLock<Mutex<VecDeque<(String, Status)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));
static WATCHERS: LazyLock<Mutex<Vec<FinishWatch>>> = LazyLock::new(|| Mutex::new(Vec::new()));

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-subagents/subagents-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct SubagentsComponent;

impl exports::ride::kernel::ride_network_guest::Guest for SubagentsComponent {
    async fn handle(channel: String, ctx: &Context) -> Result<(), String> {
        match channel.as_str() {
            "ride-std::ext::tool-catalog" => tool_catalog(ctx).await,
            "ride-std::ext::tool-execute" => tool_execute(ctx).await,
            "ride-std::ext::compaction-facts" => compaction_facts(ctx).await,
            "ride-std::agent::event" => {
                let frame = ctx.get_value("request").unwrap_or_default();
                on_agent_event(&frame).await;
                Ok(())
            }
            other => Err(format!("ride-std-subagents does not listen on `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for SubagentsComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

export!(SubagentsComponent);

async fn tool_catalog(ctx: &Context) -> Result<(), String> {
    let request: ToolCatalogRequest =
        serde_json::from_slice(&ctx.get_value("request").unwrap_or_default())
            .map_err(|err| err.to_string())?;
    ctx.next().await?;
    let mut response: ToolCatalogResponse = match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|err| err.to_string())?,
        None => ToolCatalogResponse { specs: Vec::new() },
    };
    for spec in tools::specs(request.subagent) {
        if !response.specs.iter().any(|held| held.name == spec.name) {
            response.specs.push(spec);
        }
    }
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn tool_execute(ctx: &Context) -> Result<(), String> {
    let request: ToolExecuteRequest =
        serde_json::from_slice(&ctx.get_value("request").unwrap_or_default())
            .map_err(|err| err.to_string())?;
    if !tools::owns(&request.tool_name) {
        return ctx.next().await;
    }
    let response: ToolExecuteResponse = tools::execute(&request).await?;
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

pub(crate) async fn watch_task(agent_id: &str, item_id: &str) {
    let already_finished = {
        FINISHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .find(|(id, _)| id == item_id)
            .map(|(_, status)| status.clone())
    };
    if let Some(status) = already_finished {
        post_finish(agent_id, &status).await;
        return;
    }
    let taken = ACTIVE_ITEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .is_some_and(|active| active == item_id);
    WATCHERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(FinishWatch {
            agent_id: agent_id.to_string(),
            item_id: item_id.to_string(),
            taken,
        });
}

async fn on_agent_event(frame: &[u8]) {
    let Ok(event) = serde_json::from_slice::<AgentEvent>(frame) else {
        return;
    };
    match event {
        AgentEvent::UserPrompt(ev) => {
            if let Some(inbox_id) = ev.inbox_id {
                ACTIVE_ITEMS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(ev.agent_id.clone(), inbox_id.clone());
                let mut watchers = WATCHERS.lock().unwrap_or_else(|e| e.into_inner());
                for watch in watchers.iter_mut() {
                    if watch.agent_id == ev.agent_id && watch.item_id == inbox_id {
                        watch.taken = true;
                    }
                }
            }
        }
        AgentEvent::StatusChanged(ev) => {
            if matches!(ev.status, Status::Answering | Status::Compacting) {
                return;
            }
            if let Some(item) = ACTIVE_ITEMS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&ev.agent_id)
            {
                let mut fin = FINISHED.lock().unwrap_or_else(|e| e.into_inner());
                if fin.len() >= FINISHED_CAP {
                    fin.pop_front();
                }
                fin.push_back((item, ev.status.clone()));
            }
            let due = {
                let mut watchers = WATCHERS.lock().unwrap_or_else(|e| e.into_inner());
                let mut ready = Vec::new();
                watchers.retain(|w| {
                    if w.agent_id == ev.agent_id && w.taken {
                        ready.push(w.agent_id.clone());
                        false
                    } else {
                        true
                    }
                });
                ready
            };
            for agent_id in due {
                post_finish(&agent_id, &ev.status).await;
            }
        }
        AgentEvent::AgentDeleted(id) => {
            ACTIVE_ITEMS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            WATCHERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|w| w.agent_id != id);
        }
        _ => {}
    }
}

async fn post_finish(agent_id: &str, status: &Status) {
    let Ok(view) = api::view(agent_id).await else {
        return;
    };
    let Some(parent) = view.meta.parent_id.as_deref() else {
        return;
    };
    let answer = if matches!(status, Status::Idle) {
        api::last_answer(agent_id).await
    } else {
        None
    };
    let line = tools::ended_line(status, answer.as_deref(), &view.meta.name);
    let mut extra = serde_json::Map::new();
    extra.insert(
        "source".into(),
        serde_json::Value::String(format!("agent:{}", view.meta.name)),
    );
    extra.insert("kind".into(), serde_json::Value::String("report".into()));
    let _ = api::post(parent, vec![ContentBlock::Text(line)], extra, true).await;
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

async fn compaction_facts(ctx: &Context) -> Result<(), String> {
    let request: CompactionFactsRequest =
        serde_json::from_slice(&ctx.get_value("request").unwrap_or_default())
            .map_err(|err| err.to_string())?;
    ctx.next().await?;
    let mut response: CompactionFactsResponse = match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|err| err.to_string())?,
        None => CompactionFactsResponse { facts: Vec::new() },
    };
    let (agents, delegations) = collect_subagent_facts(&request.entries);
    if !agents.is_empty() {
        let quoted: Vec<String> = agents.iter().map(|a| format!("`{a}`")).collect();
        response
            .facts
            .push(format!("- **关联子 agent**：{}", quoted.join("、")));
    }
    if delegations > 0 {
        response
            .facts
            .push(format!("本次对话委派了 {delegations} 次子 agent 任务。"));
    }
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{Role, ToolCall};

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
