//! Complete Wasm client runtime (`ModuleTarget::Client`) executing inside
//! `ride-kernel` (Wasmtime 50).
//!
//! Hosts `DaemonClient`, Loro CRDT `Replica`s, `Cache`, `row::row` semantic
//! projection, `/slash` command resolution, and client-side tool dispatch
//! without any native linkage in TUI (`ride-ratatui`), GUI (`ride-flutter`),
//! or CLI (`ride-cli`).

//! Client gateway: `ride:kernel/client`, with no workspace dependency.

pub mod api_error;
pub mod cache;
pub mod daemon_client;
pub mod domains;
pub mod http;
pub mod replica;
pub mod session;
pub mod sse;

use crate::StdComponent;
use crate::ai::{ApiType, ContentBlock, Effort, ImageSource, Role};
use crate::client::api_error::ApiError;
use crate::client::daemon_client::DaemonClient;
use crate::client::replica::Replica;
use crate::exports::ride::kernel::client::{
    self as client_exports, AgentsSnapshot, ClientInit, ClientMeta, FixtureState, HistorySummary,
    MenuMatches, ModelsSnapshot, ScreenUpdate, SlashResolution, WatchEvent,
};
use crate::platform::paths::RidePaths;
use crate::platform::wire::Failure;
use crate::view::row;
use crate::view::slash::Menu;
use crate::view::slash::parse as slash;
use crate::view::status::{AgentInfo, ModelEntry, state_label, time_label};
use crate::workspace::store::model::prompts;
use crate::workspace::{
    Conversation, InboxEntry, InboxItem, Prompt, RideConfig, RideConfigPatch, State, Status,
    prompt_blocks,
};
use crate::{AgentView, AttachmentInput, BusError, ModelView, RowSlot, WithdrawnView, wit_stream};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, RwLock};

static CLIENT: LazyLock<RwLock<Option<DaemonClient>>> = LazyLock::new(|| RwLock::new(None));
static SELECTED_AGENT: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

static FIXTURES: LazyLock<Mutex<HashMap<u64, Replica>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_FIXTURE_ID: AtomicU64 = AtomicU64::new(1);

fn current_client() -> Result<DaemonClient, BusError> {
    CLIENT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| {
            BusError::new(
                "client_uninitialized",
                "client Wasm instance has not been initialized",
            )
        })
}

fn to_bus_error(f: Failure) -> BusError {
    BusError {
        code: f.code,
        message: f.message,
        status: f.status,
        detail: f.detail,
    }
}

fn from_api_err(err: ApiError) -> BusError {
    to_bus_error(err.failure())
}

fn invalid_err(msg: impl Into<String>) -> BusError {
    BusError::invalid(msg)
}

fn to_agent_view(info: &AgentInfo) -> AgentView {
    AgentView {
        id: info.record.id.clone(),
        name: info.record.name.clone(),
        model: info.record.model.clone(),
        effort: info.record.effort.clone(),
        description: info.description().map(str::to_string),
        parent_id: info.record.parent_id.clone(),
        state_label: info.state_label().to_string(),
        time_label: time_label(info.seen_at),
        status_label: info.status_label.clone(),
        busy: info.busy,
        interrupted: info.interrupted,
        failed: info.failed.clone(),
    }
}

fn to_model_view(entry: &ModelEntry) -> ModelView {
    ModelView {
        name: entry.name.clone(),
        provider: entry.provider.clone(),
        default_model: entry.default,
        context_length: entry.model.context_length,
    }
}

fn compute_slot(
    replica: &Replica,
    client: Option<&DaemonClient>,
    agent_id: &str,
    index: usize,
) -> Option<RowSlot> {
    let (record, total) = replica.row_at(index)?;
    let id = record.id.to_string();
    let is_row = !matches!(
        &record.prompt,
        Prompt::Provider(prompt) if prompt.role == Role::ToolResult
    );
    if !is_row {
        return Some(RowSlot {
            id,
            settled: record.state != State::Writing,
            row: None,
        });
    }
    let results = replica.results_at(index);
    let settled = record.state != State::Writing
        && results.iter().all(|r| r.ended_at.is_some())
        && row::record_calls(&record).len() <= results.len();
    let row = if let Some(client) = client {
        client.prompts.row_view(replica, agent_id, index)?
    } else {
        let answers = row::answers(results.iter());
        row::row(
            &record,
            &answers,
            index,
            total,
            &HashMap::new(),
            &HashMap::new(),
        )
    };
    Some(RowSlot {
        id,
        settled,
        row: Some(row),
    })
}

