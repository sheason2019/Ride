//! Complete Wasm client runtime (`ModuleTarget::Client`) executing inside
//! `ride-kernel` (Wasmtime 50).
//!
//! Hosts `DaemonClient`, Loro CRDT `Replica`s, `Cache`, `row::row` semantic
//! projection, `/slash` command resolution, and client-side tool dispatch
//! without any native linkage in TUI (`ride-ratatui`), GUI (`ride-flutter`),
//! or CLI (`ride-cli`).

//! Client gateway: `ride:std/{session,slash,chat,agents,settings,session-stream}`.

pub mod api_error;
pub mod cache;
pub mod daemon_client;
pub mod domains;
pub mod http;
pub mod replica;
pub mod session;
pub mod sse;

use crate::client::api_error::ApiError;
use crate::client::daemon_client::DaemonClient;
use crate::client::replica::Replica;
use crate::exports::ride::std::session_stream::{
    self as stream_exports, ConversationSnapshot, WatchEvent,
};
use crate::platform::fs::host_fs_path;
use crate::platform::wire::Failure;
use crate::ride::std::context::{
    self as ctx, AgentsAction, AgentsContext, AgentsOutput, BundleExportRequest, ChatAction,
    ChatContext, ChatOutput, ChatSend, CreateAgentRequest, EffortAssignment, InitMode, MediaRef,
    MediaUpload, ModelAssignment, PromptQuery, SessionAction, SessionContext, SessionOutput,
    SettingsAction, SettingsContext, SettingsOutput, SlashAction, SlashContext, SlashInvocation,
    SlashOutput,
};
use crate::view::row;
use crate::view::slash::catalog;
use crate::view::slash::parse as slash;
use crate::view::status::{AgentInfo, ModelEntry, agent_state};
use crate::{AgentView, BusError, MessageDraft, ModelView, PromptView, wit_stream};
use ride_std_core::config::{RideConfig, RideConfigPatch};
use ride_std_core::status::run_state;
use ride_std_core::types::{ApiType, ContentBlock, Effort, ImageSource};
use std::sync::{LazyLock, Mutex, RwLock};

static CLIENT: LazyLock<RwLock<Option<DaemonClient>>> = LazyLock::new(|| RwLock::new(None));
static SELECTED_AGENT: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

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

/// The row at `index` of `agent_id`'s conversation, projected for a screen:
/// one record read from the copy this client holds, and the results its calls
/// answered. `None` at an index that holds an absorbed tool-result record.
fn prompt_at(agent_id: String, index: u64) -> Result<Option<PromptView>, BusError> {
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
    let replica = {
        let history = client.history();
        let held = history.borrow();
        if selected.as_deref() == Some(agent_id.as_str()) {
            held.clone()
                .or_else(|| client.prompts.replica_of(&agent_id))
        } else {
            client
                .prompts
                .replica_of(&agent_id)
                .or_else(|| held.clone())
        }
    };
    Ok(replica.and_then(|replica| client.prompts.row_view(&replica, &agent_id, index as usize)))
}

pub fn config_issues(raw_config: String) -> Result<Vec<String>, BusError> {
    let config: RideConfig =
        serde_json::from_str(&raw_config).map_err(|e| invalid_err(format!("config: {e}")))?;
    Ok(config
        .issues()
        .iter()
        .map(|issue| issue.message())
        .collect())
}

