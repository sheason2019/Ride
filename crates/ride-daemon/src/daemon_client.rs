//! The daemon, as this process holds it: one session, the dialing end of each
//! domain, reached through it, and what runs behind them — the connection
//! that serves the daemon's dispatch, and the daemon's streams folded into
//! the shapes a client shows. The counterpart of [`Daemon`], which assembles
//! the serving ends.
//!
//! The client is an assembly, not a catalogue. Every domain it offers is
//! built here, once, and held as a field — `client.agents` *is* the agents,
//! not a call that makes one.

use std::future::ready;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::StreamExt;
use futures::future::pending;
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use uuid::Uuid;

use ride_ai::ContentBlock;

use crate::agents::{AgentChange, AgentInfo, Agents, ModelEntry};
use crate::bundles::Bundles;
use crate::cache::Cache;
use crate::commands::Menu;
use crate::connection::{FrameStream, Message, serve};
use crate::credential::challenge::{Answer, Challenge, Issued};
use crate::credential::proof;
use crate::health::{Health, ResourceSnapshot};
use crate::http::{ApiError, Credential, Failure, Session, SseStream, post_unsigned};
use crate::media::Media;
use crate::narrators::{NarratorChange, NarratorInfo, Narrators};
use crate::prompts::{Frame, History, HistoryPage, Part, Prompts, VvReply, Writing};
use crate::stories::{Stories, StoryInfo};
use crate::{DEFAULT_PORT, Daemon, RidePaths, local_url};
use ride_runtime::LiveState;

/// How long a dispatch feed that ended waits to open again.
const REOPEN: Duration = Duration::from_millis(500);

/// How often a live feed says it is alive: a link unheard from past twice
/// this is taken down, wherever its socket stands.
const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long the watched agent's stream may keep quiet before the copy is
/// checked against the version the stream last named. A frame's arrival runs
/// the check; a stream that says nothing runs it for just as long.
const QUIET: Duration = Duration::from_secs(5);

/// How long [`DaemonClient::probe`] waits for a daemon to answer.
const PROBE_WAIT: Duration = Duration::from_secs(5);

/// Records kept while the history is shown at its end. Older ones are asked
/// for again when scrolled back to.
const KEEP: usize = 300;

/// The daemon, as this process holds it.
///
/// Building one starts serving the daemon's dispatch under this process's
/// connect id and following the daemon's streams, so a process builds one
/// and clones it: a second would take the first one's feed. Clones share
/// all of it; it stops once the last of them is dropped.
///
/// What the streams say is held as it is to be shown, each part in a
/// [`watch`] channel: [`Self::agent_list`], [`Self::models`], [`Self::menu`],
/// [`Self::resources`], [`Self::history`] and [`Self::errors`]. A borrow of
/// one holds it still; drop it before calling the client again.
#[derive(Clone)]
pub struct DaemonClient {
    /// The agents this daemon holds.
    pub agents: Agents,

    /// The Story archive: published Stories.
    pub stories: Stories,

    /// Portable Story and Agent bundles.
    pub bundles: Bundles,

    pub narrators: Narrators,

    /// The daemon's media files.
    pub media: Media,

    /// Each agent's prompts, and the events reporting them.
    pub prompts: Prompts,

    /// The daemon's own resource use.
    pub health: Health,

    running: Arc<Running>,
}

/// What runs behind a client. The tasks hold the domains and the state,
/// never the client, so the last clone dropped stops them.
struct Running {
    url: String,
    state: Arc<State>,
    /// The agent to follow, to the task that follows the streams.
    selects: mpsc::UnboundedSender<Option<String>>,
    /// The selected agent's screen as it moves, for a screen that draws it
    /// itself.
    screens: Mutex<Option<mpsc::UnboundedReceiver<Part>>>,
    dispatch: AbortHandle,
    streams: AbortHandle,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.dispatch.abort();
        self.streams.abort();
    }
}

impl DaemonClient {
    /// Creates a Narrator save and starts its Story as one move: a start
    /// that cannot be sent takes the new save with it.
    pub async fn start_save(
        &self,
        story_id: &str,
        model: Option<&str>,
    ) -> Result<String, ApiError> {
        let info = self.stories.start_narrator(story_id, model).await?;
        let id = info.record.id;
        // The first command rides the conversation's copy: the new save's
        // document is taken before its Story starts, for no stream of it is
        // open yet.
        let started = match self.prompts.pull(&id).await {
            Ok(()) => {
                self.prompts
                    .control(&id, ride_agent::ControlAction::StoryStart)
                    .await
            }
            Err(err) => Err(err),
        };
        if let Err(err) = started {
            let _ = self.narrators.delete(&id).await;
            return Err(err);
        }
        Ok(id)
    }

    /// Creates an agent and sends its first message as one move: a message
    /// that cannot be sent takes the new agent with it, so nothing is left
    /// without the turn it was made for.
    pub async fn start_agent(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
        content: Vec<ContentBlock>,
    ) -> Result<AgentInfo, ApiError> {
        let info = self.agents.create(name, model, effort).await?;
        if content.is_empty() {
            return Ok(info);
        }
        // The first command rides the conversation's copy: the new agent's
        // document is taken before the message, for no stream of it is open
        // yet.
        let sent = match self.prompts.pull(&info.record.id).await {
            Ok(()) => self.prompts.chat(&info.record.id, &content).await,
            Err(err) => Err(err),
        };
        if let Err(err) = sent {
            let _ = self.agents.delete(&info.record.id).await;
            return Err(err);
        }
        Ok(info)
    }

    /// The daemon at `url` if one is given; otherwise this machine's own —
    /// whoever holds the daemon lock, else the default port.
    ///
    /// The one constructor that asks the environment rather than the caller:
    /// which daemon to dial is a fact about this machine, and
    /// [`Daemon::running_url`] is where that fact is written down.
    pub fn connect(url: Option<String>) -> Self {
        let paths = RidePaths::default();
        let url = url
            .or_else(|| Daemon::running_url(&paths))
            .unwrap_or_else(|| local_url(DEFAULT_PORT));
        Self::with_files(paths, url)
    }

    /// The daemon at `base_url`, reached with tokens signed by the key in the
    /// home `paths` names, which a daemon serving that home checks them
    /// against.
    pub fn with_files(paths: RidePaths, base_url: impl Into<String>) -> Self {
        Self::assemble(Credential::Key(paths), base_url)
    }

    /// Whether the daemon at `base_url` answers within a few seconds, reached
    /// with `token`, or as [`Self::new`] would reach it without one (ensuring
    /// this machine's embedded daemon first, when the URL is this machine's).
    /// Nothing is followed or served.
    pub async fn probe(base_url: &str, token: Option<&str>) -> Result<(), ApiError> {
        let credential = match token {
            Some(token) => Credential::Token(token.to_string()),
            None => {
                let paths = RidePaths::default();
                if crate::is_loopback(base_url) {
                    let _ = Daemon::embedded_in(&paths).await;
                }
                Credential::Key(paths)
            }
        };
        let session = Session::new(credential, base_url);
        let answer = session.sse::<serde_json::Value>("/api/models/events");
        match tokio::time::timeout(PROBE_WAIT, answer).await {
            Ok(answer) => answer.map(drop),
            Err(_) => Err(ApiError::Other(format!(
                "no answer within {}s",
                PROBE_WAIT.as_secs()
            ))),
        }
    }