fn unpacked_withdrawn(item: InboxItem) -> WithdrawnView {
    let line = row::take_back_line(&item);
    let inbox_json = serde_json::to_string(&line).unwrap_or_else(|_| "null".into());
    let text = line.text;
    let mut images = Vec::new();
    let InboxItem::Prompt(content) = item;
    {
        for block in content {
            if let ContentBlock::Image {
                source: ImageSource::Base64 { media_type, data },
            } = block
            {
                images.push(AttachmentInput { media_type, data });
            }
        }
    }
    WithdrawnView {
        text,
        images,
        inbox_json,
    }
}

fn menu_kind_slug(kind: crate::MenuKind) -> &'static str {
    match kind {
        crate::MenuKind::Help => "help",
        crate::MenuKind::Reload => "reload",
        crate::MenuKind::Exit => "exit",
        crate::MenuKind::New => "new",
        crate::MenuKind::Models => "models",
        crate::MenuKind::Daemon => "daemon",
    }
}

pub fn meta() -> ClientMeta {
    ClientMeta {
        efforts: Effort::ALL.iter().map(|e| e.name().to_string()).collect(),
        api_types: ApiType::ALL.iter().map(|a| a.name().to_string()).collect(),
        default_api_type: ApiType::default().name().to_string(),
        menu_items: Menu::default().items,
        slash_count: slash::commands().len() as u64,
    }
}

pub fn menu_matching(input: String) -> MenuMatches {
    let menu = Menu::default();
    let items: Vec<_> = menu.matching(&input).into_iter().cloned().collect();
    MenuMatches {
        raw_json: serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()),
        items,
    }
}

pub fn resolve_slash(line: String, selected: u64) -> Option<SlashResolution> {
    let menu = Menu::default();
    menu.answer(&line, selected as usize).map(|ans| {
        let raw_json = serde_json::to_string(&json!({
            "name": ans.name,
            "args": ans.args,
            "line": ans.line,
            "kind": ans.kind.map(menu_kind_slug),
        }))
        .unwrap_or_default();
        SlashResolution {
            raw_json,
            answer: ans,
        }
    })
}

pub fn config_issues(raw_config: String) -> Result<String, BusError> {
    let config: RideConfig =
        serde_json::from_str(&raw_config).map_err(|e| invalid_err(format!("config: {e}")))?;
    serde_json::to_string(&config.issues()).map_err(|e| invalid_err(e.to_string()))
}

pub fn is_safe_relative(path: String) -> bool {
    crate::workspace::is_safe_relative(&path)
}

pub fn token_count(n: u64) -> String {
    crate::view::status::token_count(n)
}

pub fn content_path(bytes: Vec<u8>) -> String {
    crate::workspace::content_path(&bytes)
}

pub fn fixture_create(spec_json: String) -> Result<HistorySummary, BusError> {
    let req: FixtureCreateReq =
        serde_json::from_str(&spec_json).map_err(|e| invalid_err(e.to_string()))?;
    let conv = Conversation::from_records(&req.records).map_err(|e| e.to_string())?;
    if let Some(st) = &req.state {
        conv.set_state(st).map_err(|e| e.to_string())?;
    }
    for entry in &req.inbox {
        conv.inbox_append(entry).map_err(|e| e.to_string())?;
    }
    let replica = Replica::from_view(conv).map_err(|e| e.to_string())?;
    let doc_id = NEXT_FIXTURE_ID.fetch_add(1, Ordering::SeqCst);
    let st = replica.view().state();
    let summary = HistorySummary {
        agent_id: format!("fixture-{doc_id}"),
        doc_id,
        row_count: replica.row_len() as u64,
        state_label: st.as_ref().map(state_label).map(str::to_string),
        busy: st.as_ref().is_some_and(Status::is_busy),
        inbox: replica.inbox(),
        live_json: serde_json::to_string(&replica.live_data()).unwrap_or_default(),
    };
    FIXTURES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(doc_id, replica);
    Ok(summary)
}

