//! The Flutter view's whole Rust side: the Wasm-backed daemon client, the
//! streams it forwards as they are, and the commands a screen sends back. What
//! a screen draws is shaped in Dart; nothing here folds a stream.

use std::sync::{Arc, Mutex};

use crate::bundles::BundleReply;
use crate::frb_generated::StreamSink;
use flutter_rust_bridge::frb;
use futures::StreamExt;
use ride_std_types::ConversationMove;
use ride_std_types::DaemonClient;
use ride_std_types::view::{
    ChatPart, ImageAttachment, ModelView, NoticePart, PromptRole, PromptView, SenderView,
    SlashCommand, ThinkingPart, ToolPart, ToolStatus, VideoPart,
};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::watch;
use uuid::Uuid;

/// A daemon failure as the Flutter layer receives it: the daemon's stable
/// code and fields, mirrored by FRB into a Dart exception.
#[derive(Debug, Clone)]
pub struct Failure {
    pub code: String,
    pub message: String,
    pub status: Option<u16>,
    pub detail: Option<String>,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

impl Failure {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: "invalid_request".into(),
            message: message.into(),
            status: None,
            detail: None,
        }
    }
}

impl From<serde_json::Error> for Failure {
    fn from(err: serde_json::Error) -> Self {
        Failure::invalid(err.to_string())
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::invalid(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Failure::invalid(message)
    }
}

pub struct Gui {
    pub(crate) inner: Arc<Inner>,
}

impl Drop for Gui {
    fn drop(&mut self) {
        self.stop();
    }
}

#[frb(ignore)]
pub(crate) struct Inner {
    pub(crate) client: DaemonClient,
    handle: Handle,
    sink: Mutex<Option<StreamSink<String>>>,
    /// The agent the chat shows.
    selected: Mutex<Option<String>>,
    /// The sub-agent that selection names, when it is one. An open sub-agent
    /// has a listing row too, but a selection outlives a quiet runtime.
    sub_selected: Mutex<Option<String>>,
    /// Tells the forwarding tasks that the screen is done with this client.
    stopped: watch::Sender<bool>,
}

/// The preferences a screen opens on, as JSON: the saved appearance, the
/// daemons this client has connected to, and the one it last used.
#[frb(sync)]
pub fn load_prefs() -> Result<String, Failure> {
    crate::prefs::load_prefs()
}

/// Writes one appearance preference.
#[frb(sync)]
pub fn save_pref(name: String, value: String) -> Result<(), Failure> {
    crate::prefs::save_pref(name, value)
}

/// Says what the platform's own API calls this machine — Android's
/// `ANDROID_ID`, iOS's `identifierForVendor` — before any connection is
/// made, for no file under the system holds either and Rust cannot read
/// them alone. First call wins; call it before the first daemon client.
#[frb(sync)]
pub fn declare_machine(identifier: String) {
    ride_kernel::declare_machine(identifier);
}

/// Puts `url` at the front of the daemon history; answers it as JSON.
#[frb(sync)]
pub fn remember_daemon(url: String, token: Option<String>) -> Result<String, Failure> {
    crate::prefs::remember_daemon(url, token)
}

/// Drops `url` from the daemon history; answers it as JSON.
#[frb(sync)]
pub fn forget_daemon(url: String) -> Result<String, Failure> {
    crate::prefs::forget_daemon(url)
}

/// The daemon address a typed value names: a bare host takes the scheme the
/// machine it names implies.
#[frb(sync)]
pub fn daemon_url(raw: String) -> Result<String, Failure> {
    ride_kernel::daemon_url(&raw).map_err(Failure::invalid)
}

/// Whether `url` names this machine.
#[frb(sync)]
pub fn daemon_is_loopback(url: String) -> bool {
    ride_kernel::is_loopback(&url)
}

/// The token `url` was last issued, when this client keeps one.
#[frb(sync)]
pub fn daemon_token(url: String) -> Result<Option<String>, Failure> {
    crate::prefs::token_for(&url)
}

/// Put the app's bundled `ride-std` engine where the kernel loads it. Dart
/// extracts the packed `bundle.json` + wasm assets to `asset_dir` on first run
/// (or version change) and calls this before [`start`]. Idempotent: an identical
/// version already on disk is left alone.
#[frb(sync)]
pub fn seed_bundle(asset_dir: String) -> Result<(), Failure> {
    let paths = ride_kernel::RidePaths::default();
    ride_kernel::bundle::seed_bundle_from_dir(&paths, std::path::Path::new(&asset_dir)).map_err(
        |message| Failure {
            code: "bundle_seed".into(),
            message,
            status: None,
            detail: None,
        },
    )
}

/// Starts a GUI on a daemon: one embedded here when no URL is given.
pub async fn start(url: Option<String>, token: Option<String>) -> Result<Gui, Failure> {
    let base = match url {
        Some(url) if !url.is_empty() => url,
        _ => ride_kernel::Daemon::embedded().await?,
    };
    let client = match token {
        Some(token) if !token.is_empty() => DaemonClient::with_token(base, token),
        _ => DaemonClient::new(base),
    };
    let (stopped, _) = watch::channel(false);
    Ok(Gui {
        inner: Arc::new(Inner {
            client,
            handle: Handle::current(),
            sink: Mutex::new(None),
            selected: Mutex::new(None),
            sub_selected: Mutex::new(None),
            stopped,
        }),
    })
}

pub async fn probe(url: String, token: Option<String>) -> Result<(), Failure> {
    DaemonClient::probe(&url, token.as_deref())
        .await
        .map_err(Failure::from)
}

pub async fn login(url: String, secret: String) -> Result<String, Failure> {
    DaemonClient::login(&url, &secret)
        .await
        .map_err(Failure::from)
}

impl Gui {
    pub fn url(&self) -> String {
        self.inner.client.url().to_string()
    }