    /// An access token from the daemon at `base_url`, for proving `secret`:
    /// it hands a nonce and how to stretch the secret, and a right answer is
    /// issued a token. The secret never leaves this process.
    pub async fn login(base_url: &str, secret: &str) -> Result<String, ApiError> {
        let challenge: Challenge = post_unsigned(base_url, "/api/auth/challenge", &()).await?;
        let secret = secret.to_string();
        let stretch = challenge.stretch;
        let key = tokio::task::spawn_blocking(move || stretch.key(&secret))
            .await
            .map_err(|e| ApiError::Other(e.to_string()))??;
        let answer = Answer {
            proof: proof(&key, &challenge.nonce),
            nonce: challenge.nonce,
        };
        let issued: Issued = post_unsigned(base_url, "/api/auth/token", &answer).await?;
        Ok(issued.token)
    }

    /// The daemon at `base_url`, reached with `token`.
    pub fn with_token(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::assemble(Credential::Token(token.into()), base_url)
    }

    /// The daemon at `base_url`, using this machine's real `~/.ride`.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self::with_files(RidePaths::default(), base_url)
    }

    fn assemble(credential: Credential, base_url: impl Into<String>) -> Self {
        let session = Arc::new(Session::new(credential, base_url));
        let url = session.base_url().to_string();
        // What this client has read of that daemon: read first, filled by the
        // streams. It hangs under this machine's home, one directory per host.
        let cache = Cache::of(&RidePaths::default(), &url);
        let (agents, narrators, stories, bundles, media, prompts, health) = (
            Agents::new(session.clone()),
            Narrators::new(session.clone()),
            Stories::new(session.clone()),
            Bundles::new(session.clone()),
            Media::new(session.clone(), cache.clone()),
            Prompts::new(session.clone(), cache.clone()),
            Health::new(session.clone()),
        );
        let mut state = State::default();
        state.cache = Some(cache.clone());
        state.seed();
        let state = Arc::new(state);
        let (selects, selected) = mpsc::unbounded_channel();
        let (screens, raw_screens) = mpsc::unbounded_channel();
        *lock(&state.screens) = Some(screens);
        let follow = follow(
            state.clone(),
            Followed {
                agents: agents.clone(),
                narrators: narrators.clone(),
                stories: stories.clone(),
                prompts: prompts.clone(),
                health: health.clone(),
            },
            selected,
        );
        let running = Running {
            url,
            state,
            selects,
            screens: Mutex::new(Some(raw_screens)),
            dispatch: tokio::spawn(serve_dispatch(session)).abort_handle(),
            streams: tokio::spawn(follow).abort_handle(),
        };
        Self {
            agents,
            narrators,
            stories,
            bundles,
            media,
            prompts,
            health,
            running: Arc::new(running),
        }
    }

    /// Where the daemon this client talks to is reached.
    pub fn url(&self) -> &str {
        &self.running.url
    }

    /// The workspace's agents in listing order; `None` until the agents'
    /// stream first lists them.
    pub fn agent_list(&self) -> watch::Receiver<Option<Vec<AgentInfo>>> {
        self.running.state.agent_list.subscribe()
    }

    /// The published Stories; `None` until the archive stream first lists them.
    pub fn story_list(&self) -> watch::Receiver<Option<Vec<StoryInfo>>> {
        self.running.state.story_list.subscribe()
    }

    /// The Narrator saves; `None` until their stream first lists them.
    pub fn narrator_list(&self) -> watch::Receiver<Option<Vec<NarratorInfo>>> {
        self.running.state.narrator_list.subscribe()
    }

    /// The models an agent can be built from; `None` until they are read.
    pub fn models(&self) -> watch::Receiver<Option<Vec<ModelEntry>>> {
        self.running.state.models.subscribe()
    }

    /// The slash menu, with the daemon's commands once they are read.
    pub fn menu(&self) -> watch::Receiver<Menu> {
        self.running.state.menu.subscribe()
    }

    /// The daemon's resource use, once it has reported it.
    pub fn resources(&self) -> watch::Receiver<Option<ResourceSnapshot>> {
        self.running.state.resources.subscribe()
    }

    /// The history of the agent last [selected](Self::select).
    pub fn history(&self) -> watch::Receiver<History> {
        self.running.state.history.subscribe()
    }

    /// Why each stream broke off, until it opens again.
    pub fn errors(&self) -> watch::Receiver<StreamErrors> {
        self.running.state.errors.subscribe()
    }

    /// Shows what the conversation's inbox holds, before the daemon says a
    /// word of it: the message a send just appended, or the one a withdraw
    /// just took out, read from this client's own copy of the document. What
    /// the daemon answers settles it further, as the document moves.
    pub fn refresh_pending(&self, agent_id: &str) {
        let pending = self.prompts.inbox_lines(agent_id);
        self.running
            .state
            .history
            .send_modify(|h| h.set_pending(pending));
        self.running.state.publish_live(agent_id);
    }

    /// Shows `agent_id`'s history instead, from what this client kept of it
    /// until its stream says the rest.
    pub fn select(&self, agent_id: &str) {
        self.running.state.select(Some(agent_id));
        // The screen opens on the copy this client keeps, without waiting for
        // the stream, which then names the versions that carry what the copy
        // lacks. The stream is opened once the copy is in hand, so a first
        // frame never lands before there is a copy to aim a round at. A
        // daemon that is away still leaves it readable.
        let state = self.running.state.clone();
        let prompts = self.prompts.clone();
        let selects = self.running.selects.clone();
        let id = agent_id.to_string();
        tokio::spawn(async move {
            let held = prompts.load_cached(&id).await;
            if lock(&state.selected).as_deref() != Some(id.as_str()) {
                return;
            }
            let _ = selects.send(Some(id.clone()));
            let Some(draft) = held else {
                // No copy of this conversation here at all — a machine
                // pointed at a daemon for the first time. The rows still have
                // to be asked for, and the only thing that asks is a screen
                // told the conversation moved; the pull the stream then makes
                // fills the ids and nothing reads a record, so a first
                // opening drew a status line over an empty page.
                state.history.send_modify(|h| h.want_latest());
                state.publish_moved(&id, None, None);
                state.publish_live(&id);
                return;
            };
            let writing = Writing {
                text: draft.clone(),
                row: None,
            };
            state.history.send_modify(|h| {
                h.attach(true, LiveState::default());
                h.set_draft(Some(writing.clone()));
            });
            // The copy a client kept is what a screen opens on: no row came
            // from the stream, so the screen reads the listing whole.
            state.publish_moved(&id, Some(listing_len(&state)), None);
            state.publish_live(&id);
        });
    }

    /// Sends the whole screen again: what a screen that just started
    /// listening is told.
    pub fn rescreen(&self, agent_id: &str) {
        *lock(&self.running.state.sent) = Sent::default();
        self.running
            .state
            .publish_moved(agent_id, Some(listing_len(&self.running.state)), None);
        self.running.state.publish_live(agent_id);
    }

    /// Stops following any agent's history and clears what was held.
    pub fn unselect(&self) {
        self.running.state.select(None);
        let _ = self.running.selects.send(None);
    }

    /// Whether the history is shown at its end: while it is, each record
    /// that comes drops the oldest ones past what is kept.
    pub fn set_following(&self, following: bool) {
        self.running
            .state
            .following
            .store(following, Ordering::Relaxed);
    }

    /// Whether a snapshot still waits for its newest page, and which one.
    /// Taken once, so the caller reads it no more than once.
    pub fn take_latest_request(&self) -> Option<u64> {
        let mut latest = None;
        self.running.state.history.send_if_modified(|h| {
            latest = h.take_latest_request();
            false
        });
        latest
    }

    /// The selected agent's screen as it moves, for a screen that draws it
    /// itself.
    pub fn take_screens(&self) -> Option<mpsc::UnboundedReceiver<Part>> {
        lock(&self.running.screens).take()
    }

    /// Reads the page of history before the first record held, unless it
    /// reaches the start or is being read already.
    pub fn load_older(&self) {
        let Some((agent_id, before)) = self.running.state.take_older_request() else {
            return;
        };
        let (prompts, state) = (self.prompts.clone(), self.running.state.clone());
        tokio::spawn(async move {
            let page = prompts
                .history(&agent_id, Some(before), History::PAGE)
                .await;
            state.apply_older(&agent_id, before, page);
        });
    }

    /// Reads the newest page after a snapshot, which carries ids only, and
    /// joins it to what the stream has delivered since. A read that fails
    /// opens the stream again: the snapshot it starts from asks for the page
    /// anew, so the retry is the same one every break takes.
    pub fn load_latest(&self, generation: u64) {
        let Some(agent_id) = lock(&self.running.state.selected).clone() else {
            return;
        };
        let (prompts, state) = (self.prompts.clone(), self.running.state.clone());
        tokio::spawn(async move {
            let page = prompts.history(&agent_id, None, History::PAGE).await;
            state.apply_latest(&agent_id, generation, page);
        });
    }
}