pub fn fixture_set_state(doc_id: u64, state_json: String) -> Result<FixtureState, BusError> {
    let state: Status =
        serde_json::from_str(&state_json).map_err(|e| invalid_err(e.to_string()))?;
    let guard = FIXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let replica = guard.get(&doc_id).ok_or("unknown fixture")?;
    replica
        .view()
        .set_state(&state)
        .map_err(|e| e.to_string())?;
    let st = replica.view().state();
    Ok(FixtureState {
        state_label: st.as_ref().map(state_label).map(str::to_string),
        busy: st.as_ref().is_some_and(Status::is_busy),
    })
}

pub fn fixture_slot_at(doc_id: u64, index: u64) -> Option<RowSlot> {
    let replica = FIXTURES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&doc_id)
        .cloned()
        .ok_or("unknown fixture")
        .ok()?;
    compute_slot(&replica, None, "", index as usize)
}

pub async fn init(init: ClientInit) -> Result<String, BusError> {
    crate::platform::rt::refresh_host_env().await;
    let client = match init.mode.as_str() {
        "connect" => DaemonClient::connect(init.url).await,
        "files" => {
            let home = init
                .home
                .map(RidePaths::new)
                .unwrap_or_else(RidePaths::default);
            DaemonClient::with_files(home, init.url.unwrap_or_default())
        }
        "token" => DaemonClient::with_token(init.url.unwrap_or_default()),
        _ => DaemonClient::new(init.url.unwrap_or_default()),
    };
    let url = client.url().to_string();
    *CLIENT.write().unwrap_or_else(|e| e.into_inner()) = Some(client);
    Ok(url)
}

pub fn select(agent_id: String) -> Result<(), BusError> {
    *SELECTED_AGENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(agent_id.clone());
    current_client()?.select(&agent_id);
    Ok(())
}

pub fn unselect() -> Result<(), BusError> {
    *SELECTED_AGENT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    current_client()?.unselect();
    Ok(())
}

pub fn rescreen(agent_id: String) -> Result<(), BusError> {
    current_client()?.rescreen(&agent_id);
    Ok(())
}

pub fn refresh_pending(agent_id: String) -> Result<(), BusError> {
    current_client()?.refresh_pending(&agent_id);
    Ok(())
}

pub fn slot_at(agent_id: String, index: u64) -> Result<Option<RowSlot>, BusError> {
    let client = current_client()?;
    let selected = SELECTED_AGENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let agent_id = if agent_id.is_empty() {
        selected.clone().unwrap_or_default()
    } else {
        agent_id
    };
    let slot = {
        let history = client.history();
        let held = history.borrow();
        let replica = if selected.as_deref() == Some(agent_id.as_str()) {
            held.clone()
                .or_else(|| client.prompts.replica_of(&agent_id))
        } else {
            client
                .prompts
                .replica_of(&agent_id)
                .or_else(|| held.clone())
        };
        replica.and_then(|rep| compute_slot(&rep, Some(&client), &agent_id, index as usize))
    };
    Ok(slot)
}

pub fn media_size(context: String, path: String) -> Result<Option<(u32, u32)>, BusError> {
    Ok(current_client()?.prompts.held_size(&context, &path))
}

pub async fn media_path(context: String, path: String) -> Result<String, BusError> {
    let kept = current_client()?
        .media
        .path(&context, &path)
        .await
        .map_err(from_api_err)?;
    Ok(kept.to_string_lossy().into_owned())
}

pub async fn media_read(context: String, path: String) -> Result<Vec<u8>, BusError> {
    current_client()?
        .media
        .read(&context, &path)
        .await
        .map_err(from_api_err)
}