    /// The local file `path` names under `context`, fetched and kept on first
    /// use: a screen draws its images from the file, not from the daemon.
    pub async fn media_path(&self, context: String, path: String) -> Result<String, Failure> {
        let kept = self
            .inner
            .client
            .media_path(&context, &path)
            .await
            .map_err(Failure::from)?;
        Ok(kept.to_string_lossy().into_owned())
    }

    /// The size of media `path` under `context`, read from the file this
    /// client keeps when it has it: a picture's box is reserved before its
    /// bytes are drawn.
    #[frb(sync)]
    pub fn media_size(&self, context: String, path: String) -> Option<Vec<u32>> {
        let (width, height) = self.inner.client.media_size(&context, &path)?;
        Some(vec![width, height])
    }

    /// The conversation a screen draws: the one selection both the screen
    /// and this bridge read, not a copy either keeps on its own.
    #[frb(sync)]
    pub fn selected(&self) -> Option<String> {
        let id = self
            .inner
            .selected
            .lock()
            .ok()
            .and_then(|selected| selected.clone())?;
        let agents = self.inner.client.agent_list();
        let agents = agents.borrow();
        let in_agents = agents
            .as_ref()
            .is_some_and(|list| list.iter().any(|info| info.id == id));
        if in_agents {
            return Some(id);
        }
        let sub = self
            .inner
            .sub_selected
            .lock()
            .ok()
            .and_then(|sub| sub.clone());
        if sub.as_deref() == Some(id.as_str()) {
            return Some(id);
        }
        if agents.is_some() {
            return None;
        }
        Some(id)
    }

    /// Selects `id` for the screen and the streams this bridge holds.
    #[frb(sync)]
    pub fn select(&self, id: String) {
        if let Ok(mut selected) = self.inner.selected.lock() {
            *selected = Some(id.clone());
        }
        if let Ok(mut sub) = self.inner.sub_selected.lock() {
            *sub = None;
        }
        self.inner.client.select(&id);
    }

    /// Opens a sub-agent's conversation — the one a delegate task names. The
    /// listing carries its row while its runtime is open; a selection is what
    /// keeps it open, so a row outlives the quiet.
    pub async fn open_sub_agent(&self, id: String) -> Result<String, Failure> {
        let agent = self.inner.client.get_agent(&id).await?;
        if agent.parent_id.is_none() {
            return Err(Failure::invalid("this agent is not a sub-agent"));
        }
        if let Ok(mut selected) = self.inner.selected.lock() {
            *selected = Some(id.clone());
        }
        if let Ok(mut sub) = self.inner.sub_selected.lock() {
            *sub = Some(id.clone());
        }
        self.inner.client.select(&id);
        Ok(serde_json::to_string(&agent).expect("an agent is JSON"))
    }

    /// Leaves the open conversation.
    #[frb(sync)]
    pub fn unselect(&self) {
        if let Ok(mut selected) = self.inner.selected.lock() {
            *selected = None;
        }
        if let Ok(mut sub) = self.inner.sub_selected.lock() {
            *sub = None;
        }
        self.inner.client.unselect();
    }