/// Why each of the daemon's streams broke off, until that stream opens again.
/// One stream opening clears only its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamErrors {
    pub agents: Option<Failure>,
    pub stories: Option<Failure>,
    pub narrators: Option<Failure>,
    /// The selected agent's stream, or a page of its history.
    pub agent: Option<Failure>,
    pub models: Option<Failure>,
    pub health: Option<Failure>,
}

impl StreamErrors {
    /// Why the daemon itself could not be reached, once one of its streams
    /// broke off.
    pub fn daemon(&self) -> Option<&Failure> {
        [
            &self.agents,
            &self.stories,
            &self.narrators,
            &self.models,
            &self.health,
        ]
        .into_iter()
        .find_map(|error| error.as_ref())
    }
}

/// Which stream an error is of.
type Slot = fn(&mut StreamErrors) -> &mut Option<Failure>;

/// What the streams have said, each part where it is watched.
struct State {
    agent_list: watch::Sender<Option<Vec<AgentInfo>>>,
    story_list: watch::Sender<Option<Vec<StoryInfo>>>,
    narrator_list: watch::Sender<Option<Vec<NarratorInfo>>>,
    models: watch::Sender<Option<Vec<ModelEntry>>>,
    menu: watch::Sender<Menu>,
    resources: watch::Sender<Option<ResourceSnapshot>>,
    history: watch::Sender<History>,
    errors: watch::Sender<StreamErrors>,
    /// Bumped when a history page could not be read: the agent's stream is
    /// opened again, and its snapshot asks for the page anew.
    resync: watch::Sender<u64>,
    /// The agent whose history is held. Held while the history changes, so
    /// a step of an agent no longer selected never lands.
    selected: Mutex<Option<String>>,
    following: AtomicBool,
    /// What moves on a screen goes here once one takes it; no screen, no
    /// queue.
    screens: Mutex<Option<mpsc::UnboundedSender<Part>>>,
    /// Each part as last handed out: one that comes to the same is not
    /// handed out again.
    sent: Mutex<Sent>,
    /// The version of the selected agent's conversation the stream last
    /// named: what an ending and a silence are checked against, for the
    /// check a frame brings only runs while frames come.
    watched_vv: Mutex<Option<String>>,
    /// The version the daemon last named: what the syncer aims at. A frame
    /// only writes it down and wakes the syncer; nothing waits on the stream
    /// for a pull or a push to finish, so a slow transfer never stalls the
    /// frames behind it.
    target: Mutex<Option<String>>,
    /// Whether a syncer is walking. One runs at a time, and it reads the
    /// target again after each round, so a version that arrives while it
    /// works is not lost — and a second one is not started over the first,
    /// which would fetch the same bytes twice.
    syncing: AtomicBool,
    /// What this client has read of the daemon, kept as the daemon keeps it:
    /// the read side of the link. None in tests that hold no cache.
    cache: Option<Cache>,
}

/// What a screen was last told, so the same thing is not said twice: a cheap
/// stamp of the live state beside the rows. Nothing of the conversation is
/// kept here — a row moves once per streamed token, and a screen reads it
/// from its own copy of the document rather than being sent it.
#[derive(Debug, Default)]
struct Sent {
    /// A cheap stamp of the live state: what it was last said to hold, so a
    /// token that moved nothing in it says nothing.
    live_stamp: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            agent_list: watch::channel(None).0,
            story_list: watch::channel(None).0,
            narrator_list: watch::channel(None).0,
            models: watch::channel(None).0,
            menu: watch::channel(Menu::default()).0,
            resources: watch::channel(None).0,
            history: watch::channel(History::default()).0,
            errors: watch::channel(StreamErrors::default()).0,
            resync: watch::channel(0).0,
            selected: Mutex::new(None),
            following: AtomicBool::new(true),
            screens: Mutex::new(None),
            sent: Mutex::new(Sent::default()),
            watched_vv: Mutex::new(None),
            target: Mutex::new(None),
            syncing: AtomicBool::new(false),
            cache: None,
        }
    }
}

impl State {
    fn select(&self, agent_id: Option<&str>) {
        let mut selected = lock(&self.selected);
        *selected = agent_id.map(str::to_string);
        self.history.send_replace(History::default());
        *lock(&self.sent) = Sent::default();
        self.set_error(|e| &mut e.agent, None);
    }

