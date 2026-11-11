//! Complete Wasm client runtime (`ModuleTarget::Client`) executing inside
//! `ride-kernel` (Wasmtime 50).
//!
//! Hosts `DaemonClient`, Loro CRDT `Replica`s, `Cache`, `view::row` semantic
//! projection, `/slash` command resolution, and client-side tool dispatch
//! without any native linkage in TUI (`ride-ratatui`), GUI (`ride-flutter`),
//! or CLI (`ride-cli`).

use crate::ai::{ApiType, ContentBlock, Effort, ImageSource, Role};
use crate::daemon::agents::{AgentInfo, ModelEntry, state_label, time_label, token_count};
use crate::daemon::commands::Menu;
use crate::daemon::credential::{self, TokenIssuer};
use crate::daemon::http::{ApiError, Failure};
use crate::daemon::narrators::NarratorInfo;
use crate::daemon::prompts::Replica;
use crate::daemon::{DaemonClient, RidePaths, view};
use crate::runtime::store::model::prompts;
use crate::runtime::{
    ControlAction, Conversation, InboxEntry, InboxItem, LogFilter, LogKind, LogScope, Prompt,
    RideConfig, RideConfigPatch, State, Status, content_path, is_safe_relative, prompt_blocks,
    slash,
};
use crate::{
    AgentView, AttachmentInput, BusError, InboxLine, ModelView, ModulePhase, ModuleTarget,
    NarratorView, RowSlot, WithdrawnView,
};
use crate::{Frame, ModuleManifest, wit_stream};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, RwLock};
use std::time::Duration;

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

pub fn build_manifest() -> ModuleManifest {
    ModuleManifest {
        name: "ride-std-client".into(),
        version: "0.1.0".into(),
        target: ModuleTarget::Client,
        phase: ModulePhase::Core,
        routes: vec![
            "__ride_pump".into(),
            "client.meta".into(),
            "client.menu_matching".into(),
            "client.resolve_slash".into(),
            "client.config_issues".into(),
            "client.log_kinds".into(),
            "client.is_safe_relative".into(),
            "client.token_count".into(),
            "client.content_path".into(),
            "client.probe".into(),
            "client.login".into(),
            "client.stored_token".into(),
            "client.remember_token".into(),
            "client.token_new".into(),
            "client.token_issue".into(),
            "client.fixture.create".into(),
            "client.fixture.set_state".into(),
            "client.fixture.slot_at".into(),
            "client.init".into(),
            "client.select".into(),
            "client.unselect".into(),
            "client.rescreen".into(),
            "client.refresh_pending".into(),
            "client.slot_at".into(),
            "client.media_size".into(),
            "client.media_path".into(),
            "client.media_read".into(),
            "client.export_story".into(),
            "client.export_agent".into(),
            "client.import_bundle".into(),
            "client.link_send".into(),
            "client.prompts_apply".into(),
            "client.command".into(),
            "client.watch".into(),
            "client.watch_row".into(),
            "client.agents_stream".into(),
            "client.prompts_stream".into(),
        ],
        provides: Vec::new(),
        subscribes: Vec::new(),
    }
}

#[derive(Deserialize)]
struct ClientInit {
    mode: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    home: Option<String>,
    #[serde(default)]
    token: Option<String>,
}