    /// Redials the daemon and reopens every stream, from the version this
    /// client's copy stands at: what a shell says when the process comes back
    /// from a suspend, whose socket never reported the failure.
    #[frb(sync)]
    pub fn reconnect(&self) {
        self.inner.client.reconnect();
    }

    /// Everything wrong with `config`, as JSON issues a screen localizes:
    /// the same list the daemon refuses a save on.
    #[frb(sync)]
    pub fn config_issues(&self, config: String) -> Result<String, Failure> {
        self.inner
            .client
            .config_issues(&config)
            .map_err(Failure::from)
    }

    /// Every thinking effort, lowest first: the capability table a form
    /// offers.
    #[frb(sync)]
    pub fn efforts(&self) -> Vec<String> {
        self.inner.client.meta().efforts.clone()
    }

    /// Every wire protocol a provider may name, in the order a form offers
    /// them, and the one a new provider starts on.
    #[frb(sync)]
    pub fn api_types(&self) -> Vec<String> {
        self.inner.client.meta().api_types.clone()
    }

    #[frb(sync)]
    pub fn default_api_type(&self) -> String {
        self.inner.client.meta().default_api_type.clone()
    }

    /// Whether `path` is a media path that stays under its owner.
    #[frb(sync)]
    pub fn media_ok(&self, path: String) -> bool {
        self.inner.client.media_ok(&path)
    }

    /// The command a submitted line names and which side answers it, as
    /// JSON: what the menu spells out, else the `selected` match. None when
    /// the line is no command line.
    #[frb(sync)]
    pub fn resolve_slash(&self, line: String, selected: u32) -> Option<String> {
        self.inner
            .client
            .resolve_slash(&line, selected as usize)
            .map(|(raw, _)| raw)
    }

    /// How many rows the selected conversation lists.
    #[frb(sync)]
    pub fn row_count(&self) -> u32 {
        let history = self.inner.client.history();
        let held = history.borrow();
        held.as_ref()
            .map(|replica| replica.row_len() as u32)
            .unwrap_or(0)
    }

    /// Row `index` of the selected conversation, shaped for a screen.
    #[frb(sync)]
    pub fn row(&self, index: u32) -> Option<RowView> {
        let agent = self.inner.selected.lock().ok()?.clone()?;
        let row = self.inner.client.prompt_at(&agent, index as usize)?;
        let id = Uuid::parse_str(&row.id).ok()?;
        Some(RowView {
            client: self.inner.client.clone(),
            agent,
            id,
            index: index as usize,
            handle: self.inner.handle.clone(),
        })
    }

    /// The live state beside the selected conversation's rows, as JSON: what
    /// the agent is doing, the inbox, the questions and the running calls.
    #[frb(sync)]
    pub fn live_state(&self) -> String {
        let history = self.inner.client.history();
        let held = history.borrow();
        match held.as_ref() {
            Some(replica) => json!({
                "inbox": inbox_json(replica.inbox()),
                "busy": replica.is_busy(), "state_label": replica.state_label(),
                "started": replica.started(),
            })
            .to_string(),
            None => json!({
                "inbox": [],
                "busy": false, "state_label": serde_json::Value::Null,
                "started": false,
            })
            .to_string(),
        }
    }

    /// Agent `id`'s bundle, as the daemon exports it.
    pub async fn export_agent(&self, id: String) -> Result<Vec<u8>, Failure> {
        self.inner
            .client
            .export_agent(&id)
            .await
            .map_err(Failure::from)
    }

    /// Imports a bundle's bytes; what it brought, as JSON.
    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<String, Failure> {
        self.inner
            .client
            .import_bundle(bytes)
            .await
            .map_err(Failure::from)
    }