    /// Starts the listings on what this client kept: a daemon that is away
    /// still leaves its agents, Stories and saves listed.
    fn seed(&self) {
        let Some(cache) = &self.cache else {
            return;
        };
        let mut agents = Vec::new();
        let mut stories = Vec::new();
        let mut narrators = Vec::new();
        for owner in cache.owners() {
            let dir = cache.owner(&owner);
            if let Some(info) = read_row::<StoryInfo>(&dir.join("story.json")) {
                stories.push(info);
                continue;
            }
            // A save keeps the Story it plays beside its own row; an agent
            // keeps none.
            if let Some(mut info) = read_row::<NarratorInfo>(&dir.join("agent.json")) {
                info.status = ride_agent::Status::Idle;
                info.busy = false;
                info.failed = None;
                info.interrupted = false;
                info.question = false;
                narrators.push(info);
            } else if let Some(mut info) = read_row::<AgentInfo>(&dir.join("agent.json")) {
                if info.record.is_narrator() {
                    // A save whose Story no longer parses is not an agent.
                    eprintln!(
                        "warning: save `{}` cannot be listed: its Story is missing",
                        info.record.id
                    );
                    continue;
                }
                // A run is not what a file remembers: what it was doing is
                // the stream's to say.
                info.status = ride_agent::Status::Idle;
                info.busy = false;
                info.failed = None;
                info.interrupted = false;
                info.question = false;
                agents.push(info);
            }
        }
        if !agents.is_empty() {
            self.agent_list.send_modify(|list| {
                AgentChange::Snapshot(agents).apply(list.get_or_insert_default());
            });
        }
        if !stories.is_empty() {
            self.story_list.send_replace(Some(stories));
        }
        if !narrators.is_empty() {
            self.narrator_list.send_modify(|list| {
                NarratorChange::Snapshot(narrators).apply(list.get_or_insert_default());
            });
        }
    }

    fn apply_change(&self, change: &AgentChange) {
        let before: Vec<String> = self
            .agent_list
            .borrow()
            .as_ref()
            .map(|list| list.iter().map(|info| info.record.id.clone()).collect())
            .unwrap_or_default();
        self.agent_list
            .send_modify(|list| change.apply(list.get_or_insert_default()));
        if matches!(change, AgentChange::Snapshot(_)) {
            self.clear_daemon_errors();
        }
        match change {
            AgentChange::Snapshot(all) => {
                for info in all {
                    self.keep_row(&info.record.id, "agent.json", info);
                }
                let kept: Vec<&str> = all.iter().map(|info| info.record.id.as_str()).collect();
                for id in before {
                    if !kept.contains(&id.as_str()) {
                        self.forget_row(&id);
                    }
                }
            }
            AgentChange::Changed(info) => self.keep_row(&info.record.id, "agent.json", info),
            AgentChange::Removed(id) => self.forget_row(id),
        }
    }

    fn apply_narrator_change(&self, change: &NarratorChange) {
        let before: Vec<(String, String)> = self
            .narrator_list
            .borrow()
            .as_ref()
            .map(|list| {
                list.iter()
                    .map(|info| (info.record.id.clone(), info.story.id.clone()))
                    .collect()
            })
            .unwrap_or_default();
        self.narrator_list
            .send_modify(|list| change.apply(list.get_or_insert_default()));
        if matches!(change, NarratorChange::Snapshot(_)) {
            self.clear_daemon_errors();
        }
        match change {
            NarratorChange::Snapshot(all) => {
                for info in all {
                    self.keep_row(&info.record.id, "agent.json", info);
                }
                let kept: Vec<&str> = all.iter().map(|info| info.record.id.as_str()).collect();
                for (id, _) in before {
                    if !kept.contains(&id.as_str()) {
                        self.forget_row(&id);
                    }
                }
            }
            NarratorChange::Changed(info) => self.keep_row(&info.record.id, "agent.json", info),
            NarratorChange::Removed(id) => self.forget_row(id),
        }
    }

    /// Keeps the published Stories as the cache has them: the first read of
    /// the archive is what a client starts from while the daemon is away.
    fn apply_story_list(&self, stories: &[StoryInfo]) {
        for info in stories {
            self.keep_row(&info.record.id, "story.json", info);
        }
    }

    /// Writes one owner's row where the daemon keeps it, in the background: a
    /// read is not made to wait on the cache.
    fn keep_row(&self, owner: &str, file: &str, row: &impl serde::Serialize) {
        let Some(cache) = self.cache.clone() else {
            return;
        };
        let Ok(json) = serde_json::to_vec(row) else {
            return;
        };
        let path = cache.row(owner, file);
        tokio::spawn(async move {
            let _ = cache.write(&path, &json).await;
        });
    }

    fn forget_row(&self, owner: &str) {
        let Some(cache) = self.cache.clone() else {
            return;
        };
        let owner = owner.to_string();
        tokio::spawn(async move { cache.remove(&owner).await });
    }

    /// Names the version the daemon stands at and wakes the syncer, without
    /// waiting for it: a frame only says where the document is, and the pull
    /// or push it leads to may take a while. Waiting here would hold every
    /// frame behind one transfer.
    ///
    /// One round at a time. A streamed answer names a version every window
    /// and a pull of a large conversation takes far more than a window;
    /// without the gate every version would start its own download of the
    /// same bytes and a screen would keep whichever finished last.
    fn aim_at(state: Arc<State>, agent_id: &str, vv: String, prompts: &Prompts) {
        *lock(&state.target) = Some(vv);
        if state.syncing.swap(true, Ordering::SeqCst) {
            // A syncer is already walking; it reads the target again after
            // its round and picks this up.
            return;
        }
        let agent_id = agent_id.to_string();
        let prompts = prompts.clone();
        tokio::spawn(async move {
            loop {
                // The target is read into a value of its own: the guard is
                // dropped before the round awaits, so the walk can be sent
                // to the executor.
                let aim = { lock(&state.target).clone() };
                let Some(target) = aim else { break };
                if !state.sync_once(&agent_id, &target, &prompts).await {
                    break;
                }
                // Nothing new named while the round ran: the target is what
                // was just settled, and the walk ends.
                let still = { lock(&state.target).clone() };
                if still.as_ref() == Some(&target) {
                    break;
                }
            }
            state.syncing.store(false, Ordering::SeqCst);
        });
    }

    /// One round of pulling and pushing, until this copy and the daemon's
    /// agree on the version `target` names. False says the round could not
    /// finish — the syncer stops and the next frame starts it again.
    async fn sync_once(&self, agent_id: &str, target: &str, prompts: &Prompts) -> bool {
        // A round is a loop, not a recursion: each turn closes one gap —
        // a pull while this copy is behind, a push while it is ahead — and
        // the next turn asks again with what the last one left, until the
        // two stand at the same version.
        let mut aim = target.to_string();
        loop {
            // No copy at all is the one case the version cannot describe: a
            // conversation this client has never read stands behind every
            // version, and what it lacks is the document whole. The pull asks
            // with no `vv` and opens the copy, and the round goes on from
            // there — so a first opening needs nothing but the version the
            // stream named.
            let Some(local) = prompts.version(agent_id) else {
                if !self.pull(agent_id, None, prompts).await {
                    return false;
                }
                continue;
            };
            if local == aim {
                self.publish_sync_state(agent_id, true, aim, true);
                return true;
            }
            if !prompts.holds(agent_id, &aim) {
                // Behind: pull what the daemon has and this copy lacks.
                if !self.pull(agent_id, Some(&local), prompts).await {
                    return false;
                }
                continue;
            }
            // Ahead: hand the daemon what this copy wrote and it lacks.
            let Some(named) = self.push(agent_id, &aim, prompts).await else {
                return false;
            };
            aim = named;
        }
    }