#[derive(Serialize)]
struct HistorySummary {
    agent_id: String,
    doc_id: u64,
    row_count: usize,
    state_label: Option<String>,
    busy: bool,
    inbox: Vec<InboxLine>,
    live_json: String,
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

fn to_narrator_view(info: &NarratorInfo) -> NarratorView {
    NarratorView {
        id: info.record.id.clone(),
        name: info.record.name.clone(),
        story_id: info.record.story_id.clone(),
        model: info.record.model.clone(),
        description: info.description().map(str::to_string),
        state_label: info.state_label().to_string(),
        status_label: info.status_label.clone(),
        busy: info.busy,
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
        && view::record_calls(&record).len() <= results.len();
    let row = if let Some(client) = client {
        let narrators = client.narrator_list();
        let held_narrators = narrators.borrow();
        let avatars =
            view::conversation_avatars(agent_id, held_narrators.as_deref()).unwrap_or_default();
        client
            .prompts
            .row_view(replica, agent_id, index, &avatars)?
    } else {
        let answers = view::answers(results.iter());
        view::row(
            &record,
            &answers,
            index,
            total,
            &HashMap::new(),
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
    let line = view::take_back_line(&item);
    let inbox_json = serde_json::to_string(&line).unwrap_or_else(|_| "null".into());
    let text = line.text;
    let mut images = Vec::new();
    if let InboxItem::Prompt(content) = item {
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

pub async fn handle_call(target: String, input: Frame) -> Result<Frame, BusError> {
    match target.as_str() {
        "__ride_pump" => {
            crate::rt::pump_forever().await;
            Ok(Frame::empty())
        }
        "client.meta" => {
            let efforts: Vec<&'static str> = Effort::ALL.iter().map(|e| e.name()).collect();
            let api_types: Vec<&'static str> = ApiType::ALL.iter().map(|a| a.name()).collect();
            let menu = Menu::default();
            let slash_count = slash::commands().len();
            let items: Vec<Value> = menu
                .items
                .iter()
                .map(|it| {
                    json!({
                        "name": it.name,
                        "usage": it.usage,
                        "description": it.description,
                        "kind": format!("{:?}", it.kind),
                    })
                })
                .collect();
            Frame::json(
                "client.meta",
                &json!({
                    "efforts": efforts,
                    "api_types": api_types,
                    "default_api_type": ApiType::default().name(),
                    "menu_items": items,
                    "slash_count": slash_count,
                }),
            )
        }
        "client.menu_matching" => {
            let menu = Menu::default();
            let items: Vec<_> = menu.matching(&input.head).into_iter().cloned().collect();
            let raw_json = serde_json::to_string(&items).unwrap_or_else(|_| "[]".into());
            let host_items: Vec<Value> = items
                .iter()
                .map(|it| {
                    json!({
                        "name": it.name,
                        "usage": it.usage,
                        "description": it.description,
                        "kind": format!("{:?}", it.kind),
                    })
                })
                .collect();
            Frame::json(
                "client.menu_matching",
                &json!({
                    "raw_json": raw_json,
                    "items": host_items,
                }),
            )
        }
        "client.resolve_slash" => {
            #[derive(Deserialize)]
            struct Req {
                line: String,
                selected: usize,
            }
            let req: Req = input.decode()?;
            let menu = Menu::default();
            let resolved = menu.answer(&req.line, req.selected).map(|ans| {
                let raw_json = serde_json::to_string(&ans).unwrap_or_default();
                let host_ans = json!({
                    "name": ans.name,
                    "args": ans.args,
                    "line": ans.line,
                    "kind": ans.kind.map(|k| format!("{k:?}")),
                });
                json!({
                    "raw_json": raw_json,
                    "answer": host_ans,
                })
            });
            Frame::json("client.resolve_slash", &resolved)
        }
        "client.config_issues" => {
            let raw = String::from_utf8(input.body).map_err(|e| invalid_err(e.to_string()))?;
            let config: RideConfig =
                serde_json::from_str(&raw).map_err(|e| invalid_err(format!("config: {e}")))?;
            let issues =
                serde_json::to_string(&config.issues()).map_err(|e| invalid_err(e.to_string()))?;
            Ok(Frame::new("client.config_issues", issues.into_bytes()))
        }
        "client.log_kinds" => {
            let kinds = LogScope::kinds_for(&input.head)
                .ok_or_else(|| invalid_err(format!("unknown log scope `{}`", input.head)))?;
            let list: Vec<&'static str> = kinds.into_iter().map(|k| k.as_str()).collect();
            Frame::json("client.log_kinds", &list)
        }
        "client.is_safe_relative" => Ok(Frame::new(
            if is_safe_relative(&input.head) {
                "true"
            } else {
                "false"
            },
            Vec::new(),
        )),
        "client.token_count" => {
            let n: u64 = input.head.parse().unwrap_or(0);
            Ok(Frame::new(
                "client.token_count",
                token_count(n).into_bytes(),
            ))
        }
        "client.content_path" => Ok(Frame::new(
            "client.content_path",
            content_path(&input.body).into_bytes(),
        )),
        "client.probe" => {
            #[derive(Deserialize)]
            struct Req {
                url: String,
                token: Option<String>,
            }
            crate::rt::refresh_host_env().await;
            let req: Req = input.decode()?;
            DaemonClient::probe(&req.url, req.token.as_deref())
                .await
                .map_err(from_api_err)?;
            Ok(Frame::empty())
        }
        "client.login" => {
            #[derive(Deserialize)]
            struct Req {
                url: String,
                secret: String,
            }
            let req: Req = input.decode()?;
            let token = DaemonClient::login(&req.url, &req.secret)
                .await
                .map_err(from_api_err)?;
            Ok(Frame::new("client.login", token.into_bytes()))
        }
        "client.stored_token" => {
            #[derive(Deserialize)]
            struct Req {
                home: String,
                url: String,
            }
            let req: Req = input.decode()?;
            let tok = credential::stored_token(std::path::Path::new(&req.home), &req.url);
            Frame::json("client.stored_token", &tok)
        }
        "client.remember_token" => {
            #[derive(Deserialize)]
            struct Req {
                home: String,
                url: String,
                token: String,
            }
            let req: Req = input.decode()?;
            credential::remember_token(std::path::Path::new(&req.home), &req.url, &req.token)
                .map_err(|e| e.to_string())?;
            Ok(Frame::empty())
        }
        "client.token_new" => {
            let paths = RidePaths::new(&input.head);
            TokenIssuer::new(&paths.jwt_key()).map_err(|e| e.to_string())?;
            Ok(Frame::empty())
        }
        "client.token_issue" => {
            #[derive(Deserialize)]
            struct Req {
                home: String,
                ttl_secs: u64,
            }
            let req: Req = input.decode()?;
            let paths = RidePaths::new(&req.home);
            let token = TokenIssuer::load(&paths.jwt_key())
                .map_err(|e| e.to_string())?
                .issue_access(Duration::from_secs(req.ttl_secs))
                .map_err(|e| e.to_string())?;
            Ok(Frame::new("client.token_issue", token.into_bytes()))
        }
        "client.fixture.create" => handle_fixture_create(input),
        "client.fixture.set_state" => handle_fixture_set_state(input),
        "client.fixture.slot_at" => handle_fixture_slot_at(input),
        "client.init" => {
            crate::rt::refresh_host_env().await;
            let init: ClientInit = input.decode()?;
            let client = match init.mode.as_str() {
                "connect" => DaemonClient::connect(init.url).await,
                "files" => {
                    let home = init
                        .home
                        .map(RidePaths::new)
                        .unwrap_or_else(RidePaths::default);
                    DaemonClient::with_files(home, init.url.unwrap_or_default())
                }
                "token" => DaemonClient::with_token(
                    init.url.unwrap_or_default(),
                    init.token.unwrap_or_default(),
                ),
                _ => DaemonClient::new(init.url.unwrap_or_default()),
            };
            let url = client.url().to_string();
            *CLIENT.write().unwrap_or_else(|e| e.into_inner()) = Some(client);
            Frame::json("client.init", &json!({ "url": url }))
        }
        "client.select" => {
            *SELECTED_AGENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(input.head.clone());
            current_client()?.select(&input.head);
            Ok(Frame::empty())
        }
        "client.unselect" => {
            *SELECTED_AGENT.lock().unwrap_or_else(|e| e.into_inner()) = None;
            current_client()?.unselect();
            Ok(Frame::empty())
        }
        "client.rescreen" => {
            current_client()?.rescreen(&input.head);
            Ok(Frame::empty())
        }
        "client.refresh_pending" => {
            current_client()?.refresh_pending(&input.head);
            Ok(Frame::empty())
        }
        "client.slot_at" => {
            #[derive(Deserialize)]
            struct Req {
                agent_id: String,
                index: usize,
            }
            let req: Req = input.decode()?;
            let client = current_client()?;
            let selected = SELECTED_AGENT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let agent_id = if req.agent_id.is_empty() {
                selected.clone().unwrap_or_default()
            } else {
                req.agent_id.clone()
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
                replica.and_then(|rep| compute_slot(&rep, Some(&client), &agent_id, req.index))
            };
            Frame::json("client.slot_at", &slot)
        }
        "client.media_size" => {
            #[derive(Deserialize)]
            struct Req {
                context: String,
                path: String,
            }
            let req: Req = input.decode()?;
            let size = current_client()?.prompts.held_size(&req.context, &req.path);
            Frame::json("client.media_size", &size)
        }
        "client.media_path" => {
            #[derive(Deserialize)]
            struct Req {
                context: String,
                path: String,
            }
            let req: Req = input.decode()?;
            let kept = current_client()?
                .media
                .path(&req.context, &req.path)
                .await
                .map_err(from_api_err)?;
            Ok(Frame::new(
                "client.media_path",
                kept.to_string_lossy().into_owned().into_bytes(),
            ))
        }
        "client.media_read" => {
            #[derive(Deserialize)]
            struct Req {
                context: String,
                path: String,
            }
            let req: Req = input.decode()?;
            let bytes = current_client()?
                .media
                .read(&req.context, &req.path)
                .await
                .map_err(from_api_err)?;
            Ok(Frame::new("client.media_read", bytes))
        }
        "client.export_story" => {
            let bytes = current_client()?
                .stories
                .export(&input.head)
                .await
                .map_err(from_api_err)?;
            Ok(Frame::new("client.export_story", bytes))
        }
        "client.export_agent" => {
            let bytes = current_client()?
                .agents
                .export(&input.head)
                .await
                .map_err(from_api_err)?;
            Ok(Frame::new("client.export_agent", bytes))
        }
        "client.import_bundle" => {
            let summary = current_client()?
                .bundles
                .import(input.body)
                .await
                .map_err(from_api_err)?;
            let text = serde_json::to_string(&summary).map_err(|e| invalid_err(e.to_string()))?;
            Ok(Frame::new("client.import_bundle", text.into_bytes()))
        }
        "client.link_send" => {
            current_client()?.link_send(input)?;
            Ok(Frame::empty())
        }
        "client.prompts_apply" => {
            #[derive(Deserialize)]
            struct Req {
                agent_id: String,
                update: String,
            }
            let req: Req = input.decode()?;
            current_client()?
                .prompts
                .apply_update(&req.agent_id, &req.update)
                .await
                .map_err(from_api_err)?;
            Ok(Frame::empty())
        }
        "client.command" => {
            let cmd: Value =
                serde_json::from_slice(&input.body).map_err(|e| invalid_err(e.to_string()))?;
            let out = handle_command(cmd).await?;
            Ok(Frame::new("client.command", out.into_bytes()))
        }
        other => Err(BusError::not_found(format!(
            "unknown ride-std-client service `{other}`"
        ))),
    }
}

pub async fn handle_open(
    target: String,
    input: Frame,
) -> Result<wit_bindgen::StreamReader<Result<Frame, BusError>>, BusError> {
    match target.as_str() {
        "client.watch" => open_client_watch(),
        "client.watch_row" => open_watch_row(input),
        "client.agents_stream" => open_agents_stream(),
        "client.prompts_stream" => open_prompts_stream(input.head),
        other => Err(BusError::not_found(format!(
            "unknown ride-std-client stream `{other}`"
        ))),
    }
}

fn open_client_watch() -> Result<wit_bindgen::StreamReader<Result<Frame, BusError>>, BusError> {
    let client = current_client()?;
    let (mut writer, reader) = wit_stream::new::<Result<Frame, BusError>>();
    let mut agents = client.agent_list();
    let mut stories = client.story_list();
    let mut narrators = client.narrator_list();
    let mut models = client.models();
    let mut resources = client.resources();
    let mut errors = client.errors();
    let mut history = client.history();
    let mut screens = client.take_screens();
    let mut link_rx = client.link_subscribe();

    crate::rt::spawn(async move {
        let init_agents = agents.borrow_and_update().clone();
        if let Some(list) = init_agents
            && write_agents(&mut writer, &list).await.is_err()
        {
            return;
        }
        let init_stories = stories.borrow_and_update().clone();
        if let Some(list) = init_stories
            && write_json(&mut writer, "stories", &list).await.is_err()
        {
            return;
        }
        let init_narrators = narrators.borrow_and_update().clone();
        if let Some(list) = init_narrators
            && write_narrators(&mut writer, &list).await.is_err()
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
                Ok(()) = stories.changed() => {
                    let held = stories.borrow_and_update().clone();
                    if let Some(list) = held
                        && write_json(&mut writer, "stories", &list).await.is_err()
                    {
                        break;
                    }
                }
                Ok(()) = narrators.changed() => {
                    let held = narrators.borrow_and_update().clone();
                    if let Some(list) = held
                        && write_narrators(&mut writer, &list).await.is_err()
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
                        && write_json(&mut writer, "resources", &snap).await.is_err()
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
                    if write_json(&mut writer, "errors", &view).await.is_err() {
                        break;
                    }
                }
                Ok(()) = history.changed() => {
                    let selected_id = SELECTED_AGENT
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .unwrap_or_default();
                    let summary = history.borrow_and_update().as_ref().map(|rep| {
                        let st = rep.view().state();
                        HistorySummary {
                            agent_id: selected_id,
                            doc_id: rep.view().doc_id(),
                            row_count: rep.row_len(),
                            state_label: st.as_ref().map(state_label).map(str::to_string),
                            busy: st.as_ref().is_some_and(Status::is_busy),
                            inbox: rep.inbox(),
                            live_json: serde_json::to_string(&rep.live_data()).unwrap_or_default(),
                        }
                    });
                    if write_json(&mut writer, "history", &summary).await.is_err() {
                        break;
                    }
                }
                Some(part) = async {
                    match screens.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => futures::future::pending().await,
                    }
                } => {
                    let selected_id = SELECTED_AGENT
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .unwrap_or_default();
                    let summary = history.borrow().as_ref().map(|rep| {
                        let st = rep.view().state();
                        HistorySummary {
                            agent_id: selected_id,
                            doc_id: rep.view().doc_id(),
                            row_count: rep.row_len(),
                            state_label: st.as_ref().map(state_label).map(str::to_string),
                            busy: st.as_ref().is_some_and(Status::is_busy),
                            inbox: rep.inbox(),
                            live_json: serde_json::to_string(&rep.live_data()).unwrap_or_default(),
                        }
                    });
                    if write_json(&mut writer, "screen", &json!({ "part": part, "history": summary }))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(link_frame) = link_rx.recv() => {
                    if write_json(&mut writer, "link", &link_frame).await.is_err() {
                        break;
                    }
                }
                else => break,
            }
        }
    });
    Ok(reader)
}

async fn write_json<T: Serialize>(
    writer: &mut wit_bindgen::StreamWriter<Result<Frame, BusError>>,
    head: &str,
    val: &T,
) -> Result<(), ()> {
    let Ok(frame) = Frame::json(head, val) else {
        return Ok(());
    };
    if writer.write_one(Ok(frame)).await.is_some() {
        Err(())
    } else {
        Ok(())
    }
}

async fn write_agents(
    writer: &mut wit_bindgen::StreamWriter<Result<Frame, BusError>>,
    list: &[AgentInfo],
) -> Result<(), ()> {
    let views: Vec<AgentView> = list.iter().map(to_agent_view).collect();
    write_json(writer, "agents", &json!({ "views": views, "raw": list })).await
}

async fn write_narrators(
    writer: &mut wit_bindgen::StreamWriter<Result<Frame, BusError>>,
    list: &[NarratorInfo],
) -> Result<(), ()> {
    let views: Vec<NarratorView> = list.iter().map(to_narrator_view).collect();
    write_json(writer, "narrators", &json!({ "views": views, "raw": list })).await
}

async fn write_models(
    writer: &mut wit_bindgen::StreamWriter<Result<Frame, BusError>>,
    list: &[ModelEntry],
) -> Result<(), ()> {
    let views: Vec<ModelView> = list.iter().map(to_model_view).collect();
    write_json(writer, "models", &json!({ "views": views, "raw": list })).await
}

fn open_watch_row(
    input: Frame,
) -> Result<wit_bindgen::StreamReader<Result<Frame, BusError>>, BusError> {
    #[derive(Deserialize)]
    struct Req {
        agent_id: String,
        index: usize,
    }
    let req: Req = input.decode()?;
    let client = current_client()?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let tx_row = tx.clone();
    let watched = client.prompts.watch_row(&req.agent_id, req.index, move || {
        let _ = tx_row.send(());
    });
    let mut history = client.history();
    let (mut writer, reader) = wit_stream::new::<Result<Frame, BusError>>();
    crate::rt::spawn(async move {
        let _watched = watched;
        if writer
            .write_one(Ok(Frame::new("tick", Vec::new())))
            .await
            .is_some()
        {
            return;
        }
        loop {
            tokio::select! {
                Some(()) = rx.recv() => {
                    while rx.try_recv().is_ok() {}
                    if writer.write_one(Ok(Frame::new("tick", Vec::new()))).await.is_some() {
                        break;
                    }
                }
                res = history.changed() => {
                    if res.is_err()
                        || writer.write_one(Ok(Frame::new("tick", Vec::new()))).await.is_some()
                    {
                        break;
                    }
                }
            }
        }
    });
    Ok(reader)
}

fn open_agents_stream() -> Result<wit_bindgen::StreamReader<Result<Frame, BusError>>, BusError> {
    let client = current_client()?;
    let mut stream = client.agents.changes();
    let (mut writer, reader) = wit_stream::new::<Result<Frame, BusError>>();
    crate::rt::spawn(async move {
        while let Some(item) = stream.next().await {
            let out = match item {
                Ok(change) => Frame::json("ok", &change),
                Err(err) => Err(from_api_err(err)),
            };
            if writer.write_one(out).await.is_some() {
                break;
            }
        }
    });
    Ok(reader)
}

fn open_prompts_stream(
    agent_id: String,
) -> Result<wit_bindgen::StreamReader<Result<Frame, BusError>>, BusError> {
    let client = current_client()?;
    let mut stream = client.prompts.events(&agent_id);
    let (mut writer, reader) = wit_stream::new::<Result<Frame, BusError>>();
    crate::rt::spawn(async move {
        while let Some(item) = stream.next().await {
            let out = match item {
                Ok(frame) => Frame::json("ok", &frame),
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
        "control" => {
            let id = req_str(&command, "agent_id")?;
            let action: ControlAction = serde_json::from_value(command["action"].clone())
                .map_err(|e| invalid_err(e.to_string()))?;
            client
                .prompts
                .control(id, action)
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
                .map(|it| serde_json::to_value(view::take_back_line(&it)).unwrap_or(Value::Null));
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
        "start_save" => {
            let story = req_str(&command, "story")?;
            let model = command["model"].as_str();
            let id = client
                .start_save(story, model)
                .await
                .map_err(from_api_err)?;
            Ok(json!({ "id": id }).to_string())
        }
        "start_narrator" => {
            let story = req_str(&command, "story")?;
            let model = command["model"].as_str();
            let info = client
                .stories
                .start_narrator(story, model)
                .await
                .map_err(from_api_err)?;
            Ok(json!({ "view": to_narrator_view(&info), "raw": info }).to_string())
        }
        "delete_story" => {
            let id = req_str(&command, "id")?;
            let out = client.stories.delete(id).await.map_err(from_api_err)?;
            Ok(json!({ "id": out }).to_string())
        }
        "delete_narrator" => {
            let id = req_str(&command, "id")?;
            let out = client.narrators.delete(id).await.map_err(from_api_err)?;
            Ok(json!({ "id": out }).to_string())
        }
        "character" => {
            let narrator = command["narrator"].as_str().unwrap_or_default();
            let id = command["id"].as_str().unwrap_or_default();
            let card = client
                .prompts
                .character(narrator, id)
                .await
                .map_err(from_api_err)?;
            Ok(json!({ "character": card }).to_string())
        }
        "self" => {
            let id = req_str(&command, "id")?;
            let state = client.agents.self_state(id).await.map_err(from_api_err)?;
            Ok(json!({ "self": state }).to_string())
        }
        "narrator_logs" => {
            let narrator = req_str(&command, "narrator")?;
            let scope_name = req_str(&command, "scope")?;
            let character = (scope_name == "character")
                .then(|| req_str(&command, "character"))
                .transpose()?;
            let scope = LogScope::parse(scope_name, character).ok_or_else(|| {
                invalid_err(match scope_name {
                    "character" => "a character log names a character".to_string(),
                    other => format!("unknown log scope `{other}`"),
                })
            })?;
            let log_kind = command["kind"]
                .as_str()
                .map(|k| {
                    LogKind::parse(k).ok_or_else(|| invalid_err(format!("unknown log kind `{k}`")))
                })
                .transpose()?;
            let limit = command["limit"]
                .as_u64()
                .ok_or_else(|| invalid_err("a limit is needed"))? as usize;
            let filter = LogFilter {
                scope,
                kind: log_kind,
                query: command["query"].as_str().map(str::to_string),
                before: command["before"].as_str().map(str::to_string),
                limit,
            };
            let page = client
                .prompts
                .logs(narrator, &filter)
                .await
                .map_err(from_api_err)?;
            serde_json::to_string(&page).map_err(|e| invalid_err(e.to_string()))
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
                    let line = view::inbox_line(&entry);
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

fn handle_fixture_create(input: Frame) -> Result<Frame, BusError> {
    let req: FixtureCreateReq = input.decode()?;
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
        row_count: replica.row_len(),
        state_label: st.as_ref().map(state_label).map(str::to_string),
        busy: st.as_ref().is_some_and(Status::is_busy),
        inbox: replica.inbox(),
        live_json: serde_json::to_string(&replica.live_data()).unwrap_or_default(),
    };
    FIXTURES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(doc_id, replica);
    Frame::json("client.fixture.create", &summary)
}

fn handle_fixture_set_state(input: Frame) -> Result<Frame, BusError> {
    #[derive(Deserialize)]
    struct Req {
        doc_id: u64,
        state: Status,
    }
    let req: Req = input.decode()?;
    let guard = FIXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let replica = guard.get(&req.doc_id).ok_or("unknown fixture")?;
    replica
        .view()
        .set_state(&req.state)
        .map_err(|e| e.to_string())?;
    let st = replica.view().state();
    Frame::json(
        "client.fixture.set_state",
        &json!({
            "state_label": st.as_ref().map(state_label),
            "busy": st.as_ref().is_some_and(Status::is_busy),
        }),
    )
}

fn handle_fixture_slot_at(input: Frame) -> Result<Frame, BusError> {
    #[derive(Deserialize)]
    struct Req {
        doc_id: u64,
        index: usize,
    }
    let req: Req = input.decode()?;
    let replica = FIXTURES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&req.doc_id)
        .cloned()
        .ok_or("unknown fixture")?;
    let slot = compute_slot(&replica, None, "", req.index);
    Frame::json("client.fixture.slot_at", &slot)
}
