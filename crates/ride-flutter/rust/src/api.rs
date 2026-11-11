//! The Flutter view's whole Rust side: the Wasm-backed daemon client, the
//! streams it forwards as they are, and the commands a screen sends back. What
//! a screen draws is shaped in Dart; nothing here folds a stream.

use std::sync::{Arc, Mutex};

use crate::frb_generated::StreamSink;
use flutter_rust_bridge::frb;
use futures::StreamExt;
use ride_kernel::{ChatImage, ChatPart, ChatRow, ClientFailure, DaemonClient, SenderView};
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

impl From<ClientFailure> for Failure {
    fn from(failure: ClientFailure) -> Self {
        Self {
            code: failure.code,
            message: failure.message,
            status: failure.status,
            detail: failure.detail,
        }
    }
}

impl From<ride_kernel::DaemonError> for Failure {
    fn from(err: ride_kernel::DaemonError) -> Self {
        Failure::from(ClientFailure::from(err))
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
    inner: Arc<Inner>,
}

impl Drop for Gui {
    fn drop(&mut self) {
        self.stop();
    }
}

#[frb(ignore)]
struct Inner {
    client: DaemonClient,
    handle: Handle,
    sink: Mutex<Option<StreamSink<String>>>,
    /// The agent the chat shows.
    selected: Mutex<Option<String>>,
    /// The sub-agent that selection names, when it is one: the top-level
    /// listings do not carry sub-agents, so the selection says so itself.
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
        let narrators = self.inner.client.narrator_list();
        let narrators = narrators.borrow();
        let in_agents = agents
            .as_ref()
            .is_some_and(|list| list.iter().any(|info| info.id == id));
        let in_narrators = narrators
            .as_ref()
            .is_some_and(|list| list.iter().any(|info| info.id == id));
        if in_agents || in_narrators {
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
        if agents.is_some() && narrators.is_some() {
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

    /// Opens a sub-agent's conversation — the one a delegate task names. It
    /// is not in the top-level listing, so the selection carries it, and
    /// answers its listing row for the screen's header.
    pub async fn open_sub_agent(&self, id: String) -> Result<String, Failure> {
        let res = self
            .inner
            .client
            .command_json(json!({ "type": "get_agent", "id": id }))
            .await?;
        let raw = &res["raw"];
        if raw["parent_id"].is_null() {
            return Err(Failure::invalid("this agent is not a sub-agent"));
        }
        if let Ok(mut selected) = self.inner.selected.lock() {
            *selected = Some(id.clone());
        }
        if let Ok(mut sub) = self.inner.sub_selected.lock() {
            *sub = Some(id.clone());
        }
        self.inner.client.select(&id);
        Ok(serde_json::to_string(raw).expect("an agent is JSON"))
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

    /// Everything wrong with `config`, as JSON issues a screen localizes:
    /// the same list the daemon refuses a save on.
    #[frb(sync)]
    pub fn config_issues(&self, config: String) -> Result<String, Failure> {
        DaemonClient::config_issues(&config).map_err(Failure::from)
    }

    /// Every thinking effort, lowest first: the capability table a form
    /// offers.
    #[frb(sync)]
    pub fn efforts(&self) -> Vec<String> {
        DaemonClient::meta().efforts.clone()
    }

    /// Every wire protocol a provider may name, in the order a form offers
    /// them, and the one a new provider starts on.
    #[frb(sync)]
    pub fn api_types(&self) -> Vec<String> {
        DaemonClient::meta().api_types.clone()
    }

    #[frb(sync)]
    pub fn default_api_type(&self) -> String {
        DaemonClient::meta().default_api_type.clone()
    }

    /// Whether `path` is a media path that stays under its owner.
    #[frb(sync)]
    pub fn media_ok(&self, path: String) -> bool {
        DaemonClient::is_safe_relative(&path)
    }

    /// The kinds a log entry of `scope` may have, in menu order.
    #[frb(sync)]
    pub fn log_kinds(&self, scope: String) -> Result<Vec<String>, Failure> {
        DaemonClient::log_kinds(&scope).map_err(Failure::from)
    }

    /// The menu items `input`'s command name matches, as JSON: the list a
    /// screen offers while the name is being typed.
    #[frb(sync)]
    pub fn menu_matching(&self, input: String) -> String {
        DaemonClient::menu_matching(&input).0
    }

    /// The command a submitted line names and which side answers it, as
    /// JSON: what the menu spells out, else the `selected` match. None when
    /// the line is no command line.
    #[frb(sync)]
    pub fn resolve_slash(&self, line: String, selected: u32) -> Option<String> {
        DaemonClient::resolve_slash(&line, selected as usize).map(|(raw, _)| raw)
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
        let slot = self.inner.client.slot_at(&agent, index as usize)?;
        let id = Uuid::parse_str(&slot.id).ok()?;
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
            Some(replica) if !replica.live_json().is_empty() => replica.live_json().to_string(),
            _ => json!({
                "inbox": [],
                "busy": false,
                "started": false,
                "menu": { "items": DaemonClient::meta().menu_items },
            })
            .to_string(),
        }
    }

    /// Story `id`'s bundle, as the daemon exports it.
    pub async fn export_story(&self, id: String) -> Result<Vec<u8>, Failure> {
        self.inner
            .client
            .export_story(&id)
            .await
            .map_err(Failure::from)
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
        if let Some(mut screens) = inner.client.take_screens() {
            let task = inner.clone();
            let mut stopped = inner.stopped.subscribe();
            handle.spawn(async move {
                loop {
                    tokio::select! {
                        _ = stopped.changed() => break,
                        part = screens.recv() => {
                            let Some(step) = part else { break };
                            emit(&task, json!({"type": "step", "step": step}));
                        }
                    }
                }
            });
        }
        if let Some(id) = inner.selected.lock().unwrap().clone() {
            inner.client.rescreen(&id);
        }
        forward(
            &handle,
            &inner,
            inner.client.agent_list_raw(),
            "agents",
            |list| list.clone().unwrap_or(Value::Null),
        );
        forward(
            &handle,
            &inner,
            inner.client.story_list_raw(),
            "stories",
            |list| list.clone().unwrap_or(Value::Null),
        );
        forward(
            &handle,
            &inner,
            inner.client.narrator_list_raw(),
            "narrators",
            |list| list.clone().unwrap_or(Value::Null),
        );
        forward(
            &handle,
            &inner,
            inner.client.models_raw(),
            "models",
            |list| list.clone().unwrap_or(Value::Null),
        );
    }

    /// The screen is done with this client: wake its tasks and shut the stream.
    fn stop(&self) {
        let _ = self.inner.stopped.send(true);
        *self.inner.sink.lock().unwrap() = None;
    }

    /// One command from a screen, as JSON. Returns what the command has to
    /// say back, as JSON.
    pub async fn send(&self, command: String) -> Result<String, Failure> {
        let mut cmd: Value = serde_json::from_str(&command)?;
        let kind = cmd["type"].as_str().unwrap_or_default().to_string();
        if kind == "close" {
            self.stop();
            return Ok("{}".into());
        }
        if matches!(
            kind.as_str(),
            "chat" | "control" | "slash" | "interrupt" | "withdraw" | "set_model" | "set_effort"
        ) {
            let id = self.agent()?;
            cmd["agent_id"] = Value::String(id);
        }
        let raw = self.inner.client.command(cmd).await?;
        match kind.as_str() {
            "delete_agent" | "delete_story" | "delete_narrator" => Ok("{}".into()),
            "start_agent" => {
                let parsed: Value = serde_json::from_str(&raw)?;
                Ok(json!({ "id": parsed["id"] }).to_string())
            }
            "import_settings" | "save_config" | "reload" => {
                let parsed: Value = serde_json::from_str(&raw)?;
                Ok(json!({ "models": parsed["models"] }).to_string())
            }
            _ => Ok(raw),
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

fn forward<T, F>(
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

// ---- the chat as a screen reads it ----

pub struct RowView {
    client: DaemonClient,
    agent: String,
    id: Uuid,
    index: usize,
    handle: Handle,
}

impl RowView {
    #[frb(ignore)]
    fn shaped(&self) -> Option<ChatRow> {
        self.client.slot_at(&self.agent, self.index)?.row
    }
}

pub struct PartView(ChatPart);

pub struct SenderRef(SenderView);

pub struct ImageRef(ChatImage);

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
        Some(RowShape {
            id: row.id,
            role: row.role,
            sender: row.sender.map(SenderRef),
            images: row.images.into_iter().map(ImageRef).collect(),
            parts: row.parts.into_iter().map(PartView).collect(),
        })
    }

    #[frb(sync)]
    pub fn id(&self) -> String {
        self.id.to_string()
    }

    #[frb(sync)]
    pub fn role(&self) -> String {
        self.shaped().map(|row| row.role).unwrap_or_default()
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
            .map(|row| row.parts.into_iter().map(PartView).collect())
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
        self.0.kind.clone()
    }

    #[frb(sync)]
    pub fn text(&self) -> Option<String> {
        self.0.text.clone()
    }

    #[frb(sync)]
    pub fn name(&self) -> Option<String> {
        self.0.name.clone()
    }

    #[frb(sync)]
    pub fn avatar(&self) -> Option<String> {
        self.0.avatar.clone()
    }

    #[frb(sync)]
    pub fn block(&self) -> Option<u32> {
        self.0.block
    }

    #[frb(sync)]
    pub fn ended(&self) -> bool {
        self.0.ended
    }

    #[frb(sync)]
    pub fn started_at(&self) -> Option<String> {
        self.0.started_at.clone()
    }

    #[frb(sync)]
    pub fn ended_at(&self) -> Option<String> {
        self.0.ended_at.clone()
    }

    #[frb(sync)]
    pub fn call(&self) -> Option<String> {
        self.0.call.clone()
    }

    #[frb(sync)]
    pub fn output(&self) -> Option<String> {
        self.0.output.clone()
    }

    #[frb(sync)]
    pub fn stderr(&self) -> Option<String> {
        self.0.stderr.clone()
    }

    #[frb(sync)]
    pub fn verb(&self) -> Option<String> {
        self.0.verb.clone()
    }

    #[frb(sync)]
    pub fn category(&self) -> Option<String> {
        self.0.category.clone()
    }

    #[frb(sync)]
    pub fn target(&self) -> Option<String> {
        self.0.target.clone()
    }

    #[frb(sync)]
    pub fn location(&self) -> Option<String> {
        self.0.location.clone()
    }

    #[frb(sync)]
    pub fn tag(&self) -> Option<String> {
        self.0.tag.clone()
    }

    #[frb(sync)]
    pub fn arguments(&self) -> Option<String> {
        self.0.arguments.clone()
    }

    #[frb(sync)]
    pub fn exit_code(&self) -> Option<i32> {
        self.0.exit_code
    }

    #[frb(sync)]
    pub fn cut(&self) -> bool {
        self.0.cut
    }

    #[frb(sync)]
    pub fn reference_images(&self) -> u32 {
        self.0.reference_images
    }

    #[frb(sync)]
    pub fn unfinished(&self) -> bool {
        self.0.unfinished
    }

    #[frb(sync)]
    pub fn elapsed_ms(&self) -> Option<i64> {
        self.0.elapsed_ms
    }

    #[frb(sync)]
    pub fn running(&self) -> bool {
        self.0.running
    }

    #[frb(sync)]
    pub fn since(&self) -> Option<String> {
        self.0.since.clone()
    }

    #[frb(sync)]
    pub fn url(&self) -> Option<String> {
        self.0.url.clone()
    }

    #[frb(sync)]
    pub fn alt(&self) -> Option<String> {
        self.0.alt.clone()
    }

    #[frb(sync)]
    pub fn width(&self) -> Option<u32> {
        self.0.width
    }

    #[frb(sync)]
    pub fn height(&self) -> Option<u32> {
        self.0.height
    }

    #[frb(sync)]
    pub fn size(&self) -> Option<u64> {
        self.0.size
    }

    #[frb(sync)]
    pub fn questions(&self) -> Option<serde_json::Value> {
        self.0
            .questions
            .as_ref()
            .and_then(|questions| serde_json::to_value(questions).ok())
    }

    #[frb(sync)]
    pub fn outcome(&self) -> Option<String> {
        self.0.outcome.clone()
    }

    #[frb(sync)]
    pub fn answers(&self) -> Option<serde_json::Value> {
        self.0
            .answers
            .as_ref()
            .and_then(|answers| serde_json::to_value(answers).ok())
    }

    #[frb(sync)]
    pub fn sizes(&self) -> Option<serde_json::Value> {
        self.0
            .sizes_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
    }

    #[frb(sync)]
    pub fn action(&self) -> Option<String> {
        self.0.action.clone()
    }

    #[frb(sync)]
    pub fn notice(&self) -> Option<String> {
        self.0.notice.clone()
    }

    #[frb(sync)]
    pub fn failed(&self) -> bool {
        self.0.failed
    }
}
