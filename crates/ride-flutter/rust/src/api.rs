//! The Flutter view's whole Rust side: the daemon client, the streams it
//! forwards as they are, and the commands a screen sends back. What a screen
//! draws is shaped in Dart; nothing here folds a stream.

use std::sync::{Arc, Mutex};

use crate::frb_generated::StreamSink;
use flutter_rust_bridge::frb;
use ride_ai::ContentBlock;
use ride_daemon::DaemonClient;
use ride_daemon::http::ApiError;
use ride_daemon::view::{ChatImage, ChatPart, ChatRow, SenderView};
use ride_runtime::ask::AskAnswer;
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

impl From<ride_daemon::Failure> for Failure {
    fn from(failure: ride_daemon::Failure) -> Self {
        Self {
            code: failure.code,
            message: failure.message,
            status: failure.status,
            detail: failure.detail,
        }
    }
}

impl From<ApiError> for Failure {
    fn from(err: ApiError) -> Self {
        Failure::from(err.failure())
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
    ride_daemon::daemon_url(&raw).map_err(Failure::invalid)
}

/// Whether `url` names this machine.
#[frb(sync)]
pub fn daemon_is_loopback(url: String) -> bool {
    ride_daemon::is_loopback(&url)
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
        _ => ride_daemon::Daemon::embedded()
            .await
            .map_err(|err| Failure::from(ride_daemon::Failure::from(err)))?,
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

/// Whether a daemon answers at `url`, and whether `token` is accepted.
pub async fn probe(url: String, token: Option<String>) -> Result<(), Failure> {
    DaemonClient::probe(&url, token.as_deref())
        .await
        .map_err(|err| Failure::from(err.failure()))
}

/// The token a daemon at `url` issues for its secret.
pub async fn login(url: String, secret: String) -> Result<String, Failure> {
    DaemonClient::login(&url, &secret)
        .await
        .map_err(|err| Failure::from(err.failure()))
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
            .media
            .path(&context, &path)
            .await
            .map_err(Failure::from)?;
        Ok(kept.to_string_lossy().into_owned())
    }

    /// The size of media `path` under `context`, read from the file this
    /// client keeps when it has it: a picture's box is reserved before its
    /// bytes are drawn.
    #[frb(sync)]
    pub fn media_size(&self, context: String, path: String) -> Option<Vec<u32>> {
        let (width, height) = self.inner.client.prompts.held_size(&context, &path)?;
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
            .is_some_and(|list| list.iter().any(|info| info.record.id == id));
        let in_narrators = narrators
            .as_ref()
            .is_some_and(|list| list.iter().any(|info| info.record.id == id));
        if in_agents || in_narrators {
            return Some(id);
        }
        // A sub-agent is no top-level listing's row; the selection that
        // opened it names it instead.
        let sub = self
            .inner
            .sub_selected
            .lock()
            .ok()
            .and_then(|sub| sub.clone());
        if sub.as_deref() == Some(id.as_str()) {
            return Some(id);
        }
        // Both listings have arrived and neither names it: it is gone.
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
        // The client opens the selected conversation's copy on a spawned
        // task; a sync call arrives on the UI thread, which has no runtime
        // of its own.
        let _runtime = self.inner.handle.enter();
        self.inner.client.select(&id);
    }

    /// Opens a sub-agent's conversation — the one a delegate task names. It
    /// is not in the top-level listing, so the selection carries it, and
    /// answers its listing row for the screen's header.
    pub async fn open_sub_agent(&self, id: String) -> Result<String, Failure> {
        let info = self.inner.client.agents.get(&id).await?;
        if info.record.parent_id.is_none() {
            return Err(Failure::invalid("this agent is not a sub-agent"));
        }
        if let Ok(mut selected) = self.inner.selected.lock() {
            *selected = Some(id.clone());
        }
        if let Ok(mut sub) = self.inner.sub_selected.lock() {
            *sub = Some(id.clone());
        }
        let _runtime = self.inner.handle.enter();
        self.inner.client.select(&id);
        Ok(serde_json::to_string(&info).expect("an agent is JSON"))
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
        let config: ride_runtime::RideConfig = serde_json::from_str(&config)
            .map_err(|err| Failure::invalid(format!("config: {err}")))?;
        serde_json::to_string(&config.issues()).map_err(|err| Failure::invalid(err.to_string()))
    }

    /// Every thinking effort, lowest first: the capability table a form
    /// offers.
    #[frb(sync)]
    pub fn efforts(&self) -> Vec<String> {
        ride_ai::Effort::ALL
            .iter()
            .map(|effort| effort.name().to_string())
            .collect()
    }

    /// Every wire protocol a provider may name, in the order a form offers
    /// them, and the one a new provider starts on.
    #[frb(sync)]
    pub fn api_types(&self) -> Vec<String> {
        ride_ai::ApiType::ALL
            .iter()
            .map(|api| api.name().to_string())
            .collect()
    }

    #[frb(sync)]
    pub fn default_api_type(&self) -> String {
        ride_ai::ApiType::default().name().to_string()
    }

    /// Whether `path` is a media path that stays under its owner.
    #[frb(sync)]
    pub fn media_ok(&self, path: String) -> bool {
        ride_runtime::is_safe_relative(&path)
    }

    /// The kinds a log entry of `scope` may have, in menu order.
    #[frb(sync)]
    pub fn log_kinds(&self, scope: String) -> Result<Vec<String>, Failure> {
        let kinds = ride_runtime::LogScope::kinds_for(&scope)
            .ok_or_else(|| Failure::invalid(format!("unknown log scope `{scope}`")))?;
        Ok(kinds
            .into_iter()
            .map(|kind| kind.as_str().to_string())
            .collect())
    }

    /// The menu items `input`'s command name matches, as JSON: the list a
    /// screen offers while the name is being typed.
    #[frb(sync)]
    pub fn menu_matching(&self, input: String) -> String {
        let menu = self.inner.client.menu();
        let menu = menu.borrow();
        serde_json::to_string(&menu.matching(&input)).expect("menu items are JSON")
    }

    /// The command a submitted line names and which side answers it, as
    /// JSON: what the menu spells out, else the `selected` match. None when
    /// the line is no command line.
    #[frb(sync)]
    pub fn resolve_slash(&self, line: String, selected: u32) -> Option<String> {
        let menu = self.inner.client.menu();
        let menu = menu.borrow();
        let answer = menu.answer(&line, selected as usize)?;
        Some(serde_json::to_string(&answer).expect("an answer is JSON"))
    }

    /// How many rows the selected conversation lists.
    ///
    /// Read from the copy this client holds, which is the same document the
    /// daemon serves — the length of its list of prompts, one read. It is not
    /// told over the stream: a screen that waited to be told would draw
    /// whatever it was last told, however much the conversation had grown
    /// since, and a message that told it only when the number *changed* would
    /// leave it behind for good the first time one of those was missed.
    #[frb(sync)]
    pub fn row_count(&self) -> u32 {
        let history = self.inner.client.history();
        let held = history.borrow();
        held.as_ref()
            .map(|replica| replica.row_len() as u32)
            .unwrap_or(0)
    }

    /// Row `index` of the selected conversation, shaped for a screen.
    ///
    /// Nothing about what is unfolded travels here: the document holds every
    /// thought whole, and which of them a reader has opened is the screen's
    /// own state, where it already lives.
    #[frb(sync)]
    pub fn row(&self, index: u32) -> Option<RowView> {
        let agent = self.inner.selected.lock().ok()?.clone()?;
        let history = self.inner.client.history();
        let held = history.borrow();
        // The row at that place: a screen asks for the rows it can see, one
        // place at a time, and each is one read of the document.
        let id = held.as_ref()?.row_at(index as usize)?.0.id;
        drop(held);
        Some(RowView {
            client: self.inner.client.clone(),
            agent,
            id,
            index: index as usize,
            handle: self.inner.handle.clone(),
        })
    }

    /// The live state beside the selected conversation's rows, as JSON: what
    /// the agent is doing, the inbox, the questions and the running calls. A
    /// screen asks for it when it is told that half moved.
    #[frb(sync)]
    pub fn live_state(&self) -> String {
        let history = self.inner.client.history();
        let held = history.borrow();
        serde_json::to_string(
            &held
                .as_ref()
                .map(|replica| replica.live_data())
                .unwrap_or_default(),
        )
        .expect("the live state is JSON")
    }

    /// Story `id`'s bundle, as the daemon exports it: the client writes the
    /// file, so an export always lands on this device.
    pub async fn export_story(&self, id: String) -> Result<Vec<u8>, Failure> {
        self.inner
            .client
            .stories
            .export(&id)
            .await
            .map_err(Failure::from)
    }

    /// Agent `id`'s bundle, as the daemon exports it.
    pub async fn export_agent(&self, id: String) -> Result<Vec<u8>, Failure> {
        self.inner
            .client
            .agents
            .export(&id)
            .await
            .map_err(Failure::from)
    }

    /// Imports a bundle's bytes; what it brought, as JSON.
    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<String, Failure> {
        let summary = self.inner.client.bundles.import(bytes).await?;
        Ok(serde_json::to_string(&summary)?)
    }

    /// Every stream the screen draws from, as JSON events: the selected
    /// agent's screen as it moves, and the lists it shows.
    ///
    /// A screen that comes back — a hot restart, a page rebuilt, a client
    /// attached again — calls this once more with a new sink. The parts of
    /// the screen are handed to a task started at the first call, and that
    /// task outlives the sinks it writes to: it is started once, and every
    /// later call only takes the new sink. Starting a second task would need
    /// a second receiver, which a channel has only one of — the first task
    /// would hold it, the second would read nothing, and the screen would
    /// stop moving with nothing wrong to see.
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
                            let Some(part) = part else { break };
                            // A part goes out as the little JSON around its
                            // own, without a value tree in between. A sink
                            // that is not listening yet misses it and is sent
                            // the whole screen when it is.
                            let Ok(step) = serde_json::to_value(&part) else {
                                continue;
                            };
                            emit(&task, json!({"type": "step", "step": step}));
                        }
                    }
                }
            });
        }
        // A screen that just started listening is told the whole of it
        // again: what it missed while nothing listened is not lost.
        if let Some(id) = inner.selected.lock().unwrap().clone() {
            inner.client.rescreen(&id);
        }
        forward(
            &handle,
            &inner,
            inner.client.agent_list(),
            "agents",
            |list| json!(list),
        );
        forward(
            &handle,
            &inner,
            inner.client.story_list(),
            "stories",
            |list| json!(list),
        );
        forward(
            &handle,
            &inner,
            inner.client.narrator_list(),
            "narrators",
            |list| json!(list),
        );
        forward(&handle, &inner, inner.client.models(), "models", |list| {
            json!(list)
        });
    }

    /// The screen is done with this client: wake its tasks and shut the stream.
    fn stop(&self) {
        let _ = self.inner.stopped.send(true);
        *self.inner.sink.lock().unwrap() = None;
    }

    /// One command from a screen, as JSON. Returns what the command has to
    /// say back, as JSON.
    pub async fn send(&self, command: String) -> Result<String, Failure> {
        let command: Value = serde_json::from_str(&command)?;
        let kind = command["type"].as_str().unwrap_or_default();
        let inner = &self.inner;
        match kind {
            "close" => {
                self.stop();
                Ok("{}".into())
            }
            "chat" => {
                let id = self.agent()?;
                let content = prompt_content(&command)?;
                inner.client.prompts.chat(&id, &content).await?;
                Ok("{}".into())
            }
            "control" => {
                let id = self.agent()?;
                let action: ride_runtime::ControlAction =
                    serde_json::from_value(command["action"].clone())?;
                inner.client.prompts.control(&id, action).await?;
                Ok("{}".into())
            }
            "slash" => {
                let id = self.agent()?;
                let line = required(&command, "line")?;
                // A slash line names what a client does to its agent, so the
                // client is what runs it: each command is the request it
                // stands for, never a line sent to the daemon to read.
                if let Some((name, args)) = ride_runtime::slash::parse(line) {
                    let first = ride_runtime::slash::first_arg(args);
                    match name.as_str() {
                        // A summary is a turn the agent takes in.
                        "compact" => inner.client.prompts.compact(&id).await?,
                        "models" => match first {
                            Some(model) => inner.client.prompts.set_model(&id, model).await?,
                            None => {}
                        },
                        "effort" => {
                            let effort = match first {
                                Some("default") | None => None,
                                other => other,
                            };
                            inner.client.prompts.set_effort(&id, effort).await?;
                        }
                        "new" => {
                            inner
                                .client
                                .agents
                                .create(first.unwrap_or("agent"), None, None)
                                .await?;
                        }
                        _ => {}
                    }
                }
                Ok("{}".into())
            }
            "interrupt" => {
                let id = self.agent()?;
                inner.client.prompts.interrupt(&id).await?;
                Ok("{}".into())
            }
            "withdraw" => {
                let id = self.agent()?;
                let item = inner.client.prompts.withdraw(&id).await?;
                inner.client.refresh_pending(&id);
                Ok(json!({"withdrawn": item.as_ref().map(inbox_json)}).to_string())
            }
            "answer_question" => {
                let id = self.agent()?;
                let question = command["question"].as_str().unwrap_or_default();
                if question.is_empty() {
                    return Err("no question to answer".into());
                }
                let answers: Vec<AskAnswer> = serde_json::from_value(
                    command
                        .get("answers")
                        .cloned()
                        .ok_or_else(|| Failure::invalid("answers are needed"))?,
                )?;
                inner.client.prompts.answer(&id, question, &answers).await?;
                Ok("{}".into())
            }
            "start_agent" => {
                let name = command["name"].as_str().unwrap_or_default();
                let model = command["model"].as_str();
                let effort = command["effort"].as_str();
                let content = prompt_content(&command)?;
                let info = inner
                    .client
                    .start_agent(name, model, effort, content)
                    .await?;
                Ok(json!({"id": info.record.id}).to_string())
            }
            "delete_agent" => {
                let id = required(&command, "id")?;
                inner.client.agents.delete(id).await?;
                Ok("{}".into())
            }
            "start_save" => {
                let story = required(&command, "story")?;
                let model = command["model"].as_str();
                let id = inner.client.start_save(story, model).await?;
                Ok(json!({ "id": id }).to_string())
            }
            "delete_story" => {
                let id = required(&command, "id")?;
                inner.client.stories.delete(id).await?;
                Ok("{}".into())
            }
            "delete_narrator" => {
                let id = required(&command, "id")?;
                inner.client.narrators.delete(id).await?;
                Ok("{}".into())
            }
            "character" => {
                let narrator = command["narrator"].as_str().unwrap_or_default();
                let id = command["id"].as_str().unwrap_or_default();
                let card = inner.client.prompts.character(narrator, id).await?;
                Ok(json!({"character": card}).to_string())
            }
            "self" => {
                let id = required(&command, "id")?;
                let state = inner.client.agents.self_state(id).await?;
                Ok(json!({ "self": state }).to_string())
            }
            "narrator_logs" => {
                let narrator = required(&command, "narrator")?;
                // The log lives in the save's document: this client reads its
                // own copy, filtered and cut here.
                let name = required(&command, "scope")?;
                let character = (name == "character")
                    .then(|| required(&command, "character"))
                    .transpose()?;
                let scope = log_scope(name, character)?;
                let kind = command["kind"]
                    .as_str()
                    .map(|kind| {
                        ride_runtime::LogKind::parse(kind)
                            .ok_or_else(|| Failure::invalid(format!("unknown log kind `{kind}`")))
                    })
                    .transpose()?;
                let filter = ride_runtime::LogFilter {
                    scope,
                    kind,
                    query: command["query"].as_str().map(str::to_string),
                    before: command["before"].as_str().map(str::to_string),
                    limit: command["limit"]
                        .as_u64()
                        .ok_or_else(|| Failure::invalid("a limit is needed"))?
                        as usize,
                };
                let page = inner.client.prompts.logs(narrator, &filter).await?;
                Ok(serde_json::to_string(&page)?)
            }
            "config" => {
                let config = inner.client.agents.config().await?;
                Ok(json!({"config": config}).to_string())
            }
            "export_settings" => {
                let text = inner.client.agents.export_settings().await?;
                Ok(json!({ "settings": text }).to_string())
            }
            "import_settings" => {
                let raw = command["text"].as_str().unwrap_or_default();
                let models = inner.client.agents.import_settings(raw).await?;
                Ok(json!({ "models": models }).to_string())
            }
            "save_config" => {
                let patch: ride_runtime::RideConfigPatch =
                    serde_json::from_value(command["config"].clone())?;
                let models = inner.client.agents.save_config(&patch).await?;
                Ok(json!({"models": models}).to_string())
            }
            "reload" => {
                let models = inner.client.agents.reload().await?;
                Ok(json!({"models": models}).to_string())
            }
            "set_model" => {
                let id = self.agent()?;
                let model = required(&command, "model")?;
                inner.client.prompts.set_model(&id, model).await?;
                Ok("{}".into())
            }
            "set_effort" => {
                let id = self.agent()?;
                let effort = command["effort"].as_str();
                inner.client.prompts.set_effort(&id, effort).await?;
                Ok("{}".into())
            }
            other => Err(format!("unknown command {other}").into()),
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
    // The sink is taken out of the lock before it is written to: `add` hands
    // the line to the other side of the bridge, and a screen that is slow to
    // take one holds this call here. Held under the lock, that wait would
    // also keep `events` from attaching a new sink — the screen would stop
    // moving with nothing wrong to see, and only a restart would mend it.
    let held = inner.sink.lock().unwrap().clone();
    let Some(sink) = held else { return };
    // A sink that would not take this line has no reader left: it is dropped
    // for the next `events` call to fill. The parts of a screen go on being
    // folded meanwhile — a screen that attaches again is told the whole
    // screen, and what it missed is not lost by a listener that went away
    // and came back.
    if sink.add(line).is_err() {
        let mut slot = inner.sink.lock().unwrap();
        *slot = None;
    }
}

/// The log scope `name` names; a character scope carries `character`.
fn log_scope(name: &str, character: Option<&str>) -> Result<ride_runtime::LogScope, Failure> {
    ride_runtime::LogScope::parse(name, character).ok_or_else(|| {
        Failure::invalid(match name {
            "character" => "a character log names a character".to_string(),
            other => format!("unknown log scope `{other}`"),
        })
    })
}

/// A text field a command cannot do without.
fn required<'a>(command: &'a Value, key: &str) -> Result<&'a str, Failure> {
    command[key]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Failure::invalid(format!("`{key}` is needed")))
}

