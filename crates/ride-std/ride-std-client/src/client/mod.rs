//! Complete Wasm client runtime (`ModuleTarget::Client`) executing inside
//! `ride-kernel` (Wasmtime 50).
//!
//! Hosts `DaemonClient`, the `Cache` of what this side has read, `row::row`
//! semantic projection, `/slash` command resolution, and client-side tool
//! dispatch without any native linkage in TUI (`ride-ratatui`) or GUI
//! (`ride-tauri`). The conversation itself is the persistence module's copy,
//! The Peer conversation replica lives in `crate::sync`. A screen drives all of it
//! through the typed `ride:std-client/{session,api,view}` interfaces — no JSON
//! envelope, no slice channel.

pub mod api_error;
pub mod cache;
pub mod conversation;
pub mod daemon_client;
pub mod domains;
pub mod media;
pub mod rpc_bridge;
pub mod session;

use crate::client::api_error::ApiError;
use crate::client::conversation::Snapshot;
use crate::client::daemon_client::DaemonClient;
use crate::exports::ride::std_client::view::{
    CommandAction, ConversationMove, ConversationSnapshot, ConversationStep, CreateAgentRequest,
    EffortAssignment, ExtHttpCall, ExtHttpReply, MediaUploadBytes, MessageDraft, ModelAssignment,
    ModelView, PromptView, ReloadOutcome, SlashAnswer, StartAgentRequest, WatchEvent,
};
use crate::protocol::wire::Failure;
use crate::ride::std_provider::types::{ContentBlock, ImageSource};
use crate::view::slash::{self, catalog};
use crate::view::{AgentInfo, ModelEntry};
use crate::{ClientApiError, ClientError, ExternalError, wit_stream};
use std::sync::{LazyLock, RwLock};

pub(crate) static CLIENT: LazyLock<RwLock<Option<DaemonClient>>> =
    LazyLock::new(|| RwLock::new(None));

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

pub(crate) fn from_api_err(err: ApiError) -> ClientError {
    to_client_error(err.failure())
}

fn invalid_err(msg: impl Into<String>) -> ClientError {
    ClientError::InvalidRequest(msg.into())
}

/// The row at `index` of `agent_id`'s conversation, projected for a screen:
/// one record read from the copy the persistence module holds, and the results
/// its calls answered. `None` at an index that holds an absorbed tool-result
/// record.
pub(crate) async fn prompt_at(
    agent_id: String,
    index: u64,
) -> Result<Option<PromptView>, ClientError> {
    let client = current_client()?;
    let agent_id = if agent_id.is_empty() {
        client.selected().unwrap_or_default()
    } else {
        agent_id
    };
    let reply = conversation::rows(&agent_id, index as usize)
        .await
        .map_err(from_api_err)?;
    Ok(conversation::row_view(&client.media_cache, &agent_id, index as usize, reply).await)
}

async fn init(url: String) -> Result<String, ClientError> {
    let client = DaemonClient::new(url);
    let url = client.url().to_string();
    *CLIENT.write().unwrap_or_else(|e| e.into_inner()) = Some(client);
    Ok(url)
}

