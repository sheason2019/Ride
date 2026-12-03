//! Complete Wasm client runtime (`ModuleTarget::Client`) executing inside
//! `ride-kernel` (Wasmtime 50).
//!
//! Hosts `DaemonClient`, the `Cache` of what this side has read, `row::row`
//! semantic projection, `/slash` command resolution, and client-side tool
//! dispatch without any native linkage in TUI (`ride-ratatui`) or GUI
//! (`ride-flutter`). The conversation itself is the persistence module's copy,
//! asked for over `ride-std::persist::client`. A screen drives all of it
//! through the typed `ride:std-client/{session,api,view}` interfaces — no JSON
//! envelope, no slice channel.

pub mod api_error;
pub mod cache;
pub mod conversation;
pub mod daemon_client;
pub mod domains;
pub mod media;
pub mod session;

use crate::client::api_error::ApiError;
use crate::client::conversation::Snapshot;
use crate::client::daemon_client::DaemonClient;
use crate::exports::ride::std_client::view::{
    AgentSelf, ClientMeta, CommandAction, ConversationMove, ConversationSnapshot, ConversationStep,
    CreateAgentRequest, EffortAssignment, ImportSummary, MediaUploadBytes, MessageDraft,
    ModelAssignment, ModelView, PromptView, ReloadOutcome, SlashAnswer, StartAgentRequest,
    WatchEvent,
};
use crate::protocol::config::{RideConfig, RideConfigPatch};
use crate::protocol::status::Status;
use crate::protocol::types_ext::Extra;
use crate::protocol::wire::Failure;
use crate::ride::std_provider::types::{ApiType, ContentBlock, Effort, ImageSource, Role};
use crate::view::slash::catalog;
use crate::view::slash::parse as slash;
use crate::view::{AgentInfo, ModelEntry};
use crate::{ClientApiError, ClientError, ExternalError, wit_stream};
use std::sync::{LazyLock, Mutex, RwLock};

static CLIENT: LazyLock<RwLock<Option<DaemonClient>>> = LazyLock::new(|| RwLock::new(None));
static SELECTED_AGENT: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

fn current_client() -> Result<DaemonClient, ClientError> {
    CLIENT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| {
            ClientError::Uninitialized("client Wasm instance has not been initialized".into())
        })
}

/// The wire failure vocabulary has many codes; the typed client contract has
/// one variant per code a screen handles. A code nobody here owns — a third
/// party bundle's, or a future daemon's — is preserved whole in `Other`, with
/// its status and detail, rather than flattened to a message.
fn to_client_error(f: Failure) -> ClientError {
    if f.status == Some(401) {
        return ClientError::Unauthorized(f.message);
    }
    let code = f.code;
    match code.as_str() {
        "unauthorized" => ClientError::Unauthorized(f.message),
        "transport" => ClientError::Transport(f.message),
        "api" => match f.status {
            Some(status) => ClientError::Api(ClientApiError {
                status,
                message: f.message,
            }),
            None => ClientError::Other(ExternalError {
                code,
                message: f.message,
                status: f.status,
                detail: f.detail,
            }),
        },
        "stream" => ClientError::Stream(f.message),
        "credential" => ClientError::Credential(f.message),
        "url" => ClientError::InvalidUrl(f.message),
        "invalid_request" => ClientError::InvalidRequest(f.message),
        "agent_busy" => ClientError::AgentBusy(f.message),
        "unknown_agent" => ClientError::UnknownAgent(f.message),
        "unknown_asset" => ClientError::UnknownAsset(f.message),
        "agent_name_taken" => ClientError::AgentNameTaken(f.message),
        "unknown_model" => ClientError::UnknownModel(f.message),
        "no_model" => ClientError::NoModel(f.message),
        "unknown_record" => ClientError::UnknownRecord(f.message),
        "unknown_command" => ClientError::UnknownCommand(f.message),
        "usage" => ClientError::Usage(f.message),
        "closed" => ClientError::Closed(f.message),
        "client_uninitialized" => ClientError::Uninitialized(f.message),
        _ => ClientError::Other(ExternalError {
            code,
            message: f.message,
            status: f.status,
            detail: f.detail,
        }),
    }
}

fn from_api_err(err: ApiError) -> ClientError {
    to_client_error(err.failure())
}

fn invalid_err(msg: impl Into<String>) -> ClientError {
    ClientError::InvalidRequest(msg.into())
}