    /// Every stream the screen draws from, as JSON events: the selected
    /// agent's screen as it moves, and the lists it shows.
    pub fn events(&self, sink: StreamSink<String>) {
        *self.inner.sink.lock().unwrap() = Some(sink);
        let inner = self.inner.clone();

        let handle = inner.handle.clone();
        if let Some(mut moves) = inner.client.take_moves() {
            let task = inner.clone();
            let mut stopped = inner.stopped.subscribe();
            handle.spawn(async move {
                loop {
                    tokio::select! {
                        _ = stopped.changed() => break,
                        moved = moves.recv() => {
                            let Some(moved) = moved else { break };
                            emit(&task, json!({"type": "step", "step": move_json(moved)}));
                        }
                    }
                }
            });
        }
        forward(
            &handle,
            &inner,
            inner.client.agent_list(),
            "agents",
            |list| {
                list.as_ref()
                    .map(|agents| Value::Array(agents.iter().map(agent_json).collect()))
                    .unwrap_or(Value::Null)
            },
        );
        forward(&handle, &inner, inner.client.models(), "models", |list| {
            list.as_ref()
                .map(|models| Value::Array(models.iter().map(model_json).collect()))
                .unwrap_or(Value::Null)
        });
        forward(
            &handle,
            &inner,
            inner.client.commands(),
            "commands",
            |list| Value::Array(list.iter().map(command_json).collect()),
        );
        crate::bundles::watch_bundles(&handle, &inner);
    }

    pub async fn install_code_bundle(&self, zip: Vec<u8>, approve: Vec<String>) -> BundleReply {
        crate::bundles::install(&self.inner.client, zip, approve).await
    }

    /// The screen is done with this client: wake its tasks and shut the stream.
    fn stop(&self) {
        let _ = self.inner.stopped.send(true);
        *self.inner.sink.lock().unwrap() = None;
    }

    /// One command from a screen, as JSON. Returns what the command has to
    /// say back, as JSON.
    pub async fn send(&self, command: String) -> Result<String, Failure> {
        let cmd: Value = serde_json::from_str(&command)?;
        let kind = cmd["type"].as_str().unwrap_or_default().to_string();
        if kind == "close" {
            self.stop();
            return Ok("{}".into());
        }
        let client = &self.inner.client;
        match kind.as_str() {
            "chat" => {
                let id = self.agent()?;
                let text = cmd["text"].as_str().unwrap_or_default();
                let attachments = attachments(client, &id, &cmd).await;
                client.send_chat(&id, text, &attachments).await?;
                Ok("{}".into())
            }
            "slash" => {
                let id = self.agent()?;
                let line = cmd["line"].as_str().unwrap_or_default();
                client.run_slash(&id, line).await?;
                Ok("{}".into())
            }
            "interrupt" => {
                let id = self.agent()?;
                client.interrupt(&id).await?;
                Ok("{}".into())
            }
            "compact" => {
                let id = self.agent()?;
                client.compact(&id).await?;
                Ok("{}".into())
            }
            "withdraw" | "withdraw_draft" => {
                let id = self.agent()?;
                let view = client.withdraw(&id).await?;
                Ok(json!({ "withdrawn": view }).to_string())
            }
            "set_model" => {
                let id = self.agent()?;
                let model = cmd["model"].as_str().unwrap_or_default();
                client.set_model(&id, model).await?;
                Ok("{}".into())
            }
            "set_effort" => {
                let id = self.agent()?;
                let effort = cmd["effort"].as_str();
                client.set_effort(&id, effort).await?;
                Ok("{}".into())
            }
            "start_agent" => {
                let name = cmd["name"].as_str().unwrap_or_default();
                let model = cmd["model"].as_str();
                let effort = cmd["effort"].as_str();
                let text = cmd["text"].as_str().unwrap_or_default();
                let has_media = cmd["attachments"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty());
                if !has_media {
                    let agent = client.start_agent(name, model, effort, text, &[]).await?;
                    return Ok(json!({ "id": agent.id }).to_string());
                }
                // Media is stored under a real agent id, so create first and
                // stage the pictures under that id. Any failure rolls the new
                // agent back instead of leaving a half-created conversation.
                let agent = client.create_agent(name, model, effort).await?;
                let urls = attachments(client, &agent.id, &cmd).await;
                if urls.len() != cmd["attachments"].as_array().map_or(0, Vec::len) {
                    let _ = client.delete_agent(&agent.id).await;
                    return Err(Failure::invalid("an attachment failed to upload"));
                }
                if let Err(err) = client.send_chat(&agent.id, text, &urls).await {
                    let _ = client.delete_agent(&agent.id).await;
                    return Err(Failure::from(err));
                }
                Ok(json!({ "id": agent.id }).to_string())
            }
            "create_agent" => {
                let name = cmd["name"].as_str().unwrap_or_default();
                let model = cmd["model"].as_str();
                let effort = cmd["effort"].as_str();
                let agent = client.create_agent(name, model, effort).await?;
                let view = agent_json(&agent);
                Ok(json!({ "view": view, "raw": view }).to_string())
            }
            "get_agent" => {
                let id = cmd["id"].as_str().unwrap_or_default();
                let agent = client.get_agent(id).await?;
                let view = agent_json(&agent);
                Ok(json!({ "view": view, "raw": view }).to_string())
            }
            "delete_agent" => {
                let id = cmd["id"].as_str().unwrap_or_default();
                client.delete_agent(id).await?;
                Ok("{}".into())
            }
            "self" => {
                let id = cmd["id"].as_str().unwrap_or_default();
                let state: Value = serde_json::from_str(&client.agent_self(id).await?)?;
                Ok(json!({ "self": state }).to_string())
            }
            "config" => {
                let config: Value = serde_json::from_str(&client.get_config().await?)?;
                Ok(json!({ "config": config }).to_string())
            }
            "save_config" => {
                let patch = cmd.get("config").cloned().unwrap_or(Value::Null);
                let models = client.save_config(&patch.to_string()).await?;
                let models: Vec<Value> = models.iter().map(model_json).collect();
                Ok(json!({ "models": models }).to_string())
            }
            "reload" => {
                let outcome = client.reload_config().await?;
                let models: Vec<Value> = outcome.models.iter().map(model_json).collect();
                Ok(json!({ "models": models, "summary": outcome.summary }).to_string())
            }
            "export_settings" => {
                let text = client.export_settings().await?;
                Ok(json!({ "settings": text }).to_string())
            }
            "import_settings" => {
                let raw = cmd["text"].as_str().unwrap_or_default();
                let models = client.import_settings(raw).await?;
                let models: Vec<Value> = models.iter().map(model_json).collect();
                Ok(json!({ "models": models }).to_string())
            }
            _ if kind.starts_with("bundle") => crate::bundles::run(client, &kind, &cmd).await,
            other => Err(Failure::invalid(format!("unknown command {other}"))),
        }
    }