pub async fn export_agent(agent_id: String) -> Result<Vec<u8>, BusError> {
    current_client()?
        .agents
        .export(&agent_id)
        .await
        .map_err(from_api_err)
}

pub async fn import_bundle(bytes: Vec<u8>) -> Result<String, BusError> {
    let summary = current_client()?
        .bundles
        .import(bytes)
        .await
        .map_err(from_api_err)?;
    serde_json::to_string(&summary).map_err(|e| invalid_err(e.to_string()))
}

pub async fn prompts_apply(agent_id: String, update: String) -> Result<(), BusError> {
    current_client()?
        .prompts
        .apply_update(&agent_id, &update)
        .await
        .map(drop)
        .map_err(from_api_err)
}

pub async fn command(cmd_json: String) -> Result<String, BusError> {
    let cmd: Value = serde_json::from_str(&cmd_json).map_err(|e| invalid_err(e.to_string()))?;
    handle_command(cmd).await
}

pub fn watch() -> Result<wit_bindgen::StreamReader<Result<WatchEvent, BusError>>, BusError> {
    let client = current_client()?;
    let (mut writer, reader) = wit_stream::new::<Result<WatchEvent, BusError>>();
    let mut agents = client.agent_list();
    let mut models = client.models();
    let mut resources = client.resources();
    let mut errors = client.errors();
    let mut history = client.history();
    let mut screens = client.take_screens();

    crate::platform::rt::spawn(async move {
        let init_agents = agents.borrow_and_update().clone();
        if let Some(list) = init_agents
            && write_agents(&mut writer, &list).await.is_err()
        {
            return;
        }
        let init_models = models.borrow_and_update().clone();
        if let Some(list) = init_models
            && write_models(&mut writer, &list).await.is_err()
        {
            return;
        }

        loop {
            tokio::select! {
                Ok(()) = agents.changed() => {
                    let held = agents.borrow_and_update().clone();
                    if let Some(list) = held
                        && write_agents(&mut writer, &list).await.is_err()
                    {
                        break;
                    }
                }
                Ok(()) = models.changed() => {
                    let held = models.borrow_and_update().clone();
                    if let Some(list) = held
                        && write_models(&mut writer, &list).await.is_err()
                    {
                        break;
                    }
                }
                Ok(()) = resources.changed() => {
                    let held = *resources.borrow_and_update();
                    if let Some(snap) = held
                        && writer
                            .write_one(Ok(WatchEvent::Resources(snap)))
                            .await
                            .is_some()
                    {
                        break;
                    }
                }
                Ok(()) = errors.changed() => {
                    let err = errors.borrow_and_update().clone();
                    let view: Option<BusError> = err
                        .daemon()
                        .cloned()
                        .or(err.agent.clone())
                        .map(to_bus_error);
                    if writer
                        .write_one(Ok(WatchEvent::Errors(view)))
                        .await
                        .is_some()
                    {
                        break;
                    }
                }
                Ok(()) = history.changed() => {
                    let summary = current_history(history.borrow_and_update().as_ref());
                    if writer
                        .write_one(Ok(WatchEvent::History(summary)))
                        .await
                        .is_some()
                    {
                        break;
                    }
                }
                Some(part) = async {
                    match screens.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => futures::future::pending().await,
                    }
                } => {
                    let summary = current_history(history.borrow().as_ref());
                    if writer
                        .write_one(Ok(WatchEvent::Screen(ScreenUpdate {
                            part_json: serde_json::to_string(&part).unwrap_or_default(),
                            history: summary,
                        })))
                        .await
                        .is_some()
                    {
                        break;
                    }
                }
                else => break,
            }
        }
    });
    Ok(reader)
}

fn current_history(rep: Option<&Replica>) -> Option<HistorySummary> {
    rep.map(|rep| {
        let selected_id = SELECTED_AGENT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default();
        let st = rep.view().state();
        HistorySummary {
            agent_id: selected_id,
            doc_id: rep.view().doc_id(),
            row_count: rep.row_len() as u64,
            state_label: st.as_ref().map(state_label).map(str::to_string),
            busy: st.as_ref().is_some_and(Status::is_busy),
            inbox: rep.inbox(),
            live_json: serde_json::to_string(&rep.live_data()).unwrap_or_default(),
        }
    })
}