/// The row at `index` of `agent_id`'s conversation, projected for a screen:
/// one record read from the copy the persistence module holds, and the results
/// its calls answered. `None` at an index that holds an absorbed tool-result
/// record.
async fn prompt_at(agent_id: String, index: u64) -> Result<Option<PromptView>, ClientError> {
    let client = current_client()?;
    let selected = SELECTED_AGENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let agent_id = if agent_id.is_empty() {
        selected.unwrap_or_default()
    } else {
        agent_id
    };
    let reply = conversation::rows(&agent_id, index as usize)
        .await
        .map_err(from_api_err)?;
    Ok(conversation::row_view(
        &client.media_cache,
        &agent_id,
        index as usize,
        reply,
    ))
}

pub fn config_issues(raw_config: String) -> Result<Vec<String>, ClientError> {
    let config: RideConfig =
        serde_json::from_str(&raw_config).map_err(|e| invalid_err(format!("config: {e}")))?;
    Ok(config.issue_messages())
}

pub async fn init(url: String) -> Result<String, ClientError> {
    let client = DaemonClient::new(url);
    let url = client.url().to_string();
    *CLIENT.write().unwrap_or_else(|e| e.into_inner()) = Some(client);
    Ok(url)
}

pub async fn select(agent_id: String) -> Result<(), ClientError> {
    *SELECTED_AGENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(agent_id.clone());
    current_client()?
        .select(&agent_id)
        .await
        .map_err(from_api_err)
}

pub async fn unselect() -> Result<(), ClientError> {
    *SELECTED_AGENT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    current_client()?.unselect().await.map_err(from_api_err)
}

pub fn media_size(context: String, path: String) -> Result<Option<(u32, u32)>, ClientError> {
    Ok(current_client()?.media_cache.size(&context, &path))
}

pub async fn media_path(context: String, path: String) -> Result<String, ClientError> {
    let kept = current_client()?
        .media
        .path(&context, &path)
        .await
        .map_err(from_api_err)?;
    Ok(kept.to_string_lossy().into_owned())
}

/// The bundle bytes, handed to the chain instead of a host file path.
pub async fn export_bundle_bytes(agent_id: &str) -> Result<Vec<u8>, ClientError> {
    current_client()?
        .agents
        .export(agent_id)
        .await
        .map_err(from_api_err)
}

/// Import bytes handed over the chain and answer the typed summary.
pub async fn import_bundle_bytes(bytes: Vec<u8>) -> Result<ImportSummary, ClientError> {
    current_client()?
        .bundles
        .import(bytes)
        .await
        .map_err(from_api_err)
}

pub fn watch() -> Result<wit_bindgen::StreamReader<Result<WatchEvent, ClientError>>, ClientError> {
    let client = current_client()?;
    let (mut writer, reader) = wit_stream::new::<Result<WatchEvent, ClientError>>();
    let mut agents = client.agent_list();
    let mut models = client.models();
    let mut errors = client.errors();
    let mut held = client.conversation();
    let mut moves = client.watch_moves();

    drop(wit_bindgen::rt::async_support::spawn_local(async move {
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

        // The catalog as it stands when the stream opens, pushed again
        // whenever it changes: a composer filters what it is given.
        if writer
            .write_one(Ok(WatchEvent::Commands(catalog())))
            .await
            .is_some()
        {
            return;
        }

        // The conversation as it stands when the stream opens, said whole:
        // this reader has seen none of it yet.
        if let Some(snapshot) = current_conversation(held.borrow_and_update().as_ref())
            && writer
                .write_one(Ok(WatchEvent::Conversation(ConversationStep {
                    snapshot: Some(snapshot),
                    moved: ConversationMove::Whole,
                })))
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
                    let view: Option<ClientError> = err
                        .daemon()
                        .cloned()
                        .or(err.agent.clone())
                        .map(to_client_error);
                    if writer
                        .write_one(Ok(WatchEvent::Errors(view)))
                        .await
                        .is_some()
                    {
                        break;
                    }
                }
                moved = moves.recv() => {
                    // Each move is said as it happened: a row that moved
                    // and the live state beside it are two things a screen
                    // reads apart, and neither stands for the other.
                    let moved = match moved {
                        Ok(moved) => moved,
                        // Behind more moves than the channel holds: one
                        // look at where things stand says what they came
                        // to.
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            ConversationMove::Whole
                        }
                        // The client is gone, and with it its conversation.
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    let snapshot = current_conversation(held.borrow().as_ref());
                    if writer
                        .write_one(Ok(WatchEvent::Conversation(ConversationStep {
                            snapshot,
                            moved,
                        })))
                        .await
                        .is_some()
                    {
                        break;
                    }
                }
            }
        }
    }));
    Ok(reader)
}