/// What a prompt carries, as the blocks the daemon reads: its words, then
/// each attached image.
fn prompt_content(command: &Value) -> Result<Vec<ContentBlock>, Failure> {
    let text = command["text"].as_str().unwrap_or_default();
    let mut images = Vec::new();
    for image in command["attachments"].as_array().into_iter().flatten() {
        let media_type = required(image, "media_type")?;
        let data = required(image, "data")?;
        images.push((media_type.to_string(), data.to_string()));
    }
    Ok(ride_runtime::prompt_blocks(text, &images))
}

fn inbox_json(item: &ride_runtime::InboxItem) -> Value {
    serde_json::to_value(ride_daemon::view::take_back_line(item)).unwrap_or(Value::Null)
}

// ---- the chat as a screen reads it ----

/// A row, as a screen draws it: a handle on the record, not a copy of it.
///
/// It names the conversation and the record, and shapes the row when it is
/// asked. Holding the record whole instead meant the copy went stale the
/// moment the document moved: the screen had to know whether its copy still
/// stood, ask for another one, and keep track of which row each copy
/// belonged to. A handle cannot go stale — asking it again is the answer.
pub struct RowView {
    client: DaemonClient,
    agent: String,
    /// The record this row is, named for a watch on it and for anyone asking
    /// which record a row stands for.
    id: Uuid,
    /// The place the row is drawn at, which is what it is read by: a row is a
    /// place in the conversation, and a place is one read of the document.
    index: usize,
    /// Where a watch on this row runs: the same runtime the streams and the
    /// forwarding tasks already run on.
    handle: Handle,
}