async fn write_agents(
    writer: &mut wit_bindgen::StreamWriter<Result<WatchEvent, BusError>>,
    list: &[AgentInfo],
) -> Result<(), ()> {
    let views: Vec<AgentView> = list.iter().map(to_agent_view).collect();
    let snapshot = AgentsSnapshot {
        views,
        raw_json: serde_json::to_string(&json!(list)).unwrap_or_else(|_| "[]".into()),
    };
    if writer
        .write_one(Ok(WatchEvent::Agents(snapshot)))
        .await
        .is_some()
    {
        Err(())
    } else {
        Ok(())
    }
}

async fn write_models(
    writer: &mut wit_bindgen::StreamWriter<Result<WatchEvent, BusError>>,
    list: &[ModelEntry],
) -> Result<(), ()> {
    let views: Vec<ModelView> = list.iter().map(to_model_view).collect();
    let snapshot = ModelsSnapshot {
        views,
        raw_json: serde_json::to_string(&json!(list)).unwrap_or_else(|_| "[]".into()),
    };
    if writer
        .write_one(Ok(WatchEvent::Models(snapshot)))
        .await
        .is_some()
    {
        Err(())
    } else {
        Ok(())
    }
}

pub fn watch_row(
    agent_id: String,
    index: u64,
) -> Result<wit_bindgen::StreamReader<bool>, BusError> {
    let client = current_client()?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let tx_row = tx.clone();
    let watched = client
        .prompts
        .watch_row(&agent_id, index as usize, move || {
            let _ = tx_row.send(());
        });
    let mut history = client.history();
    let (mut writer, reader) = wit_stream::new::<bool>();
    crate::platform::rt::spawn(async move {
        let _watched = watched;
        if writer.write_one(true).await.is_some() {
            return;
        }
        loop {
            tokio::select! {
                Some(()) = rx.recv() => {
                    while rx.try_recv().is_ok() {}
                    if writer.write_one(true).await.is_some() {
                        break;
                    }
                }
                res = history.changed() => {
                    if res.is_err() || writer.write_one(true).await.is_some() {
                        break;
                    }
                }
            }
        }
    });
    Ok(reader)
}

pub fn agents_stream() -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
    let client = current_client()?;
    let mut stream = client.agents.changes();
    let (mut writer, reader) = wit_stream::new::<Result<String, BusError>>();
    crate::platform::rt::spawn(async move {
        while let Some(item) = stream.next().await {
            let out = match item {
                Ok(change) => {
                    serde_json::to_string(&change).map_err(|err| invalid_err(err.to_string()))
                }
                Err(err) => Err(from_api_err(err)),
            };
            if writer.write_one(out).await.is_some() {
                break;
            }
        }
    });
    Ok(reader)
}

pub fn prompts_stream(
    agent_id: String,
) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
    let client = current_client()?;
    let mut stream = client.prompts.events(&agent_id);
    let (mut writer, reader) = wit_stream::new::<Result<String, BusError>>();
    crate::platform::rt::spawn(async move {
        while let Some(item) = stream.next().await {
            let out = match item {
                Ok(frame) => {
                    serde_json::to_string(&frame).map_err(|err| invalid_err(err.to_string()))
                }
                Err(err) => Err(from_api_err(err)),
            };
            if writer.write_one(out).await.is_some() {
                break;
            }
        }
    });
    Ok(reader)
}