    /// Pulls what the daemon holds and this copy lacks: one GET, its bytes
    /// bare, folded into the copy. `local` is the version the copy stands at,
    /// which is what the request asks the difference from; none is a copy
    /// that holds nothing, and the answer is the document whole.
    async fn pull(&self, agent_id: &str, local: Option<&str>, prompts: &Prompts) -> bool {
        let bytes = match prompts
            .session()
            .bytes(&crate::prompts::doc_path(agent_id, local))
            .await
        {
            Ok(bytes) => bytes,
            Err(err) => {
                // The question a resync asks is which path failed, and a
                // reason that names only the shape of the failure answers it
                // for nobody: a first opening that drew nothing read "a pull
                // would not read" and said nothing about why. The answer is
                // printed beside the reason, where the reason is printed.
                self.request_resync_because("a pull would not read");
                if std::env::var_os("RIDE_RESYNC_LOG").is_some() {
                    let f = err.failure();
                    use std::io::Write;
                    let path = std::env::var("HOME").unwrap_or_default();
                    if let Ok(mut file) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(format!("{path}/pullfail.log"))
                    {
                        let _ = writeln!(
                            file,
                            "code={} message={} detail={:?}",
                            f.code, f.message, f.detail
                        );
                    }
                }
                return false;
            }
        };
        if bytes.is_empty() {
            return true;
        }
        let text = Prompts::update_of(&bytes);
        let Ok((records, writing)) = prompts.apply_update(agent_id, &text).await else {
            self.request_resync_because("a pull would not apply");
            return false;
        };
        self.land(agent_id, records, writing, prompts);
        true
    }

    /// Pushes what this copy wrote and the daemon lacks. Answers the version
    /// the daemon stands at after taking it, which the round goes on from —
    /// so it is never written back to the target here: the round's own answer
    /// is what a later frame is compared against.
    async fn push(&self, agent_id: &str, vv: &str, prompts: &Prompts) -> Option<String> {
        let update = prompts.ahead_update(agent_id, vv)?;
        let reply = prompts
            .session()
            .put_bytes::<VvReply>(&crate::prompts::doc_path(agent_id, None), update)
            .await
            .ok()?;
        prompts.name_version(agent_id, &reply.vv);
        Some(reply.vv)
    }

    /// Folds what a pull applied into the screen's history.
    fn land(
        &self,
        agent_id: &str,
        records: Vec<ride_runtime::store::model::prompts::Model>,
        writing: Writing,
        prompts: &Prompts,
    ) {
        let trim = self.following.load(Ordering::Relaxed);
        let pending = prompts.inbox_lines(agent_id);
        // The record a token moved is the one the document says is being
        // written; the length is the one this pull brought.
        let writing_row = writing.text.as_ref().map(|text| text.id);
        let before = self.history.borrow().rows().len();
        self.history.send_modify(|h| {
            h.append(records);
            h.set_draft(Some(writing));
            h.set_pending(pending);
            if trim {
                h.keep_last(KEEP);
            }
        });
        let after = self.history.borrow().rows().len();
        self.publish_moved(agent_id, (before != after).then_some(after), writing_row);
        self.publish_live(agent_id);
    }

    /// One frame of `agent_id`'s stream; one of an agent no longer selected is
    /// dropped. The live state is applied to the copy's ephemeral store and
    /// the screen is told what it comes to; a version is not applied at all —
    /// it aims the syncer, which fetches or sends the bytes by its own
    /// request.
    async fn apply_step(state: Arc<State>, agent_id: &str, frame: Frame, prompts: &Prompts) {
        if lock(&state.selected).as_deref() != Some(agent_id) {
            return;
        }
        match frame {
            Frame::Live { update } => {
                if prompts.held_rows(agent_id).is_none() {
                    // Nothing held: the opening's document has not been
                    // applied yet, and there is nothing to keep the state
                    // beside. It arrives on the next opening, when the copy
                    // that opening opened is here.
                    return;
                }
                let live = match prompts.apply_live_snapshot(agent_id, &update).await {
                    Ok(live) => live,
                    Err(err) => {
                        state.agent_stream_broke(agent_id, err);
                        state.request_resync_because("the live state would not open");
                        return;
                    }
                };
                state.publish_menu(&live.commands);
                state.history.send_modify(|h| h.set_live(live));
                state.publish_live(agent_id);
            }
            // A version is not applied here: the document never travels on
            // the stream. What this copy does about one is its own request —
            // pull what it lacks, push what the daemon lacks — and `aim_at`
            // keeps one of each in flight, so a burst of versions during a
            // streamed answer cannot stack up downloads of the same whole.
            Frame::Vv { vv } => State::aim_at(state.clone(), agent_id, vv, prompts),
            // The opening's last frame names a version like any other, so it
            // aims the syncer the same way. What it adds is that the opening
            // arrived whole: the moment to drop a break the last one left on
            // screen and re-list what the copy now holds.
            Frame::Ready { vv } => {
                state.set_error(|e| &mut e.agent, None);
                state.publish_moved(agent_id, Some(listing_len(&state)), None);
                State::aim_at(state.clone(), agent_id, vv, prompts);
            }
        }
    }

    /// The menu the commands a client offers make, when they changed.
    fn publish_menu(&self, commands: &[ride_runtime::slash::Command]) {
        let menu = Menu::new(commands.to_vec());
        if *self.menu.borrow() != menu {
            self.menu.send_replace(menu);
        }
    }

    /// Tells a screen the stream of `agent_id` is not open: what the copy
    /// holds is all it will hold until the stream comes back.
    fn publish_offline(&self, agent_id: &str) {
        self.publish_sync_state(agent_id, false, String::new(), false);
    }

    /// Tells a screen how the copy stands against the version the daemon
    /// named: whether what it holds is that version, and whether the stream
    /// that says so is open.
    fn publish_sync_state(&self, agent_id: &str, synced: bool, version: String, online: bool) {
        if !self.listening(agent_id) {
            return;
        }
        if let Some(screens) = lock(&self.screens).as_ref() {
            let _ = screens.send(Part::Sync {
                synced,
                version,
                online,
            });
        }
    }