    fn agent(&self) -> Result<String, Failure> {
        self.inner
            .selected
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| Failure::invalid("no agent selected"))
    }
}

pub(crate) fn forward<T, F>(
    handle: &Handle,
    inner: &Arc<Inner>,
    mut rx: watch::Receiver<T>,
    name: &'static str,
    map: F,
) where
    T: Send + Sync + 'static,
    F: Fn(&T) -> Value + Send + 'static,
{
    let inner = inner.clone();
    let mut stopped = inner.stopped.subscribe();
    handle.spawn(async move {
        loop {
            if *stopped.borrow() {
                break;
            }
            let value = map(&rx.borrow_and_update());
            emit(&inner, json!({"type": name, "data": value}));
            if inner.sink.lock().unwrap().is_none() {
                break;
            }
            tokio::select! {
                _ = stopped.changed() => break,
                changed = rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
            }
        }
    });
}

fn emit(inner: &Inner, value: Value) {
    emit_text(inner, value.to_string());
}

fn emit_text(inner: &Inner, line: String) {
    let held = inner.sink.lock().unwrap().clone();
    let Some(sink) = held else { return };
    if sink.add(line).is_err() {
        let mut slot = inner.sink.lock().unwrap();
        *slot = None;
    }
}

/// The inbox as a screen reads it: each picture stands as `[image]`, so a
/// draft of pictures alone is not a blank row.
fn inbox_json(inbox: &[ride_std_types::view::MessageDraft]) -> Value {
    Value::Array(
        inbox
            .iter()
            .map(|draft| json!({ "text": draft.draft_text(), "media": draft.media.clone() }))
            .collect(),
    )
}

/// Decode the composer's pictures and upload their bytes straight into the
/// client's media store. No file is staged on the host just to cross a WIT
/// boundary: the chain carries the bytes.
async fn attachments(
    client: &DaemonClient,
    scope: &str,
    command: &Value,
) -> Vec<std::path::PathBuf> {
    use base64::Engine;
    let mut out = Vec::new();
    for attachment in command["attachments"].as_array().into_iter().flatten() {
        let Some(data) = attachment["data"].as_str() else {
            continue;
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
            continue;
        };
        match client.upload_media_bytes(scope, bytes).await {
            Ok(url) => out.push(std::path::PathBuf::from(url)),
            Err(err) => eprintln!("warning: attachment upload failed: {}", err.message()),
        }
    }
    out
}