async fn handle_command(command: Value) -> Result<String, BusError> {
    let client = current_client()?;
    let kind = command["type"].as_str().unwrap_or_default();
    match kind {
        "chat" => {
            let id = req_str(&command, "agent_id")?;
            let content = parse_prompt_content(&command)?;
            client
                .prompts
                .chat(id, &content)
                .await
                .map_err(from_api_err)?;
            Ok("{}".into())
        }
        "chat_blocks" => {
            let id = req_str(&command, "agent_id")?;
            let content: Vec<ContentBlock> = serde_json::from_value(command["content"].clone())
                .map_err(|e| invalid_err(e.to_string()))?;
            client
                .prompts
                .chat(id, &content)
                .await
                .map_err(from_api_err)?;
            Ok("{}".into())
        }
        "slash" => {
            let id = req_str(&command, "agent_id")?;
            let line = req_str(&command, "line")?;
            if let Some((name, args)) = slash::parse(line) {
                let first = slash::first_arg(args);
                match name.as_str() {
                    "compact" => client.prompts.compact(id).await.map_err(from_api_err)?,
                    "models" => {
                        if let Some(model) = first {
                            client
                                .prompts
                                .set_model(id, model)
                                .await
                                .map_err(from_api_err)?;
                        }
                    }
                    "effort" => {
                        let effort = match first {
                            Some("default") | None => None,
                            other => other,
                        };
                        client
                            .prompts
                            .set_effort(id, effort)
                            .await
                            .map_err(from_api_err)?;
                    }
                    "new" => {
                        client
                            .agents
                            .create(first.unwrap_or("agent"), None, None)
                            .await
                            .map_err(from_api_err)?;
                    }
                    _ => {}
                }
            }
            Ok("{}".into())
        }
        "interrupt" => {
            let id = req_str(&command, "agent_id")?;
            client.prompts.interrupt(id).await.map_err(from_api_err)?;
            Ok("{}".into())
        }
        "compact" => {
            let id = req_str(&command, "agent_id")?;
            client.prompts.compact(id).await.map_err(from_api_err)?;
            Ok("{}".into())
        }
        "withdraw" => {
            let id = req_str(&command, "agent_id")?;
            let item = client.prompts.withdraw(id).await.map_err(from_api_err)?;
            client.refresh_pending(id);
            let withdrawn = item
                .map(|it| serde_json::to_value(row::take_back_line(&it)).unwrap_or(Value::Null));
            Ok(json!({ "withdrawn": withdrawn }).to_string())
        }
        "withdraw_draft" => {
            let id = req_str(&command, "agent_id")?;
            let item = client.prompts.withdraw(id).await.map_err(from_api_err)?;
            client.refresh_pending(id);
            let view = item.map(unpacked_withdrawn);
            serde_json::to_string(&view).map_err(|e| invalid_err(e.to_string()))
        }
        "start_agent" => {
            let name = command["name"].as_str().unwrap_or_default();
            let model = command["model"].as_str();
            let effort = command["effort"].as_str();
            let content = parse_prompt_content(&command)?;
            let info = client
                .start_agent(name, model, effort, content)
                .await
                .map_err(from_api_err)?;
            Ok(json!({
                "id": info.record.id,
                "view": to_agent_view(&info),
                "raw": info,
            })
            .to_string())
        }
        "create_agent" => {
            let name = command["name"].as_str().unwrap_or_default();
            let model = command["model"].as_str();
            let effort = command["effort"].as_str();
            let info = client
                .agents
                .create(name, model, effort)
                .await
                .map_err(from_api_err)?;
            Ok(json!({ "view": to_agent_view(&info), "raw": info }).to_string())
        }
        "get_agent" => {
            let id = req_str(&command, "id")?;
            let info = client.agents.get(id).await.map_err(from_api_err)?;
            Ok(json!({ "view": to_agent_view(&info), "raw": info }).to_string())
        }
        "delete_agent" => {
            let id = req_str(&command, "id")?;
            let deleted = client.agents.delete(id).await.map_err(from_api_err)?;
            Ok(serde_json::to_string(&deleted).unwrap_or_else(|_| "[]".into()))
        }
        "self" => {
            let id = req_str(&command, "id")?;
            let state = client.agents.self_state(id).await.map_err(from_api_err)?;
            Ok(json!({ "self": state }).to_string())
        }
        "config" => {
            let config = client.agents.config().await.map_err(from_api_err)?;
            Ok(json!({ "config": config }).to_string())
        }
        "export_settings" => {
            let text = client
                .agents
                .export_settings()
                .await
                .map_err(from_api_err)?;
            Ok(json!({ "settings": text }).to_string())
        }
        "import_settings" => {
            let raw = command["text"].as_str().unwrap_or_default();
            let models = client
                .agents
                .import_settings(raw)
                .await
                .map_err(from_api_err)?;
            let views: Vec<ModelView> = models.iter().map(to_model_view).collect();
            Ok(json!({ "models": models, "views": views }).to_string())
        }
        "replace_config" => {
            let cfg: RideConfig = serde_json::from_value(command["config"].clone())
                .map_err(|e| invalid_err(e.to_string()))?;
            let models = client
                .agents
                .replace_config(&cfg)
                .await
                .map_err(from_api_err)?;
            let views: Vec<ModelView> = models.iter().map(to_model_view).collect();
            Ok(json!({ "models": models, "views": views }).to_string())
        }
        "save_config" => {
            let patch: RideConfigPatch = serde_json::from_value(command["config"].clone())
                .map_err(|e| invalid_err(e.to_string()))?;
            let models = client
                .agents
                .save_config(&patch)
                .await
                .map_err(from_api_err)?;
            let views: Vec<ModelView> = models.iter().map(to_model_view).collect();
            Ok(json!({ "models": models, "views": views }).to_string())
        }
        "reload" => {
            let models = client.agents.reload().await.map_err(from_api_err)?;
            let views: Vec<ModelView> = models.iter().map(to_model_view).collect();
            let summary = ModelEntry::summary(&models);
            Ok(json!({ "models": models, "views": views, "summary": summary }).to_string())
        }
        "set_model" => {
            let id = req_str(&command, "agent_id")?;
            let model = req_str(&command, "model")?;
            client
                .prompts
                .set_model(id, model)
                .await
                .map_err(from_api_err)?;
            Ok("{}".into())
        }
        "set_effort" => {
            let id = req_str(&command, "agent_id")?;
            let effort = command["effort"].as_str();
            client
                .prompts
                .set_effort(id, effort)
                .await
                .map_err(from_api_err)?;
            Ok("{}".into())
        }
        "inspect_doc" => {
            let id = req_str(&command, "agent_id")?;
            let Some(view) = client.prompts.view_of(id) else {
                return Ok(json!({ "exists": false }).to_string());
            };
            let st = view.state();
            let inbox_lines = client.prompts.inbox_lines(id);
            let inbox_entries: Vec<Value> = view
                .inbox()
                .into_iter()
                .map(|entry| {
                    let line = row::inbox_line(&entry);
                    json!({
                        "id": entry.id.to_string(),
                        "taken": entry.taken.is_some(),
                        "text": line.text,
                    })
                })
                .collect();
            let entries = view.entries();
            Ok(json!({
                "exists": true,
                "row_count": view.row_count(),
                "state_label": st.as_ref().map(state_label),
                "busy": st.as_ref().is_some_and(Status::is_busy),
                "inbox_count": view.inbox_count(),
                "inbox_lines": inbox_lines,
                "inbox_entries": inbox_entries,
                "entries": entries,
            })
            .to_string())
        }
        other => Err(invalid_err(format!("unknown command {other}"))),
    }
}