impl RowView {
    /// The row as it stands now, shaped from the copy held at this moment.
    #[frb(ignore)]
    fn shaped(&self) -> Option<ChatRow> {
        let narrators = self.client.narrator_list();
        let held_narrators = narrators.borrow();
        let avatars =
            ride_daemon::view::conversation_avatars(&self.agent, held_narrators.as_deref())?;
        let history = self.client.history();
        let held = history.borrow();
        self.client
            .prompts
            .row_view(held.as_ref()?, &self.agent, self.index, &avatars)
    }
}

/// One part of a row: text, dialogue, a thought, a call, a question, an
/// image, a notice or a control.
pub struct PartView(ChatPart);

/// Who sent a message.
pub struct SenderRef(SenderView);

/// An image a row draws: its reference and the size reserved for it.
pub struct ImageRef(ChatImage);

/// A row's whole shape, read in one crossing: what a screen draws of one
/// record. Asking for the role, the parts, the images and the sender each
/// shaped the row anew — four reads of the document for one draw.
pub struct RowShape {
    pub id: String,
    pub role: String,
    pub sender: Option<SenderRef>,
    pub images: Vec<ImageRef>,
    pub parts: Vec<PartView>,
}

impl RowView {
    /// The row as it stands now, shaped once for everything a screen draws of
    /// it: the id, the role, the sender, the images and the parts together.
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