fn current_conversation(held: Option<&Snapshot>) -> Option<ConversationSnapshot> {
    held.map(|held| ConversationSnapshot {
        agent_id: held.agent_id.clone(),
        doc_id: held.doc_id,
        row_count: held.row_count as u64,
        inbox: held
            .inbox
            .iter()
            .map(crate::view::row::inbox_draft)
            .collect(),
        state_label: held.status.as_ref().map(|s| s.label().to_string()),
        is_busy: held.status.as_ref().is_some_and(|s| s.is_busy()),
    })
}

async fn write_agents(
    writer: &mut wit_bindgen::StreamWriter<Result<WatchEvent, ClientError>>,
    list: &[AgentInfo],
) -> Result<(), ()> {
    let views: Vec<crate::exports::ride::std_client::view::AgentView> =
        list.iter().map(crate::view::agent_view).collect();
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
    writer: &mut wit_bindgen::StreamWriter<Result<WatchEvent, ClientError>>,
    list: &[ModelEntry],
) -> Result<(), ()> {
    let views: Vec<ModelView> = list.iter().map(crate::view::model_view).collect();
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

/// The row at `index` of the selected conversation, told when its view
/// changed: once as the stream opens, then once per move that names it. A
/// move that says the whole conversation moved names every row.
pub fn watch_row(
    agent_id: String,
    index: u64,
) -> Result<wit_bindgen::StreamReader<bool>, ClientError> {
    let client = current_client()?;
    let mut moves = client.watch_moves();
    let selected = SELECTED_AGENT
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone();
    // The moves published are the selected conversation's: a row of another
    // conversation is told nothing but that its stream is open.
    let ours = selected.is_some_and(|selected| selected == agent_id || agent_id.is_empty());
    let (mut writer, reader) = wit_stream::new::<bool>();
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        if writer.write_one(true).await.is_some() {
            return;
        }
        loop {
            let moved = match moves.recv().await {
                Ok(moved) => moved,
                // Behind more moves than the channel holds: one look at the
                // row says what they came to.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => ConversationMove::Whole,
                // The client is gone, and with it its conversation.
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            let named = match &moved {
                ConversationMove::Whole => true,
                ConversationMove::Rows(rows) => rows.changed.contains(&index),
                ConversationMove::Live => false,
            };
            if ours && named && writer.write_one(true).await.is_some() {
                break;
            }
        }
    }));
    Ok(reader)
}

/// The content a draft sends: its words, and each media URL as an image.
fn draft_blocks(draft: &MessageDraft) -> Vec<ContentBlock> {
    let mut blocks = Vec::new();
    let text = draft.text.trim();
    if !text.is_empty() {
        blocks.push(ContentBlock::Text(text.to_string()));
    }
    for url in &draft.media {
        blocks.push(ContentBlock::Image(ImageSource::Url(url.clone())));
    }
    blocks
}

fn agent_self(state: crate::ride::std_workspace::ext::AgentSelf) -> AgentSelf {
    AgentSelf {
        agent_id: state.agent_id,
        name: state.name,
        description: state.description,
        avatar: state.avatar,
        persona: state.persona.map(
            |persona| crate::exports::ride::std_client::view::PersonaView {
                text: persona.text,
                updated_at: persona.updated_at,
            },
        ),
    }
}

/// The command a submitted line names, its arguments and which side answers
/// it. `None` when the line is not a command line.
fn resolve_slash(line: &str, selected: u32) -> Option<SlashAnswer> {
    let (name, args) = slash::parse(line)?;
    let commands = catalog();
    let matched = commands
        .iter()
        .find(|command| command.name == name)
        .or_else(|| {
            commands
                .iter()
                .filter(|command| command.name.starts_with(&name))
                .nth(selected as usize)
        });
    let (name, scope, action) = match matched {
        Some(command) => (command.name.clone(), Some(command.scope), command.action),
        None => (name, None, CommandAction::Agent),
    };
    let joined = if args.is_empty() {
        format!("/{name}")
    } else {
        format!("/{name} {args}")
    };
    Some(SlashAnswer {
        line: joined,
        name,
        args: args.to_string(),
        scope,
        action,
    })
}