fn req_str<'a>(val: &'a Value, key: &str) -> Result<&'a str, BusError> {
    val[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid_err(format!("`{key}` is needed")))
}

fn parse_prompt_content(command: &Value) -> Result<Vec<ContentBlock>, BusError> {
    let text = command["text"].as_str().unwrap_or_default();
    let mut images = Vec::new();
    for image in command["attachments"].as_array().into_iter().flatten() {
        let media_type = req_str(image, "media_type")?;
        let data = req_str(image, "data")?;
        images.push((media_type.to_string(), data.to_string()));
    }
    Ok(prompt_blocks(text, &images))
}

// ---- Fixture support for pure Wasm-backed UI unit tests ----

#[derive(Deserialize)]
struct FixtureCreateReq {
    #[serde(default)]
    records: Vec<prompts::Model>,
    #[serde(default)]
    state: Option<Status>,
    #[serde(default)]
    inbox: Vec<InboxEntry>,
}

impl client_exports::Guest for StdComponent {
    async fn meta() -> crate::exports::ride::kernel::client::ClientMeta {
        crate::client::meta()
    }

    async fn menu_matching(input: String) -> crate::exports::ride::kernel::client::MenuMatches {
        crate::client::menu_matching(input)
    }

    async fn resolve_slash(
        line: String,
        selected: u64,
    ) -> Option<crate::exports::ride::kernel::client::SlashResolution> {
        crate::client::resolve_slash(line, selected)
    }