pub async fn init(mode: InitMode, url: Option<String>) -> Result<String, BusError> {
    crate::platform::rt::ensure_pump_started();
    crate::platform::rt::refresh_host_env().await;
    let client = match mode {
        InitMode::Connect => DaemonClient::connect(url).await,
        InitMode::Files => DaemonClient::new(url.unwrap_or_default()),
        InitMode::Token => DaemonClient::with_token(url.unwrap_or_default()),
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

/// The bundle bytes, handed to the chain instead of a host file path.
pub async fn export_bundle_bytes(agent_id: &str) -> Result<Vec<u8>, BusError> {
    current_client()?
        .agents
        .export(agent_id)
        .await
        .map_err(from_api_err)
}

/// Import bytes handed over the chain and answer the typed summary.
pub async fn import_bundle_bytes(
    bytes: Vec<u8>,
) -> Result<crate::ride::std::context::ImportSummary, BusError> {
    current_client()?
        .bundles
        .import(bytes)
        .await
        .map_err(from_api_err)
}

/// Writes agent `agent_id`'s bundle to `dest_path` on the host and answers
/// the path the caller named: the bytes never cross the WIT boundary.
pub async fn export_agent(agent_id: String, dest_path: String) -> Result<String, BusError> {
    let bytes = current_client()?
        .agents
        .export(&agent_id)
        .await
        .map_err(from_api_err)?;
    write_host_file(&dest_path, &bytes)?;
    Ok(dest_path)
}

/// Imports the bundle at `src_path` on the host and answers what it made.
pub async fn import_bundle(src_path: String) -> Result<crate::ImportSummary, BusError> {
    let bytes = std::fs::read(host_fs_path(std::path::Path::new(&src_path)))
        .map_err(|err| invalid_err(format!("{src_path}: {err}")))?;
    let summary = current_client()?
        .bundles
        .import(bytes)
        .await
        .map_err(from_api_err)?;
    Ok(crate::ImportSummary {
        kind: summary.kind,
        agent: summary.agent.map(|agent| crate::ImportedAgent {
            id: agent.id,
            name: agent.name,
            agents: agent.agents,
        }),
        media_files: summary.media_files,
        warnings: summary.warnings,
    })
}

fn write_host_file(dest_path: &str, bytes: &[u8]) -> Result<(), BusError> {
    let path = host_fs_path(std::path::Path::new(dest_path));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| invalid_err(format!("{}: {err}", parent.display())))?;
    }
    std::fs::write(&path, bytes).map_err(|err| invalid_err(format!("{dest_path}: {err}")))
}