/// Run a local slash command against the active agent. The catalog owns the
/// action, so a shell never matches on display names.
async fn run_slash(agent_id: String, line: String) -> Result<(), ClientError> {
    let Some((name, args)) = slash::parse(&line) else {
        return Ok(());
    };
    let first = slash::first_arg(args);
    match name.as_str() {
        "compact" => conversation::set_state(&agent_id, Status::Compacting)
            .await
            .map_err(from_api_err),
        "models" => match first {
            Some(model) => conversation::set_model(&agent_id, model)
                .await
                .map_err(from_api_err),
            None => Ok(()),
        },
        "effort" => {
            let effort = match first {
                Some("default") | None => None,
                other => other,
            };
            conversation::set_effort(&agent_id, effort)
                .await
                .map_err(from_api_err)
        }
        "new" => {
            current_client()?
                .agents
                .create(first.unwrap_or("agent"), None, None)
                .await
                .map_err(from_api_err)?;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Start an agent from a draft: create it, stage any local files, then send the
/// first message. A failed send rolls the new agent back.
async fn start_agent(
    req: StartAgentRequest,
) -> Result<crate::exports::ride::std_client::view::AgentView, ClientError> {
    let client = current_client()?;
    let info = client
        .agents
        .create(&req.name, req.model.as_deref(), req.effort.as_deref())
        .await
        .map_err(from_api_err)?;
    let agent = crate::view::agent_view(&info);
    let draft = staged(&agent.id, req.draft).await?;
    if (!draft.text.trim().is_empty() || !draft.media.is_empty())
        && let Err(err) = send_chat(agent.id.clone(), draft).await
    {
        let _ = client.agents.delete(&agent.id).await;
        return Err(err);
    }
    Ok(agent)
}

/// Sends the draft and answers the selected conversation as it stands once
/// the message is in this client's copy.
async fn send_chat(
    agent_id: String,
    draft: MessageDraft,
) -> Result<Option<ConversationSnapshot>, ClientError> {
    let client = current_client()?;
    let draft = staged(&agent_id, draft).await?;
    let content = draft_blocks(&draft);
    chat(&client, &agent_id, content).await?;
    client.refresh_pending(&agent_id).await;
    Ok(current_conversation(
        client.conversation().borrow().as_ref(),
    ))
}

/// Sends `content` to the conversation as this client's turn: the pictures it
/// carries are kept as files first, and the entry's metadata is offered to the
/// bus so a listener may fill in who sent it.
async fn chat(
    client: &DaemonClient,
    agent_id: &str,
    content: Vec<ContentBlock>,
) -> Result<(), ClientError> {
    let mut content = content;
    for block in &mut content {
        if let ContentBlock::Image(source) = block
            && let Some(kept) = client.media.keep(agent_id, source).await
        {
            *source = kept;
        }
    }
    let mut entry = conversation::entry(Role::User, content);
    entry.extra = enriched(agent_id, &entry.id.to_string()).await;
    conversation::ask_with_turn(agent_id, entry)
        .await
        .map_err(from_api_err)?;
    Ok(())
}

/// The metadata an entry carries, as the bus fills it in: the machine module
/// there names the source, this machine's URL and the time. Going out through
/// the chain is what lets a listener see and patch the frame.
async fn enriched(agent_id: &str, entry_id: &str) -> Extra {
    let frame = crate::ride::std_workspace::ext::PromptExtraFrame {
        agent_id: agent_id.to_string(),
        entry_id: entry_id.to_string(),
        extra_json: Some(serde_json::to_string(&Extra::new()).unwrap_or_default()),
    };
    let Ok(frame_bytes) = serde_json::to_vec(&frame) else {
        return Extra::new();
    };
    let ctx = crate::ride::kernel::ride_network_host::Context::new();
    ctx.set_value("frame", &frame_bytes);
    ctx.set_value("optional", b"1".as_slice());
    if crate::ride::kernel::ride_network_host::emit("ride-std::ext::prompt-extra".to_string(), &ctx)
        .await
        .is_err()
    {
        return Extra::new();
    }
    ctx.get_value("response")
        .and_then(|raw| {
            serde_json::from_slice::<crate::ride::std_workspace::ext::PromptExtraFrame>(&raw).ok()
        })
        .and_then(|enriched| serde_json::from_str(&enriched.extra_json.unwrap_or_default()).ok())
        .unwrap_or_default()
}

/// The draft with every local file it names staged under `agent_id`: a
/// reference or a remote URL is sent as it is, a path is uploaded first.
async fn staged(agent_id: &str, mut draft: MessageDraft) -> Result<MessageDraft, ClientError> {
    let mut urls = Vec::with_capacity(draft.media.len());
    for item in draft.media {
        if item.starts_with("asset:") || item.starts_with("http://") || item.starts_with("https://")
        {
            urls.push(item);
        } else {
            urls.push(upload_media(agent_id.to_string(), item).await?);
        }
    }
    draft.media = urls;
    Ok(draft)
}

/// Stage bytes that arrived with the call, not through a host temp file.
pub async fn upload_media_bytes(scope: String, bytes: Vec<u8>) -> Result<String, ClientError> {
    current_client()?
        .media
        .upload_bytes(&scope, bytes)
        .await
        .map_err(from_api_err)
}

async fn upload_media(scope: String, source_path: String) -> Result<String, ClientError> {
    let path = std::path::PathBuf::from(crate::ride::kernel::sys::host_fs_path(&source_path));
    current_client()?
        .media
        .upload(&scope, &path)
        .await
        .map_err(from_api_err)
}

impl crate::exports::ride::std_client::session::Guest for crate::ClientComponent {
    async fn init(url: String) -> Result<String, ClientError> {
        crate::client::init(url).await
    }

    async fn select(agent_id: String) -> Result<(), ClientError> {
        crate::client::select(agent_id).await
    }

    async fn unselect() -> Result<(), ClientError> {
        crate::client::unselect().await
    }

    async fn watch()
    -> Result<wit_bindgen::StreamReader<Result<WatchEvent, ClientError>>, ClientError> {
        crate::client::watch()
    }

    async fn watch_row(
        agent_id: String,
        index: u64,
    ) -> Result<wit_bindgen::StreamReader<bool>, ClientError> {
        crate::client::watch_row(agent_id, index)
    }
}

impl crate::exports::ride::std_client::api::Guest for crate::ClientComponent {
    async fn send_chat(
        agent_id: String,
        draft: MessageDraft,
    ) -> Result<Option<ConversationSnapshot>, ClientError> {
        crate::client::send_chat(agent_id, draft).await
    }

    async fn interrupt(agent_id: String) -> Result<(), ClientError> {
        conversation::set_state(&agent_id, Status::Interrupted)
            .await
            .map_err(from_api_err)
    }

    async fn compact(agent_id: String) -> Result<(), ClientError> {
        conversation::set_state(&agent_id, Status::Compacting)
            .await
            .map_err(from_api_err)
    }

    async fn withdraw(agent_id: String) -> Result<Option<MessageDraft>, ClientError> {
        let client = current_client()?;
        let item = conversation::withdraw(&agent_id)
            .await
            .map_err(from_api_err)?;
        let withdrawn = item.as_ref().map(conversation::take_back);
        client.refresh_pending(&agent_id).await;
        Ok(withdrawn)
    }

    async fn prompt_at(agent_id: String, index: u64) -> Result<Option<PromptView>, ClientError> {
        crate::client::prompt_at(agent_id, index).await
    }

    async fn run_slash(agent_id: String, line: String) -> Result<(), ClientError> {
        crate::client::run_slash(agent_id, line).await
    }

    async fn resolve_slash(
        line: String,
        selected: u32,
    ) -> Result<Option<SlashAnswer>, ClientError> {
        Ok(crate::client::resolve_slash(&line, selected))
    }

    async fn start_agent(
        req: StartAgentRequest,
    ) -> Result<crate::exports::ride::std_client::view::AgentView, ClientError> {
        crate::client::start_agent(req).await
    }

    async fn create_agent(
        req: CreateAgentRequest,
    ) -> Result<crate::exports::ride::std_client::view::AgentView, ClientError> {
        let info = current_client()?
            .agents
            .create(&req.name, req.model.as_deref(), req.effort.as_deref())
            .await
            .map_err(from_api_err)?;
        Ok(crate::view::agent_view(&info))
    }

    async fn get_agent(
        id: String,
    ) -> Result<crate::exports::ride::std_client::view::AgentView, ClientError> {
        let info = current_client()?
            .agents
            .get(&id)
            .await
            .map_err(from_api_err)?;
        Ok(crate::view::agent_view(&info))
    }

    async fn delete_agent(id: String) -> Result<Vec<String>, ClientError> {
        let client = current_client()?;
        let removed = client.agents.delete(&id).await.map_err(from_api_err)?;
        client.forget(&id).await;
        Ok(removed)
    }

    async fn self_state(id: String) -> Result<AgentSelf, ClientError> {
        let state = current_client()?
            .agents
            .self_state(&id)
            .await
            .map_err(from_api_err)?;
        Ok(agent_self(state))
    }

    async fn set_model(assignment: ModelAssignment) -> Result<(), ClientError> {
        conversation::set_model(&assignment.agent_id, &assignment.model)
            .await
            .map_err(from_api_err)
    }

    async fn set_effort(assignment: EffortAssignment) -> Result<(), ClientError> {
        conversation::set_effort(&assignment.agent_id, assignment.effort.as_deref())
            .await
            .map_err(from_api_err)
    }

    async fn export_bundle(agent_id: String) -> Result<Vec<u8>, ClientError> {
        crate::client::export_bundle_bytes(&agent_id).await
    }

    async fn import_bundle(bytes: Vec<u8>) -> Result<ImportSummary, ClientError> {
        crate::client::import_bundle_bytes(bytes).await
    }

    async fn meta() -> Result<ClientMeta, ClientError> {
        Ok(ClientMeta {
            efforts: Effort::ALL.iter().map(|e| e.name().to_string()).collect(),
            api_types: ApiType::ALL.iter().map(|a| a.name().to_string()).collect(),
            default_api_type: ApiType::default().name().to_string(),
        })
    }

    async fn config_issues(raw_config: String) -> Result<Vec<String>, ClientError> {
        crate::client::config_issues(raw_config)
    }

    async fn get_config() -> Result<String, ClientError> {
        let config = current_client()?
            .agents
            .config()
            .await
            .map_err(from_api_err)?;
        serde_json::to_string(&config).map_err(|e| invalid_err(e.to_string()))
    }

    async fn save_config(patch: String) -> Result<Vec<ModelView>, ClientError> {
        let patch: RideConfigPatch =
            serde_json::from_str(&patch).map_err(|e| invalid_err(e.to_string()))?;
        let models = current_client()?
            .agents
            .save_config(&patch)
            .await
            .map_err(from_api_err)?;
        Ok(models.iter().map(crate::view::model_view).collect())
    }

    async fn reload_config() -> Result<ReloadOutcome, ClientError> {
        let models = current_client()?
            .agents
            .reload()
            .await
            .map_err(from_api_err)?;
        Ok(ReloadOutcome {
            summary: ModelEntry::summary(&models),
            models: models.iter().map(crate::view::model_view).collect(),
        })
    }

    async fn export_settings() -> Result<String, ClientError> {
        current_client()?
            .agents
            .export_settings()
            .await
            .map_err(from_api_err)
    }

    async fn import_settings(raw: String) -> Result<Vec<ModelView>, ClientError> {
        let models = current_client()?
            .agents
            .import_settings(&raw)
            .await
            .map_err(from_api_err)?;
        Ok(models.iter().map(crate::view::model_view).collect())
    }

    async fn upload_media_bytes(
        upload: MediaUploadBytes,
        bytes: Vec<u8>,
    ) -> Result<String, ClientError> {
        crate::client::upload_media_bytes(upload.scope, bytes).await
    }

    async fn media_size(scope: String, path: String) -> Result<Option<(u32, u32)>, ClientError> {
        crate::client::media_size(scope, path)
    }

    async fn media_path(scope: String, path: String) -> Result<String, ClientError> {
        crate::client::media_path(scope, path).await
    }

    async fn media_ok(path: String) -> Result<bool, ClientError> {
        Ok(crate::protocol::wire::is_safe_relative(&path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_401_becomes_unauthorized_whatever_its_code() {
        let error = to_client_error(Failure::new("auth", "sign in").with_status(401));
        assert_eq!(error, ClientError::Unauthorized("sign in".into()));
    }

    #[test]
    fn known_codes_keep_their_typed_variant() {
        assert_eq!(
            to_client_error(Failure::new("agent_busy", "running")),
            ClientError::AgentBusy("running".into())
        );
        assert_eq!(
            to_client_error(Failure::new("api", "bad gateway").with_status(502)),
            ClientError::Api(ClientApiError {
                status: 502,
                message: "bad gateway".into(),
            })
        );
    }

    #[test]
    fn an_unknown_code_keeps_its_status_and_detail() {
        let error = to_client_error(
            Failure::new("third_party_bundle", "refused")
                .with_status(418)
                .with_detail("peer-7"),
        );
        assert_eq!(
            error,
            ClientError::Other(ExternalError {
                code: "third_party_bundle".into(),
                message: "refused".into(),
                status: Some(418),
                detail: Some("peer-7".into()),
            })
        );
    }
}