    async fn config_issues(raw_config: String) -> Result<String, BusError> {
        crate::client::config_issues(raw_config)
    }

    async fn is_safe_relative(path: String) -> bool {
        crate::client::is_safe_relative(path)
    }

    async fn token_count(n: u64) -> String {
        crate::client::token_count(n)
    }

    async fn content_path(bytes: Vec<u8>) -> String {
        crate::client::content_path(bytes)
    }

    async fn fixture_create(
        spec_json: String,
    ) -> Result<crate::exports::ride::kernel::client::HistorySummary, BusError> {
        crate::client::fixture_create(spec_json)
    }

    async fn fixture_set_state(
        doc_id: u64,
        state_json: String,
    ) -> Result<crate::exports::ride::kernel::client::FixtureState, BusError> {
        crate::client::fixture_set_state(doc_id, state_json)
    }

    async fn fixture_slot_at(
        doc_id: u64,
        index: u64,
    ) -> Option<crate::exports::ride::kernel::client::RowSlot> {
        crate::client::fixture_slot_at(doc_id, index)
    }

    async fn init(
        cfg: crate::exports::ride::kernel::client::ClientInit,
    ) -> Result<String, BusError> {
        crate::client::init(cfg).await
    }

    async fn select(agent_id: String) -> Result<(), BusError> {
        crate::client::select(agent_id)
    }

    async fn unselect() -> Result<(), BusError> {
        crate::client::unselect()
    }

    async fn rescreen(agent_id: String) -> Result<(), BusError> {
        crate::client::rescreen(agent_id)
    }

    async fn refresh_pending(agent_id: String) -> Result<(), BusError> {
        crate::client::refresh_pending(agent_id)
    }

    async fn slot_at(
        agent_id: String,
        index: u64,
    ) -> Result<Option<crate::exports::ride::kernel::client::RowSlot>, BusError> {
        crate::client::slot_at(agent_id, index)
    }

    async fn media_size(context: String, path: String) -> Result<Option<(u32, u32)>, BusError> {
        crate::client::media_size(context, path)
    }

    async fn media_path(context: String, path: String) -> Result<String, BusError> {
        crate::client::media_path(context, path).await
    }

    async fn media_read(context: String, path: String) -> Result<Vec<u8>, BusError> {
        crate::client::media_read(context, path).await
    }

    async fn export_agent(agent_id: String) -> Result<Vec<u8>, BusError> {
        crate::client::export_agent(agent_id).await
    }

    async fn import_bundle(bytes: Vec<u8>) -> Result<String, BusError> {
        crate::client::import_bundle(bytes).await
    }

    async fn prompts_apply(agent_id: String, update: String) -> Result<(), BusError> {
        crate::client::prompts_apply(agent_id, update).await
    }

    async fn command(cmd_json: String) -> Result<String, BusError> {
        crate::client::command(cmd_json).await
    }

    async fn watch() -> Result<
        wit_bindgen::StreamReader<
            Result<crate::exports::ride::kernel::client::WatchEvent, BusError>,
        >,
        BusError,
    > {
        crate::client::watch()
    }

    async fn watch_row(
        agent_id: String,
        index: u64,
    ) -> Result<wit_bindgen::StreamReader<bool>, BusError> {
        crate::client::watch_row(agent_id, index)
    }

    async fn agents_stream() -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError>
    {
        crate::client::agents_stream()
    }

    async fn prompts_stream(
        agent_id: String,
    ) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
        crate::client::prompts_stream(agent_id)
    }
}