pub fn watch() -> Result<wit_bindgen::StreamReader<Result<WatchEvent, ClientError>>, ClientError> {
    let client = current_client()?;
    let (mut writer, reader) = wit_stream::new::<Result<WatchEvent, ClientError>>();
    let mut agents = client.agent_list();
    let mut models = client.models();
    let mut errors = client.errors();
    let mut held = client.conversation();
    let mut moves = client.watch_moves();

    let mut ext_changed = crate::view::slots::subscribe_ext_changed();

    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        let init_agents = agents.borrow_and_update().clone();
        if let Some(list) = init_agents
            && write_agents(&mut writer, client.selected().as_deref(), &list)
                .await
                .is_err()
        {
            return;
        }
        let init_models = models.borrow_and_update().clone();
        if let Some(list) = init_models
            && write_models(&mut writer, &list).await.is_err()
        {
            return;
        }

        let mut cmds = catalog();
        cmds.extend(crate::view::slots::gather_commands().await);
        if writer
            .write_one(Ok(WatchEvent::Commands(cmds)))
            .await
            .is_some()
        {
            return;
        }
        let init_raw_agents = agents.borrow().clone().unwrap_or_default();
        let init_chrome =
            crate::view::slots::gather_chrome(client.selected().as_deref(), &init_raw_agents).await;
        if writer
            .write_one(Ok(WatchEvent::Chrome(init_chrome)))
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
                        && write_agents(&mut writer, client.selected().as_deref(), &list).await.is_err()
                    {
                        break;
                    }
                }
                Ok(()) = ext_changed.recv() => {
                    let mut cmds = catalog();
                    cmds.extend(crate::view::slots::gather_commands().await);
                    if writer.write_one(Ok(WatchEvent::Commands(cmds))).await.is_some() {
                        break;
                    }
                    let raw = agents.borrow().clone().unwrap_or_default();
                    let chrome =
                        crate::view::slots::gather_chrome(client.selected().as_deref(), &raw).await;
                    if writer.write_one(Ok(WatchEvent::Chrome(chrome))).await.is_some() {
                        break;
                    }
                    if !raw.is_empty()
                        && write_agents(&mut writer, client.selected().as_deref(), &raw).await.is_err()
                    {
                        break;
                    }
                    let snapshot = current_conversation(held.borrow().as_ref());
                    if writer
                        .write_one(Ok(WatchEvent::Conversation(ConversationStep {
                            snapshot,
                            moved: ConversationMove::Whole,
                        })))
                        .await
                        .is_some()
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
                    let is_whole = matches!(moved, ConversationMove::Whole);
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
                    if is_whole {
                        let raw = agents.borrow().clone().unwrap_or_default();
                        if write_chrome_and_panels(&mut writer, client.selected().as_deref(), &raw)
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        }
    }));
    Ok(reader)
}