/// A slash command as a composer reads it, from the catalog the engine
/// pushed.
fn command_json(command: &SlashCommand) -> Value {
    json!({
        "name": command.name,
        "usage": command.usage,
        "description": command.description,
        "scope": command.scope,
        "action": command.action,
    })
}

fn model_json(model: &ModelView) -> Value {
    json!({
        "name": model.name,
        "provider": model.provider,
        "id": model.id,
        "default": model.default_model,
        "context_length": model.context_length,
        "max_output_tokens": model.max_output_tokens,
        "input": model.input_modalities,
        "effort": model.efforts,
    })
}

/// A move as the engine classified it, passed on as it came.
fn move_json(moved: ConversationMove) -> Value {
    match moved {
        ConversationMove::Whole => json!({ "kind": "whole" }),
        ConversationMove::Rows(rows) => json!({
            "kind": "moved",
            "data": { "listing": rows.listing, "writing": rows.writing },
        }),
        ConversationMove::Live => json!({ "kind": "live" }),
    }
}

/// An agent listing row as a screen reads it: the raw state and meter, and
/// the labels the screen shows beside them.
fn agent_json(agent: &ride_std_types::view::AgentView) -> Value {
    json!({
        "id": agent.id,
        "name": agent.name,
        "model": agent.model,
        "effort": agent.effort,
        "description": agent.description,
        "avatar": agent.avatar,
        "parent_id": agent.parent_id,
        "state": agent.state,
        "seen_at": agent.seen_at,
        "usage": agent.usage,
        "busy": agent.is_busy(),
        "interrupted": agent.interrupted(),
        "failed": agent.failed(),
        "state_label": agent.state_label(),
        "time_label": agent.time_label(),
        "status_label": agent.status_label(),
        "usage_parts": agent.usage_parts(),
        "context_label": agent.context_label(),
    })
}

// ---- the chat as a screen reads it ----

pub struct RowView {
    client: DaemonClient,
    agent: String,
    id: Uuid,
    index: usize,
    handle: Handle,
}

fn role_name(role: PromptRole) -> String {
    match role {
        PromptRole::User => "user",
        PromptRole::Assistant => "assistant",
        PromptRole::Report => "report",
        PromptRole::Compaction => "compaction",
        PromptRole::Notice => "notice",
        PromptRole::Other => "other",
    }
    .to_string()
}

fn parts_of(parts: Vec<ChatPart>, markdown: bool) -> Vec<PartView> {
    parts
        .into_iter()
        .enumerate()
        .map(|(index, part)| PartView {
            part,
            index: index as u32,
            markdown,
        })
        .collect()
}

impl RowView {
    #[frb(ignore)]
    fn shaped(&self) -> Option<PromptView> {
        self.client.prompt_at(&self.agent, self.index)
    }
}

pub struct PartView {
    part: ChatPart,
    index: u32,
    markdown: bool,
}

pub struct SenderRef(SenderView);

pub struct ImageRef(ImageAttachment);

pub struct RowShape {
    pub id: String,
    pub role: String,
    pub sender: Option<SenderRef>,
    pub images: Vec<ImageRef>,
    pub parts: Vec<PartView>,
}

impl RowView {
    #[frb(sync)]
    pub fn shape(&self) -> Option<RowShape> {
        let row = self.shaped()?;
        let markdown = matches!(row.role, PromptRole::Assistant | PromptRole::Compaction);
        Some(RowShape {
            id: row.id,
            role: role_name(row.role),
            sender: row.sender.map(SenderRef),
            images: row.images.into_iter().map(ImageRef).collect(),
            parts: parts_of(row.parts, markdown),
        })
    }

    #[frb(sync)]
    pub fn id(&self) -> String {
        self.id.to_string()
    }

    #[frb(sync)]
    pub fn role(&self) -> String {
        self.shaped()
            .map(|row| role_name(row.role))
            .unwrap_or_default()
    }

    #[frb(sync)]
    pub fn sender(&self) -> Option<SenderRef> {
        self.shaped().and_then(|row| row.sender).map(SenderRef)
    }

    #[frb(sync)]
    pub fn images(&self) -> Vec<ImageRef> {
        self.shaped()
            .map(|row| row.images.into_iter().map(ImageRef).collect())
            .unwrap_or_default()
    }

    #[frb(sync)]
    pub fn parts(&self) -> Vec<PartView> {
        self.shaped()
            .map(|row| {
                let markdown = matches!(row.role, PromptRole::Assistant | PromptRole::Compaction);
                parts_of(row.parts, markdown)
            })
            .unwrap_or_default()
    }