    /// Tells a screen that the conversation moved, and what of it: whether
    /// the rows it lists are not the ones it held, and which rows' bodies
    /// moved. A screen reads those rows from its own copy of the document and
    /// leaves the rest alone; nothing derived travels here.
    ///
    /// `rows` is what the update touched, not a diff worked out against what
    /// a screen was last sent: the stream carries one update per move, and a
    /// screen reads a row for a token as readily as for a rewind.
    ///
    /// `listing` is how long the listing is, when the ids themselves moved —
    /// a row joined, a rewind took rows out. It is said only when it changed:
    /// a screen keys its rows by place, so the length is what it draws, and a
    /// sender that already counted it says the number rather than saying "it
    /// moved" and making the screen ask.
    ///
    /// `writing` is the record a token moved, when one did.
    fn publish_moved(&self, agent_id: &str, listing: Option<usize>, writing: Option<Uuid>) {
        if !self.listening(agent_id) {
            return;
        }
        self.deliver(Part::Moved { listing, writing });
    }

    /// Tells a screen the live state beside the rows moved: what the agent is
    /// doing, the inbox, the questions and the running calls. What it comes to
    /// stays in the store that holds it — a screen asks for it there — so the
    /// saying costs a stamp, and a streamed token, which moves none of it,
    /// says nothing.
    fn publish_live(&self, agent_id: &str) {
        if !self.listening(agent_id) {
            return;
        }
        // Building the state clones the inbox, the calls and their output, and
        // a token moves none of it: whether anything moved is answered by a
        // string first.
        let stamp = self.history.borrow().live_stamp();
        {
            let mut sent = lock(&self.sent);
            if sent.live_stamp.as_deref() == Some(stamp.as_str()) {
                return;
            }
            sent.live_stamp = Some(stamp);
        }
        self.deliver(Part::Live);
    }

    /// Whether `agent_id` is the conversation a screen is drawing.
    fn listening(&self, agent_id: &str) -> bool {
        lock(&self.selected).as_deref() == Some(agent_id)
    }

    /// Hands one part to the screen. A part it cannot take is sent when it
    /// listens again, not before.
    fn deliver(&self, part: Part) -> bool {
        let delivered = lock(&self.screens)
            .as_ref()
            .is_some_and(|screens| screens.send(part).is_ok());
        if !delivered {
            // Nothing is listening: everything is sent again once something
            // does.
            *lock(&self.sent) = Sent::default();
        }
        delivered
    }

    /// The selected agent, and the record older records are wanted before.
    /// Asked once until they come or are abandoned.
    fn take_older_request(&self) -> Option<(String, Uuid)> {
        let selected = lock(&self.selected);
        let agent_id = selected.clone()?;
        let mut before = None;
        self.history.send_if_modified(|h| {
            before = h.take_older_request();
            false
        });
        Some((agent_id, before?))
    }

    /// The page of `agent_id`'s history from before `before`, or why it
    /// could not be read.
    fn apply_older(&self, agent_id: &str, before: Uuid, page: Result<HistoryPage, ApiError>) {
        let selected = lock(&self.selected);
        if selected.as_deref() != Some(agent_id) {
            return;
        }
        match page {
            Ok(page) => self.history.send_modify(|h| {
                h.prepend_older(before, page.records);
                h.merge_assets(page.assets);
            }),
            Err(err) => {
                self.history.send_if_modified(|h| {
                    h.abandon_older();
                    false
                });
                self.set_error(|e| &mut e.agent, Some(err.failure()));
            }
        }
    }

    /// The newest page of `agent_id`'s history, joined to what the stream
    /// delivered since the snapshot it was read for. A page that could not be
    /// read or joined asks for the stream to open again: its snapshot carries
    /// the ids and the read starts over, instead of retrying on its own.
    fn apply_latest(&self, agent_id: &str, generation: u64, page: Result<HistoryPage, ApiError>) {
        let selected = lock(&self.selected);
        if selected.as_deref() != Some(agent_id) {
            return;
        }
        let mut current = false;
        let mut error = None;
        self.history.send_modify(|h| {
            if h.generation() != generation {
                return;
            }
            current = true;
            match page {
                Ok(page) => h.absorb(page.records, page.assets),
                Err(err) => error = Some(err),
            }
        });
        if !current {
            return;
        }
        if let Some(err) = error {
            self.set_error(|e| &mut e.agent, Some(err.failure()));
            self.request_resync_because("a page would not read");
        }
    }

    /// A broken stream of `agent_id`'s, which reopens unless the error lasts.
    fn agent_stream_broke(&self, agent_id: &str, err: ApiError) {
        self.publish_offline(agent_id);
        if lock(&self.selected).as_deref() == Some(agent_id) {
            self.set_error(|e| &mut e.agent, Some(err.failure()));
        }
    }

    /// Asks the stream to open again: the snapshot it starts from carries the
    /// ids and the current record, and the newest page is read once more.
    /// `why` is kept for the diagnosis below.
    fn request_resync_because(&self, why: &'static str) {
        // A stream that reopens costs the wait before it opens and whatever
        // the daemon owes it. `RIDE_RESYNC_LOG` prints each request with the
        // reason, so a stutter that shows up in use can be traced to the
        // path that caused it instead of guessed at.
        if std::env::var_os("RIDE_RESYNC_LOG").is_some() {
            eprintln!("resync: {why}");
        }
        self.request_resync();
    }

    fn request_resync(&self) {
        self.resync
            .send_modify(|round| *round = round.wrapping_add(1));
    }

    fn set_error(&self, slot: Slot, error: Option<Failure>) {
        self.errors.send_if_modified(|errors| {
            let current = slot(errors);
            let changed = *current != error;
            *current = error;
            changed
        });
    }

    fn clear_daemon_errors(&self) {
        self.errors.send_if_modified(|errors| {
            let had = errors.daemon().is_some();
            errors.agents = None;
            errors.stories = None;
            errors.narrators = None;
            errors.models = None;
            errors.health = None;
            had
        });
    }