pub fn watch() -> Result<wit_bindgen::StreamReader<Result<WatchEvent, BusError>>, BusError> {
    crate::platform::rt::ensure_pump_started();
    let client = current_client()?;
    let (mut writer, reader) = wit_stream::new::<Result<WatchEvent, BusError>>();
    let mut agents = client.agent_list();
    let mut models = client.models();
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

        let initial = current_conversation(history.borrow_and_update().as_ref());
        if let Some(snapshot) = initial
            && writer
                .write_one(Ok(WatchEvent::Conversation(Some(snapshot))))
                .await
                .is_some()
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
                    let snapshot = current_conversation(history.borrow_and_update().as_ref());
                    if writer
                        .write_one(Ok(WatchEvent::Conversation(snapshot)))
                        .await
                        .is_some()
                    {
                        break;
                    }
                }
                Some(_) = async {
                    match screens.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => futures::future::pending().await,
                    }
                } => {
                    // The queued moves behind the first are older views of
                    // the same conversation: drain them, and the host is
                    // told once about where things stand, not once per
                    // notification that piled up.
                    if let Some(rx) = screens.as_mut() {
                        while rx.try_recv().is_ok() {}
                    }
                    let snapshot = current_conversation(history.borrow().as_ref());
                    if writer
                        .write_one(Ok(WatchEvent::Conversation(snapshot)))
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

fn current_conversation(rep: Option<&Replica>) -> Option<ConversationSnapshot> {
    rep.map(|rep| {
        let selected_id = SELECTED_AGENT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default();
        ConversationSnapshot {
            agent_id: selected_id,
            doc_id: rep.view().doc_id(),
            row_count: rep.row_len() as u64,
            writing_id: rep.view().writing().map(|id| id.to_string()),
            state: rep
                .view()
                .state()
                .as_ref()
                .map(|status| agent_state(&run_state(status))),
            inbox: rep.inbox(),
        }
    })
}

async fn write_agents(
    writer: &mut wit_bindgen::StreamWriter<Result<WatchEvent, BusError>>,
    list: &[AgentInfo],
) -> Result<(), ()> {
    let views: Vec<AgentView> = list.iter().map(crate::view::status::agent_view).collect();
    if writer
        .write_one(Ok(WatchEvent::Agents(views)))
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
    let views: Vec<ModelView> = list.iter().map(crate::view::status::model_view).collect();
    if writer
        .write_one(Ok(WatchEvent::Models(views)))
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
    crate::platform::rt::ensure_pump_started();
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

/// The content a draft sends: its words, and each media URL as an image.
fn draft_blocks(draft: &MessageDraft) -> Vec<ContentBlock> {
    let mut blocks = Vec::new();
    let text = draft.text.trim();
    if !text.is_empty() {
        blocks.push(ContentBlock::Text {
            text: text.to_string(),
        });
    }
    for url in &draft.media {
        blocks.push(ContentBlock::Image {
            source: ImageSource::Url { url: url.clone() },
        });
    }
    blocks
}

pub async fn core_session(mut ctx: SessionContext) -> Result<SessionContext, BusError> {
    match ctx.action.clone() {
        SessionAction::Init(init) => {
            ctx.output = Some(SessionOutput::Initialized(
                crate::client::init(init.mode, init.url).await?,
            ));
        }
        SessionAction::Select(agent_id) => select(agent_id)?,
        SessionAction::Unselect => unselect()?,
    }
    Ok(ctx)
}

pub async fn core_slash(mut ctx: SlashContext) -> Result<SlashContext, BusError> {
    match ctx.action.clone() {
        SlashAction::ListCommands => ctx.output = Some(SlashOutput::Commands(catalog())),
        SlashAction::Run(SlashInvocation { agent_id, line }) => {
            let Some((name, args)) = slash::parse(&line) else {
                return Ok(ctx);
            };
            let first = slash::first_arg(args);
            let state = std::mem::take(&mut ctx.state);
            ctx.state = match name.as_str() {
                "compact" => {
                    let chat = Box::pin(crate::client::chat_slice(ChatContext {
                        state,
                        action: ChatAction::Compact(agent_id.clone()),
                        output: None,
                    }))
                    .await?;
                    chat.state
                }
                "models" => match first {
                    Some(model) => {
                        let agents = Box::pin(crate::client::agents_slice(AgentsContext {
                            state,
                            action: AgentsAction::SetModel(ModelAssignment {
                                agent_id: agent_id.clone(),
                                model: model.to_string(),
                            }),
                            output: None,
                        }))
                        .await?;
                        agents.state
                    }
                    None => state,
                },
                "effort" => {
                    let effort = match first {
                        Some("default") | None => None,
                        other => other.map(str::to_string),
                    };
                    let agents = Box::pin(crate::client::agents_slice(AgentsContext {
                        state,
                        action: AgentsAction::SetEffort(EffortAssignment {
                            agent_id: agent_id.clone(),
                            effort,
                        }),
                        output: None,
                    }))
                    .await?;
                    agents.state
                }
                "new" => {
                    let agents = Box::pin(crate::client::agents_slice(AgentsContext {
                        state,
                        action: AgentsAction::Create(CreateAgentRequest {
                            name: first.unwrap_or("agent").into(),
                            model: None,
                            effort: None,
                        }),
                        output: None,
                    }))
                    .await?;
                    agents.state
                }
                _ => state,
            };
            current_client()?.refresh_pending(&agent_id);
        }
    }
    Ok(ctx)
}

pub async fn core_chat(mut ctx: ChatContext) -> Result<ChatContext, BusError> {
    match ctx.action.clone() {
        ChatAction::Send(ChatSend { agent_id, draft }) => {
            let content = draft_blocks(&draft);
            let client = current_client()?;
            client
                .prompts
                .chat(&agent_id, &content)
                .await
                .map_err(from_api_err)?;
            client.refresh_pending(&agent_id);
        }
        ChatAction::Interrupt(agent_id) => {
            current_client()?
                .prompts
                .interrupt(&agent_id)
                .await
                .map_err(from_api_err)?;
        }
        ChatAction::Compact(agent_id) => {
            current_client()?
                .prompts
                .compact(&agent_id)
                .await
                .map_err(from_api_err)?;
        }
        ChatAction::Withdraw(agent_id) => {
            let client = current_client()?;
            let item = client
                .prompts
                .withdraw(&agent_id)
                .await
                .map_err(from_api_err)?;
            client.refresh_pending(&agent_id);
            ctx.output = Some(ChatOutput::Withdrawn(
                item.as_ref().map(row::take_back_draft),
            ));
        }
        ChatAction::PromptAt(PromptQuery { agent_id, index }) => {
            ctx.output = Some(ChatOutput::Prompt(prompt_at(agent_id, index)?));
        }
    }
    Ok(ctx)
}

pub async fn core_agents(mut ctx: AgentsContext) -> Result<AgentsContext, BusError> {
    match ctx.action.clone() {
        AgentsAction::Start(req) => {
            let rollback_state = ctx.state.clone();
            let created = Box::pin(crate::client::agents_slice(AgentsContext {
                state: std::mem::take(&mut ctx.state),
                action: AgentsAction::Create(CreateAgentRequest {
                    name: req.name,
                    model: req.model,
                    effort: req.effort,
                }),
                output: None,
            }))
            .await?;
            let Some(AgentsOutput::Agent(agent)) = created.output else {
                return Err(invalid_err("agent.start created no agent"));
            };
            let mut draft = req.draft;
            // A draft may name local files. Chat only understands URLs, so
            // upload those into the new agent's media directory first.
            let mut urls = Vec::with_capacity(draft.media.len());
            for item in draft.media {
                if item.starts_with("asset:")
                    || item.starts_with("http://")
                    || item.starts_with("https://")
                {
                    urls.push(item);
                } else {
                    urls.push(crate::client::upload_media(agent.id.clone(), item).await?);
                }
            }
            draft.media = urls;
            if !draft.text.trim().is_empty() || !draft.media.is_empty() {
                let sent = Box::pin(crate::client::chat_slice(ChatContext {
                    state: created.state,
                    action: ChatAction::Send(ChatSend {
                        agent_id: agent.id.clone(),
                        draft,
                    }),
                    output: None,
                }))
                .await;
                match sent {
                    Ok(sent) => ctx.state = sent.state,
                    Err(err) => {
                        let _ = Box::pin(crate::client::agents_slice(AgentsContext {
                            state: rollback_state,
                            action: AgentsAction::Delete(agent.id.clone()),
                            output: None,
                        }))
                        .await;
                        return Err(err);
                    }
                }
            } else {
                ctx.state = created.state;
            }
            ctx.output = Some(AgentsOutput::Agent(agent));
        }
        AgentsAction::Create(req) => {
            let info = current_client()?
                .agents
                .create(&req.name, req.model.as_deref(), req.effort.as_deref())
                .await
                .map_err(from_api_err)?;
            ctx.output = Some(AgentsOutput::Agent(crate::view::status::agent_view(&info)));
        }
        AgentsAction::Get(agent_id) => {
            let info = current_client()?
                .agents
                .get(&agent_id)
                .await
                .map_err(from_api_err)?;
            ctx.output = Some(AgentsOutput::Agent(crate::view::status::agent_view(&info)));
        }
        AgentsAction::Delete(agent_id) => {
            let deleted = current_client()?
                .agents
                .delete(&agent_id)
                .await
                .map_err(from_api_err)?;
            ctx.output = Some(AgentsOutput::Deleted(deleted));
        }
        AgentsAction::SelfState(agent_id) => {
            let state = current_client()?
                .agents
                .self_state(&agent_id)
                .await
                .map_err(from_api_err)?;
            ctx.output = Some(AgentsOutput::SelfState(agent_self(state)));
        }
        AgentsAction::SetModel(ModelAssignment { agent_id, model }) => {
            current_client()?
                .prompts
                .set_model(&agent_id, &model)
                .await
                .map_err(from_api_err)?;
        }
        AgentsAction::SetEffort(EffortAssignment { agent_id, effort }) => {
            current_client()?
                .prompts
                .set_effort(&agent_id, effort.as_deref())
                .await
                .map_err(from_api_err)?;
        }
        AgentsAction::ExportBundle(BundleExportRequest {
            agent_id,
            dest_path,
        }) => {
            ctx.output = Some(AgentsOutput::Exported(
                export_agent(agent_id, dest_path).await?,
            ));
        }
        AgentsAction::ImportBundle(src_path) => {
            ctx.output = Some(AgentsOutput::Imported(import_bundle(src_path).await?));
        }
    }
    Ok(ctx)
}

fn agent_self(state: ride_std_core::status::AgentSelf) -> crate::AgentSelf {
    crate::AgentSelf {
        agent_id: state.agent_id,
        name: state.name,
        description: state.description,
        avatar: state.avatar,
        persona: state.persona.map(|persona| crate::PersonaView {
            text: persona.text,
            updated_at: persona.updated_at.to_rfc3339(),
        }),
    }
}

pub async fn core_settings(mut ctx: SettingsContext) -> Result<SettingsContext, BusError> {
    match ctx.action.clone() {
        SettingsAction::Meta => {
            // The catalog is the slash slice's to answer: a client that
            // wraps that onion sees the commands it injects here too.
            let slash = Box::pin(crate::client::slash_slice(SlashContext {
                state: std::mem::take(&mut ctx.state),
                action: SlashAction::ListCommands,
                output: None,
            }))
            .await?;
            ctx.state = slash.state;
            let commands = match slash.output {
                Some(SlashOutput::Commands(commands)) => commands,
                _ => Vec::new(),
            };
            ctx.output = Some(SettingsOutput::Meta(ctx::ClientMeta {
                efforts: Effort::ALL.iter().map(|e| e.name().to_string()).collect(),
                api_types: ApiType::ALL.iter().map(|a| a.name().to_string()).collect(),
                default_api_type: ApiType::default().name().to_string(),
                commands,
            }));
        }
        SettingsAction::ConfigIssues(raw) => {
            ctx.output = Some(SettingsOutput::Issues(config_issues(raw)?));
        }
        SettingsAction::GetConfig => {
            let config = current_client()?
                .agents
                .config()
                .await
                .map_err(from_api_err)?;
            ctx.output = Some(SettingsOutput::Text(
                serde_json::to_string(&config).map_err(|e| invalid_err(e.to_string()))?,
            ));
        }
        SettingsAction::SaveConfig(patch) => {
            let patch: RideConfigPatch =
                serde_json::from_str(&patch).map_err(|e| invalid_err(e.to_string()))?;
            let models = current_client()?
                .agents
                .save_config(&patch)
                .await
                .map_err(from_api_err)?;
            ctx.output = Some(SettingsOutput::Models(
                models.iter().map(crate::view::status::model_view).collect(),
            ));
        }
        SettingsAction::ReloadConfig => {
            let models = current_client()?
                .agents
                .reload()
                .await
                .map_err(from_api_err)?;
            ctx.output = Some(SettingsOutput::Reloaded(ctx::ReloadOutcome {
                summary: ModelEntry::summary(&models),
                models: models.iter().map(crate::view::status::model_view).collect(),
            }));
        }
        SettingsAction::ExportAll => {
            ctx.output = Some(SettingsOutput::Text(
                current_client()?
                    .agents
                    .export_settings()
                    .await
                    .map_err(from_api_err)?,
            ));
        }
        SettingsAction::ImportAll(settings) => {
            let models = current_client()?
                .agents
                .import_settings(&settings)
                .await
                .map_err(from_api_err)?;
            ctx.output = Some(SettingsOutput::Models(
                models.iter().map(crate::view::status::model_view).collect(),
            ));
        }
        SettingsAction::UploadMedia(MediaUpload { scope, source_path }) => {
            ctx.output = Some(SettingsOutput::UploadedUrl(
                upload_media(scope, source_path).await?,
            ));
        }
        SettingsAction::UploadMediaBytes(_) => {
            // The byte-carrying form is answered in `channel_dispatch`, which
            // has the chain context the raw bytes arrive on.
            return Err(invalid_err("upload-media-bytes needs a byte channel"));
        }
        SettingsAction::MediaSize(MediaRef { scope, path }) => {
            ctx.output = Some(SettingsOutput::Size(media_size(scope, path)?));
        }
        SettingsAction::MediaPath(MediaRef { scope, path }) => {
            ctx.output = Some(SettingsOutput::ResolvedPath(media_path(scope, path).await?));
        }
    }
    Ok(ctx)
}

pub async fn slash_slice(ctx: SlashContext) -> Result<SlashContext, BusError> {
    crate::channel_dispatch::emit_slice(ride_std_core::channels::CLIENT_SLASH, ctx).await
}

pub async fn chat_slice(ctx: ChatContext) -> Result<ChatContext, BusError> {
    crate::channel_dispatch::emit_slice(ride_std_core::channels::CLIENT_CHAT, ctx).await
}

pub async fn agents_slice(ctx: AgentsContext) -> Result<AgentsContext, BusError> {
    crate::channel_dispatch::emit_slice(ride_std_core::channels::CLIENT_AGENTS, ctx).await
}

/// Stage bytes that arrived in the chain's `bytes` value.
pub async fn upload_media_bytes(scope: String, bytes: Vec<u8>) -> Result<String, BusError> {
    current_client()?
        .media
        .upload_bytes(&scope, bytes)
        .await
        .map_err(from_api_err)
}

async fn upload_media(scope: String, source_path: String) -> Result<String, BusError> {
    let path = host_fs_path(std::path::Path::new(&source_path));
    current_client()?
        .media
        .upload(&scope, &path)
        .await
        .map_err(from_api_err)
}

impl stream_exports::Guest for crate::ClientComponent {
    async fn watch() -> Result<wit_bindgen::StreamReader<Result<WatchEvent, BusError>>, BusError> {
        crate::client::watch()
    }

    async fn watch_row(
        agent_id: String,
        index: u64,
    ) -> Result<wit_bindgen::StreamReader<bool>, BusError> {
        crate::client::watch_row(agent_id, index)
    }
}