    pub fn watch(&self, sink: StreamSink<()>) {
        let mut ticks = self.client.watch_row(&self.agent, self.index);
        self.handle.spawn(async move {
            while ticks.next().await.is_some() {
                if sink.add(()).is_err() {
                    break;
                }
            }
        });
    }
}

impl ImageRef {
    #[frb(sync)]
    pub fn url(&self) -> String {
        self.0.url.clone()
    }

    #[frb(sync)]
    pub fn width(&self) -> Option<u32> {
        self.0.width
    }

    #[frb(sync)]
    pub fn height(&self) -> Option<u32> {
        self.0.height
    }
}

impl SenderRef {
    #[frb(sync)]
    pub fn label(&self) -> String {
        self.0.label.clone()
    }

    #[frb(sync)]
    pub fn sent_at(&self) -> Option<String> {
        self.0.sent_at.clone()
    }
}

impl PartView {
    #[frb(sync)]
    pub fn kind(&self) -> String {
        match &self.part {
            ChatPart::Content(_) if self.markdown => "markdown",
            ChatPart::Content(_) => "text",
            ChatPart::Thinking(_) => "thinking",
            ChatPart::Tool(_) => "tool",
            ChatPart::Video(_) => "video",
            ChatPart::File(_) => "file",
            ChatPart::Notice(_) => "notice",
        }
        .to_string()
    }

    #[frb(sync)]
    pub fn text(&self) -> Option<String> {
        match &self.part {
            ChatPart::Content(content) => Some(content.text.clone()),
            ChatPart::Thinking(ThinkingPart { text, .. }) => Some(text.clone()),
            ChatPart::Notice(NoticePart::Failed(text)) => Some(text.clone()),
            _ => None,
        }
    }

    #[frb(sync)]
    pub fn name(&self) -> Option<String> {
        match &self.part {
            ChatPart::Tool(tool) => Some(tool.name.clone()),
            ChatPart::File(file) => Some(file.name.clone()),
            _ => None,
        }
    }

    #[frb(sync)]
    pub fn block(&self) -> Option<u32> {
        matches!(&self.part, ChatPart::Thinking(_) | ChatPart::Tool(_)).then_some(self.index)
    }

    #[frb(sync)]
    pub fn ended(&self) -> bool {
        matches!(&self.part, ChatPart::Thinking(thinking) if thinking.ended)
    }

    #[frb(sync)]
    pub fn started_at(&self) -> Option<String> {
        match &self.part {
            ChatPart::Thinking(thinking) => thinking.started_at.clone(),
            _ => None,
        }
    }

    #[frb(sync)]
    pub fn ended_at(&self) -> Option<String> {
        match &self.part {
            ChatPart::Thinking(thinking) => thinking.ended_at.clone(),
            _ => None,
        }
    }

    #[frb(sync)]
    pub fn call(&self) -> Option<String> {
        self.tool().map(|tool| tool.call_id.clone())
    }

    #[frb(sync)]
    pub fn output(&self) -> Option<String> {
        self.tool().and_then(|tool| tool.output.clone())
    }

    #[frb(sync)]
    pub fn stderr(&self) -> Option<String> {
        self.tool().and_then(|tool| tool.stderr.clone())
    }

    #[frb(sync)]
    pub fn verb(&self) -> Option<String> {
        self.tool().and_then(|tool| tool.verb.clone())
    }

    #[frb(sync)]
    pub fn category(&self) -> Option<String> {
        use ride_std_types::view::ToolDisplayStyle;
        self.tool()
            .map(|tool| match tool.display_style {
                ToolDisplayStyle::Prose => "prose",
                ToolDisplayStyle::Path => "path",
                ToolDisplayStyle::Code => "plain",
            })
            .map(str::to_string)
    }

    #[frb(sync)]
    pub fn target(&self) -> Option<String> {
        self.tool().and_then(|tool| tool.summary.clone())
    }

    #[frb(sync)]
    pub fn location(&self) -> Option<String> {
        self.tool().and_then(|tool| tool.location.clone())
    }

    #[frb(sync)]
    pub fn tail_preview(&self) -> bool {
        self.tool().is_some_and(|tool| tool.tail_preview)
    }

    #[frb(sync)]
    pub fn arguments(&self) -> Option<String> {
        self.tool().and_then(|tool| tool.arguments.clone())
    }