    /// What one of the streams said: its item, or why it broke off.
    fn heard<T>(&self, slot: Slot, heard: Result<T, ApiError>, apply: impl FnOnce(T)) {
        match heard {
            Ok(item) => {
                apply(item);
                self.clear_daemon_errors();
            }
            Err(err) => self.set_error(slot, Some(err.failure())),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every row the history holds, oldest first: what a screen reads again when
/// it is told the listing moved, or is shown a copy it kept.
/// How many rows the listing holds: the number a screen draws by, read from
/// the history that holds it without building the list.
fn listing_len(state: &State) -> usize {
    state.history.borrow().rows().len()
}

/// The rows one update touched: the row it appended, when it appended one,
/// and the row being written, which is the one a token moves. What a rewind
/// or a fork took out is not a body that moved — the listing says that — so
/// no row is named for it.
/// This process's connection to the server `session` reaches, running the
/// dispatch tools in this process's working directory: the feed kept open,
/// reopened after each one ends, and each call's frames posted back on a
/// request of its own. Every call in flight ends with it.
///
/// A reopened feed declares the same `connect_id`, so new calls find it
/// again; the calls of the feed that ended failed with it, on both ends.
async fn serve_dispatch(session: Arc<Session>) {
    let path = feed_path();
    loop {
        if let Ok(feed) = session.sse::<Message>(&path).await {
            let messages = feed
                .take_while(|message| ready(message.is_ok()))
                .filter_map(|message| ready(message.ok()));
            let served = serve(Box::pin(messages), |task_id, frames| {
                let session = session.clone();
                async move {
                    let path = format!("/api/exec/{task_id}");
                    let _ = session.post_stream(&path, ndjson_body(frames)).await;
                }
            });
            // The feed's heartbeat: a word every so often, so the server
            // never has to take a quiet-but-alive link for a dead one — and
            // a dead one is found within its beat, not a TCP timeout away.
            tokio::pin!(served);
            let mut beat = tokio::time::interval(HEARTBEAT);
            loop {
                tokio::select! {
                    _ = &mut served => break,
                    _ = beat.tick() => {
                        let _ = session
                            .post_bytes::<serde_json::Value>("/api/dispatch/ping", Vec::new())
                            .await;
                    }
                }
            }
        }
        tokio::time::sleep(REOPEN).await;
    }
}

/// The feed's path, declaring where this process's tools run. The machine
/// is its stable identity — not this process's `connect_id`, which every
/// restart redraws — so an agent's context, once it names this machine,
/// follows the process that serves it now.
fn feed_path() -> String {
    let cwd = std::env::current_dir()
        .map(|cwd| cwd.display().to_string())
        .unwrap_or_default();
    let default_cwd = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".ride").display().to_string())
        .unwrap_or_default();
    let id = RidePaths::default().machine_id();
    let machine = format!("{}-{}-{id}", std::env::consts::OS, std::env::consts::ARCH);
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("cwd", &cwd)
        .append_pair("os", std::env::consts::OS)
        .append_pair("arch", std::env::consts::ARCH)
        .append_pair("machine", &machine)
        .append_pair("default_cwd", &default_cwd)
        .finish();
    format!("/api/dispatch?{query}")
}

/// A call's frames as a request body: one JSON line per frame.
fn ndjson_body(frames: FrameStream) -> reqwest::Body {
    reqwest::Body::wrap_stream(frames.map(|frame| {
        let line = serde_json::to_string(&frame).unwrap_or_default() + "\n";
        Ok::<_, std::io::Error>(bytes::Bytes::from(line))
    }))
}

/// The domains the streams are read through.
struct Followed {
    agents: Agents,
    narrators: Narrators,
    stories: Stories,
    prompts: Prompts,
    health: Health,
}

/// Folds the daemon's streams into `state`: the agents', the models', the
/// health's, and the stream of the agent last `selected`.
/// Each stream reopens itself.
async fn follow(
    state: Arc<State>,
    domains: Followed,
    mut selected: mpsc::UnboundedReceiver<Option<String>>,
) {
    let mut changes = domains.agents.changes();
    let mut narrator_changes = domains.narrators.changes();
    let mut story_changes = domains.stories.changes();
    let mut model_lists = domains.agents.watch_models();
    let mut snapshots = domains.health.events();
    let mut watched: Option<(String, SseStream<Frame>)> = None;
    let mut resync = state.resync.subscribe();
    let prompts = domains.prompts.clone();
    // A write of this client's own says so here: the syncer aims at whatever
    // the copy holds beyond the daemon, and the push happens without the
    // caller waiting for it.
    let (written, mut writes) = mpsc::unbounded_channel::<String>();
    prompts.watch_writes(written);
    // The stream's quiet, rearmed by every frame: what runs the version
    // check when no frame comes to run it.
    let mut quiet = Box::pin(tokio::time::sleep(QUIET));
    loop {
        tokio::select! {
            Some(agent_id) = selected.recv() => {
                watched = agent_id.map(|id| {
                    let steps = domains.prompts.events(&id);
                    (id, steps)
                });
                *lock(&state.watched_vv) = None;
                quiet
                    .as_mut()
                    .reset(tokio::time::Instant::now() + QUIET);
            }
            Some(change) = changes.next() => match change {
                Ok(change) => state.apply_change(&change),
                Err(err) => state.set_error(|e| &mut e.agents, Some(err.failure())),
            },
            Some(change) = narrator_changes.next() => match change {
                Ok(change) => state.apply_narrator_change(&change),
                Err(err) => state.set_error(|e| &mut e.narrators, Some(err.failure())),
            },
            Some(stories) = story_changes.next() => {
                state.heard(|e| &mut e.stories, stories, |stories| {
                    state.apply_story_list(&stories);
                    state.story_list.send_replace(Some(stories));
                });
            }
            Some(models) = model_lists.next() => {
                state.heard(|e| &mut e.models, models, |models| {
                    state.models.send_replace(Some(models));
                });
            }
            Some(snapshot) = snapshots.next() => {
                state.heard(|e| &mut e.health, snapshot, |snapshot| {
                    state.resources.send_replace(Some(snapshot));
                });
            }
            (agent_id, step) = next_step(&mut watched) => {
                if step.is_some() {
                    quiet.as_mut().reset(tokio::time::Instant::now() + QUIET);
                }
                match step {
                    Some(Ok(step)) => {
                        State::apply_step(state.clone(), &agent_id, step, &prompts).await;
                    }
                    Some(Err(err)) => state.agent_stream_broke(&agent_id, err),
                    None => {
                        // The stream ended. Opening it again names the
                        // versions that follow, and each one aims a round at
                        // what the copy lacks — so there is nothing to work
                        // out here, and nothing that a rewind's having cut
                        // the document short used to need.
                        state.publish_offline(&agent_id);
                        watched = None;
                        tokio::time::sleep(REOPEN).await;
                        if lock(&state.selected).as_deref() == Some(agent_id.as_str()) {
                            watched =
                                Some((agent_id.clone(), domains.prompts.events(&agent_id)));
                        } else {
                            *lock(&state.watched_vv) = None;
                        }
                    }
                }
            }
            _ = &mut quiet => {
                quiet.as_mut().reset(tokio::time::Instant::now() + QUIET);
                // A stream that keeps quiet runs no frame's check, and the
                // version it named may be one the copy never reached: a frame
                // missed while it stood silent is a take-in's removal the copy
                // never hears of. The check runs on the version last named,
                // and the stream the copy falls short of opens again.
                if let Some((agent_id, _)) = watched.as_ref() {
                    let behind = lock(&state.watched_vv)
                        .as_ref()
                        .is_some_and(|named| !prompts.holds(agent_id, named));
                    if behind {
                        state.request_resync_because("the stream went quiet short of its version");
                    }
                }
            }
            Some(written) = writes.recv() => {
                // The copy holds a write the daemon has not heard of. The
                // syncer is aimed at what the daemon was last known to
                // stand at — the copy holds that, so the round takes the
                // push side — and a push answers the version the daemon
                // reached, which the round then settles against.
                let Some(known) = prompts.told_version(&written) else { continue };
                State::aim_at(state.clone(), &written, known, &prompts);
            }
            _ = resync.changed() => {
                // The stream is opened again at once: unlike a stream that
                // broke, this one is being replaced on purpose, and the wait
                // a broken one is given would only hold the screen on what it
                // already has. The opening carries the version this copy
                // holds, so the daemon answers what is missing rather than
                // the conversation whole.
                if let Some((agent_id, _)) = watched.take() {
                    if lock(&state.selected).as_deref() == Some(agent_id.as_str()) {
                        watched = Some((agent_id.clone(), domains.prompts.events(&agent_id)));
                    }
                }
            },
        }
    }
}

/// A row this client kept, read back.
fn read_row<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The watched agent's next step, by the agent's id; never, while none is
/// watched.
async fn next_step(
    watched: &mut Option<(String, SseStream<Frame>)>,
) -> (String, Option<Result<Frame, ApiError>>) {
    match watched {
        Some((agent_id, steps)) => (agent_id.clone(), steps.next().await),
        None => pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_ai::{ContentBlock, Role};
    use ride_runtime::Prompt;
    use ride_runtime::store::model::prompts;

    fn user(n: u128) -> prompts::Model {
        prompts::Model {
            id: Uuid::from_u128(n),
            parent_id: None,
            created_at: Default::default(),
            sender: None,
            prompt: Prompt::Provider(ride_ai::Prompt {
                role: Role::User,
                content: vec![ContentBlock::Text { text: "hi".into() }],
            }),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: Default::default(),
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn attach(state: &State, records: Vec<prompts::Model>) {
        let live = ride_runtime::LiveState::default();
        state.history.send_modify(|h| h.attach(true, live));
        state
            .history
            .send_modify(|h| h.absorb(records, Default::default()));
    }

    fn held(state: &State) -> usize {
        state.history.borrow().records().len()
    }

    #[test]
    fn a_feed_declares_where_its_tools_run() {
        let path = feed_path();
        assert!(
            path.contains(&format!("os={}", std::env::consts::OS)),
            "{path}"
        );
        assert!(
            path.contains(&format!("arch={}", std::env::consts::ARCH)),
            "{path}"
        );
        assert!(
            path.contains(&format!(
                "machine={}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            )),
            "{path}"
        );
        assert!(path.contains("default_cwd="), "{path}");
    }

    #[test]
    fn selecting_another_agent_clears_what_was_shown() {
        let state = State::default();
        state.select(Some("a1"));
        attach(&state, vec![user(1)]);
        assert_eq!(held(&state), 1);
        state.select(Some("b1"));
        assert_eq!(held(&state), 0);
    }

    #[test]
    fn a_page_for_an_agent_no_longer_selected_is_dropped() {
        let state = State::default();
        state.select(Some("b1"));
        attach(&state, vec![user(2)]);
        state.apply_older(
            "a1",
            Uuid::from_u128(2),
            Ok(HistoryPage {
                records: vec![user(1)],
                assets: Default::default(),
            }),
        );
        assert_eq!(held(&state), 1);
    }

    #[test]
    fn a_conversation_with_no_rows_yet_still_has_its_listing_told() {
        // A new conversation lists nothing, and nothing said yet is not a
        // listing already shown: a screen told neither would keep drawing the
        // rows of the conversation it left.
        let state = State::default();
        let (screens, mut heard) = mpsc::unbounded_channel();
        *lock(&state.screens) = Some(screens);
        state.select(Some("a1"));

        state.publish_moved("a1", Some(0), None);
        let part = heard.try_recv().expect("a screen for the selected agent");
        let Part::Moved { listing, .. } = part else {
            panic!("the conversation is what moved");
        };
        assert_eq!(
            listing,
            Some(0),
            "an empty listing is a listing to be shown"
        );
    }

    #[test]
    fn only_the_selected_agents_screen_reaches_the_feed() {
        let state = State::default();
        let (screens, mut heard) = mpsc::unbounded_channel();
        *lock(&state.screens) = Some(screens);
        state.select(Some("a1"));
        attach(&state, vec![user(1)]);

        state.publish_moved("a1", Some(0), None);
        let part = heard.try_recv().expect("a screen for the selected agent");
        let Part::Moved { listing, writing } = part else {
            panic!("the conversation is what moved");
        };
        assert_eq!(listing, Some(0));
        assert_eq!(writing, None);

        state.publish_moved("b1", Some(0), None);
        assert!(heard.try_recv().is_err());
    }

    #[test]
    fn the_agents_are_unlisted_until_the_first_snapshot() {
        let state = State::default();
        assert!(state.agent_list.borrow().is_none());
        state.apply_change(&AgentChange::Snapshot(Vec::new()));
        assert_eq!(state.agent_list.borrow().as_deref(), Some(&[][..]));
    }

    /// What a stream opens with when it owes the document whole, as the
    /// daemon sends it: the snapshot that names the size, then the parts.
    fn whole_document() -> (String, String, String) {
        use base64::Engine;
        let doc = loro::LoroDoc::new();
        doc.commit();
        let encode = |bytes: Vec<u8>| base64::engine::general_purpose::STANDARD.encode(bytes);
        (
            encode(doc.export(loro::ExportMode::Snapshot).expect("a snapshot")),
            serde_json::to_string(&doc.state_vv()).expect("a version"),
            encode(loro::awareness::EphemeralStore::new(i64::MAX / 2).encode_all()),
        )
    }

    /// The selected agent's document whole is shown as it arrives, though
    /// nobody has said they read the history or the screen: what a screen
    /// draws is the selected agent's, and whether anyone listens is not a
    /// gate on the drawing. A screen that arrives late is sent the whole of
    /// it when it listens, so the parts it missed are not lost.
    #[tokio::test]
    async fn a_whole_document_of_the_selected_agent_is_shown_without_anyone_saying_they_read() {
        let home = tempfile::tempdir().expect("a temp home");
        let prompts = Prompts::new(
            Arc::new(Session::new(
                Credential::Token("t".into()),
                "http://daemon.test",
            )),
            Cache::of(&RidePaths::new(home.path()), "daemon.test"),
        );
        let state = Arc::new(State::default());
        let (screens, mut heard) = mpsc::unbounded_channel();
        *lock(&state.screens) = Some(screens);
        state.select(Some("a1"));
        let (whole, vv, ephemeral) = whole_document();

        // The live state first: a screen draws what the agent is doing before
        // it has the history to draw it against.
        State::apply_step(
            state.clone(),
            "a1",
            Frame::Live { update: ephemeral },
            &prompts,
        )
        .await;
        // Then the document whole, applied as the pull's answer delivers it:
        // a client that stands behind takes the bytes by its own request, and
        // the copy keeps what they make.
        prompts
            .apply_update("a1", &whole)
            .await
            .expect("the document applies");
        // And the word that the opening is over, with the version it reached.
        State::apply_step(
            state.clone(),
            "a1",
            Frame::Ready { vv: vv.clone() },
            &prompts,
        )
        .await;
        while heard.try_recv().is_ok() {}
        // The listing the screen draws came to rest in the history as well:
        // a row is read from there when it draws.
        assert!(
            state.history.borrow().rows().is_empty(),
            "a new conversation lists no rows"
        );
        assert!(prompts.holds("a1", &vv));
    }
}