    /// The record this row is, which is what it stands for whoever asks.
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

    /// Announces this row whenever its record moves.
    ///
    /// What is watched is the record's own map, so an answer taking sixty
    /// writes a second wakes that answer and no other row: the document is
    /// never asked who moved, because only the row that did is listening.
    ///
    /// The stream ends when the sink is dropped — when the row holding it is
    /// gone — and the watch ends with it.
    pub fn watch(&self, sink: StreamSink<()>) {
        // A row is the record and the live state beside it: what its answer
        // came to, and whether it is the one being written. Both live beside
        // the record, so both are watched.
        let mut history = self.client.history();
        let rows = self.client.prompts.clone();
        let agent = self.agent.clone();
        let index = self.index;
        let notify = sink.clone();
        // Told once as it opens, so a row already drawn is drawn without
        // waiting for the next thing to happen.
        if sink.add(()).is_err() {
            return;
        }
        let Some(watched) = rows.watch_row(&agent, index, move || {
            let _ = notify.add(());
        }) else {
            return;
        };
        self.handle.spawn(async move {
            // The live state moves without the record moving — an answer that
            // stopped, a call that started — and a row draws it, so it is told
            // too. A token moves neither, and a token is most of what arrives.
            while history.changed().await.is_ok() {
                if sink.add(()).is_err() {
                    break;
                }
            }
            drop(watched);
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
    pub fn pending(&self) -> bool {
        self.0.pending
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
        self.0.sizes.clone()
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