    #[frb(sync)]
    pub fn exit_code(&self) -> Option<i32> {
        self.tool().and_then(|tool| tool.exit_code)
    }

    #[frb(sync)]
    pub fn cut(&self) -> bool {
        matches!(self.tool(), Some(tool) if tool.status == ToolStatus::TimedOut)
    }

    #[frb(sync)]
    pub fn reference_images(&self) -> u32 {
        self.tool()
            .map(|tool| u32::try_from(tool.media.len()).unwrap_or(u32::MAX))
            .unwrap_or(0)
    }

    #[frb(sync)]
    pub fn unfinished(&self) -> bool {
        matches!(self.tool(), Some(tool) if tool.status == ToolStatus::Unfinished)
    }

    #[frb(sync)]
    pub fn elapsed_ms(&self) -> Option<i64> {
        self.tool()
            .and_then(|tool| tool.elapsed_ms)
            .map(|ms| ms as i64)
    }

    #[frb(sync)]
    pub fn running(&self) -> bool {
        matches!(self.tool(), Some(tool) if tool.status == ToolStatus::Running)
    }

    #[frb(sync)]
    pub fn since(&self) -> Option<String> {
        self.tool().and_then(|tool| tool.started_at.clone())
    }

    #[frb(sync)]
    pub fn url(&self) -> Option<String> {
        match &self.part {
            ChatPart::Video(VideoPart { url, .. }) => Some(url.clone()),
            ChatPart::File(file) => Some(file.url.clone()),
            _ => None,
        }
    }

    #[frb(sync)]
    pub fn width(&self) -> Option<u32> {
        match &self.part {
            ChatPart::Video(video) => video.width,
            _ => None,
        }
    }

    #[frb(sync)]
    pub fn height(&self) -> Option<u32> {
        match &self.part {
            ChatPart::Video(video) => video.height,
            _ => None,
        }
    }

    #[frb(sync)]
    pub fn size(&self) -> Option<u64> {
        match &self.part {
            ChatPart::Video(video) => video.size,
            ChatPart::File(file) => file.size,
            _ => None,
        }
    }

    #[frb(sync)]
    pub fn sizes(&self) -> Option<serde_json::Value> {
        let ChatPart::Content(content) = &self.part else {
            return None;
        };
        if content.image_sizes.is_empty() {
            return None;
        }
        let sizes: serde_json::Map<String, Value> = content
            .image_sizes
            .iter()
            .map(|size| (size.path.clone(), json!([size.width, size.height])))
            .collect();
        Some(Value::Object(sizes))
    }

    #[frb(sync)]
    pub fn notice(&self) -> Option<String> {
        match &self.part {
            ChatPart::Notice(NoticePart::Interrupted) => Some("interrupted".to_string()),
            _ => None,
        }
    }

    #[frb(sync)]
    pub fn failed(&self) -> bool {
        matches!(self.tool(), Some(tool) if tool.status == ToolStatus::Failed)
            || matches!(&self.part, ChatPart::Notice(NoticePart::Failed(_)))
    }

    fn tool(&self) -> Option<&ToolPart> {
        match &self.part {
            ChatPart::Tool(tool) => Some(tool),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_std_types::view::ApiError as ViewApiError;
    use ride_std_types::{ClientError, ExternalError};

    #[test]
    fn client_errors_keep_the_snake_case_codes_a_screen_switches_on() {
        let mapped: Failure = ClientError::Unauthorized("no token".into()).into();
        assert_eq!(mapped.code, "unauthorized");
        assert_eq!(mapped.status, Some(401));

        let mapped: Failure = ClientError::AgentBusy("running".into()).into();
        assert_eq!(mapped.code, "agent_busy");
        assert_eq!(mapped.status, Some(409));

        let mapped: Failure = ClientError::Api(ViewApiError {
            status: 502,
            message: "bad gateway".into(),
        })
        .into();
        assert_eq!(mapped.code, "api");
        assert_eq!(mapped.status, Some(502));

        let mapped: Failure = ClientError::Other(ExternalError {
            code: "third_party".into(),
            message: "refused".into(),
            status: Some(418),
            detail: Some("peer".into()),
        })
        .into();
        assert_eq!(mapped.code, "third_party");
        assert_eq!(mapped.status, Some(418));
        assert_eq!(mapped.detail.as_deref(), Some("peer"));
    }
}