pub(crate) fn current_conversation(held: Option<&Snapshot>) -> Option<ConversationSnapshot> {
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

async fn write_chrome_and_panels(
    writer: &mut wit_bindgen::StreamWriter<Result<WatchEvent, ClientError>>,
    selected: Option<&str>,
    list: &[AgentInfo],
) -> Result<(), ()> {
    let chrome = crate::view::slots::gather_chrome(selected, list).await;
    if writer
        .write_one(Ok(WatchEvent::Chrome(chrome)))
        .await
        .is_some()
    {
        return Err(());
    }
    let panels = crate::view::slots::gather_panels(selected, list).await;
    if writer
        .write_one(Ok(WatchEvent::Panels(panels)))
        .await
        .is_some()
    {
        Err(())
    } else {
        Ok(())
    }
}

async fn write_agents(
    writer: &mut wit_bindgen::StreamWriter<Result<WatchEvent, ClientError>>,
    selected: Option<&str>,
    list: &[AgentInfo],
) -> Result<(), ()> {
    let views = crate::view::slots::build_agent_views(selected, list).await;
    if writer
        .write_one(Ok(WatchEvent::Agents(views)))
        .await
        .is_some()
    {
        return Err(());
    }
    let panels = crate::view::slots::gather_panels(selected, list).await;
    if writer
        .write_one(Ok(WatchEvent::Panels(panels)))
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
    let selected = client.selected();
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

/// The command a submitted line names, its arguments and which side answers
/// it. `None` when the line is not a command line.
pub(crate) fn resolve_slash_with(
    line: &str,
    selected: u32,
    commands: &[crate::SlashCommand],
) -> Option<SlashAnswer> {
    let (name, args) = slash::parse(line)?;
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

pub(crate) async fn resolve_slash(line: &str, selected: u32) -> Option<SlashAnswer> {
    let _ = slash::parse(line)?;
    let mut commands = catalog();
    commands.extend(crate::view::slots::gather_commands().await);
    resolve_slash_with(line, selected, &commands)
}

/// Run a local slash command against the active agent. The catalog owns the
/// action, so a shell never matches on display names.
async fn run_slash(agent_id: String, line: String) -> Result<(), ClientError> {
    let Some((name, args)) = slash::parse(&line) else {
        return Ok(());
    };
    let first = slash::first_arg(args);
    let client = current_client()?;
    match name.as_str() {
        "compact" => client.agents.compact(&agent_id).await.map_err(from_api_err),
        "models" => match first {
            Some(model) => client
                .agents
                .set_model(&agent_id, model)
                .await
                .map(|_| ())
                .map_err(from_api_err),
            None => Ok(()),
        },
        "effort" => {
            let effort = match first {
                Some("default") | None => None,
                other => other,
            };
            client
                .agents
                .set_effort(&agent_id, effort)
                .await
                .map(|_| ())
                .map_err(from_api_err)
        }
        "new" => {
            client
                .agents
                .create(first.unwrap_or("agent"), None, None)
                .await
                .map_err(from_api_err)?;
            Ok(())
        }
        other => {
            let _ =
                crate::view::slots::run_ext_command(Some(&agent_id), other, args, &line).await?;
            Ok(())
        }
    }
}

/// Start an agent from a draft: create it, stage any local files, then send the
/// first message. A failed send rolls the new agent back.
pub(crate) async fn start_agent(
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
        let _ = delete_agent_by_id(&client, agent.id.clone()).await;
        return Err(err);
    }
    let _ = client.select(&agent.id).await;
    Ok(agent)
}

/// Sends the draft and answers the selected conversation as it stands once
/// the message is in this client's copy.
pub(crate) async fn send_chat(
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
/// carries are kept as files first, and the incoming message is offered to the
/// bus on `ride-std::ext::prompt-ingest` so extensions may enrich it.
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
    let content = ingested(agent_id, content).await;
    client
        .agents
        .send_message(agent_id, &content)
        .await
        .map_err(from_api_err)?;
    Ok(())
}

/// Offers the outgoing client turn to `ride-std::ext::prompt-ingest` so client
/// extensions can attach `info` blocks before sending.
async fn ingested(agent_id: &str, content: Vec<ContentBlock>) -> Vec<ContentBlock> {
    let request = crate::ride::std_agent::ext::PromptIngestRequest {
        agent_id: agent_id.to_string(),
        content: content.clone(),
        extra_json: None,
        notification: false,
    };
    let Ok(request_bytes) = serde_json::to_vec(&request) else {
        return content;
    };
    let Ok(contributions) = crate::ride::kernel::bus::gather(
        "ghcr.io/sheason2019/ride-api/agent#ext/prompt-ingest".to_string(),
        request_bytes,
        None,
    )
    .await
    else {
        return content;
    };
    let mut prefix: Vec<ContentBlock> = Vec::new();
    for c in contributions {
        let Ok(raw) = c.outcome else { continue };
        if raw.is_empty() {
            continue;
        }
        let Ok(resp) =
            serde_json::from_slice::<crate::ride::std_agent::ext::PromptIngestResponse>(&raw)
        else {
            continue;
        };
        for block in resp.content {
            if !prefix.contains(&block) && !content.contains(&block) {
                prefix.push(block);
            }
        }
    }
    prefix.extend(content);
    prefix
}

/// Stage any inline `data:` attachments into `agent_id`'s media store; reject raw paths
/// so the client module stays free of host filesystem permissions.
async fn staged(agent_id: &str, mut draft: MessageDraft) -> Result<MessageDraft, ClientError> {
    let client = current_client()?;
    let mut urls = Vec::with_capacity(draft.media.len());
    for item in draft.media {
        if item.starts_with("asset:") || item.starts_with("http://") || item.starts_with("https://")
        {
            urls.push(item);
        } else if let Some((_, payload)) = item
            .strip_prefix("data:")
            .and_then(|rest| rest.split_once(";base64,"))
        {
            let bytes = crate::protocol::wire::decode_bytes(payload).map_err(|failure| {
                from_api_err(ApiError::Api {
                    status: 400,
                    failure,
                })
            })?;
            let uploaded = client
                .media
                .upload_bytes(agent_id, bytes)
                .await
                .map_err(from_api_err)?;
            urls.push(uploaded);
        } else {
            return Err(invalid_err(
                "local attachment paths must be uploaded by the host shell",
            ));
        }
    }
    draft.media = urls;
    Ok(draft)
}

impl crate::exports::ride::std_client::session::Guest for crate::ClientComponent {
    async fn init(url: String) -> Result<String, ClientError> {
        crate::client::init(url).await
    }

    async fn select(agent_id: String) -> Result<(), ClientError> {
        current_client()?
            .select(&agent_id)
            .await
            .map_err(from_api_err)
    }

    async fn unselect() -> Result<(), ClientError> {
        current_client()?.unselect().await.map_err(from_api_err)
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
        current_client()?
            .agents
            .interrupt(&agent_id)
            .await
            .map_err(from_api_err)
    }

    async fn compact(agent_id: String) -> Result<(), ClientError> {
        current_client()?
            .agents
            .compact(&agent_id)
            .await
            .map_err(from_api_err)
    }

    async fn withdraw(
        agent_id: String,
        item_id: Option<String>,
    ) -> Result<Option<MessageDraft>, ClientError> {
        let client = current_client()?;
        let item = client
            .agents
            .withdraw(&agent_id, item_id.as_deref())
            .await
            .map_err(from_api_err)?;
        let withdrawn = item.as_ref().map(conversation::take_back);
        client.refresh_pending(&agent_id).await;
        Ok(withdrawn)
    }

    async fn send_inbox_now(agent_id: String, item_id: String) -> Result<(), ClientError> {
        let client = current_client()?;
        client
            .agents
            .send_now(&agent_id, &item_id)
            .await
            .map_err(from_api_err)?;
        client.refresh_pending(&agent_id).await;
        Ok(())
    }

    async fn prompt_at(agent_id: String, index: u64) -> Result<Option<PromptView>, ClientError> {
        crate::client::prompt_at(agent_id, index).await
    }

    async fn run_slash(agent_id: String, line: String) -> Result<(), ClientError> {
        crate::client::run_slash(agent_id, line).await
    }

    async fn run_panel_action(row_id: String, action: String) -> Result<(), ClientError> {
        let selected = current_client().ok().and_then(|c| c.selected());
        let _ = crate::view::slots::run_panel_action(selected.as_deref(), &row_id, &action).await?;
        Ok(())
    }

    async fn resolve_slash(
        line: String,
        selected: u32,
    ) -> Result<Option<SlashAnswer>, ClientError> {
        Ok(crate::client::resolve_slash(&line, selected).await)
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

    async fn delete_agent(id: String) -> Result<String, ClientError> {
        let client = current_client()?;
        delete_agent_by_id(&client, id).await
    }

    async fn ext_http(req: ExtHttpCall) -> Result<ExtHttpReply, ClientError> {
        current_client()?
            .agents
            .ext_http(req)
            .await
            .map_err(from_api_err)
    }

    async fn set_model(assignment: ModelAssignment) -> Result<(), ClientError> {
        current_client()?
            .agents
            .set_model(&assignment.agent_id, &assignment.model)
            .await
            .map(|_| ())
            .map_err(from_api_err)
    }

    async fn set_effort(assignment: EffortAssignment) -> Result<(), ClientError> {
        current_client()?
            .agents
            .set_effort(&assignment.agent_id, assignment.effort.as_deref())
            .await
            .map(|_| ())
            .map_err(from_api_err)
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

    async fn upload_media_bytes(
        upload: MediaUploadBytes,
        bytes: Vec<u8>,
    ) -> Result<String, ClientError> {
        current_client()?
            .media
            .upload_bytes(&upload.scope, bytes)
            .await
            .map_err(from_api_err)
    }

    async fn media_size(scope: String, path: String) -> Result<Option<(u32, u32)>, ClientError> {
        Ok(current_client()?.media_cache.size(&scope, &path))
    }

    async fn media_path(scope: String, path: String) -> Result<String, ClientError> {
        let kept = current_client()?
            .media
            .path(&scope, &path)
            .await
            .map_err(from_api_err)?;
        Ok(kept.to_string_lossy().into_owned())
    }

    async fn media_ok(path: String) -> Result<bool, ClientError> {
        Ok(crate::protocol::wire::is_safe_relative(&path))
    }
}

pub(crate) async fn delete_agent_by_id(
    client: &DaemonClient,
    id: String,
) -> Result<String, ClientError> {
    let removed = match client.agents.delete(&id).await.map_err(from_api_err) {
        Ok(removed) => removed,
        Err(ClientError::UnknownAgent(_)) => id.clone(),
        Err(err) => return Err(err),
    };
    client.forget(&removed).await;
    if removed != id {
        client.forget(&id).await;
    }
    Ok(removed)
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
