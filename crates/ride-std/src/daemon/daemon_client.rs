//! The daemon client: one session, the dialing end of every domain, and the
//! background tasks serving dispatch, `/api/link`, and live state streams.

use std::future::ready;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::StreamExt;
use futures::future::pending;
use futures::stream::BoxStream;
use tokio::sync::{broadcast, mpsc, watch};
use uuid::Uuid;

use crate::ai::ContentBlock;
use crate::daemon::agents::{AgentChange, AgentInfo, Agents, ModelEntry};
use crate::daemon::bundles::Bundles;
use crate::daemon::cache::Cache;
use crate::daemon::connection::{FrameStream, Message, serve};
use crate::daemon::credential::challenge::{Answer, Challenge, Issued};
use crate::daemon::credential::proof;
use crate::daemon::health::{Health, ResourceSnapshot};
use crate::daemon::http::{ApiError, Credential, Failure, Session, SseStream, post_unsigned};
use crate::daemon::media::Media;
use crate::daemon::narrators::{NarratorChange, NarratorInfo, Narrators};
use crate::daemon::prompts::{Frame, Part, Prompts, Replica};
use crate::daemon::stories::{Stories, StoryInfo};
use crate::daemon::{DEFAULT_PORT, RidePaths, local_url};
use crate::ride::kernel::bus;
use crate::rt::{AbortGuard, sleep, spawn, spawn_abortable, timeout};
use crate::{CallContext, Frame as KernelFrame};

const REOPEN: Duration = Duration::from_millis(500);
const PROBE_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct DaemonClient {
    pub agents: Agents,
    pub stories: Stories,
    pub bundles: Bundles,
    pub narrators: Narrators,
    pub media: Media,
    pub prompts: Prompts,
    pub health: Health,
    running: Arc<Running>,
}

struct Running {
    url: String,
    state: Arc<State>,
    selects: mpsc::UnboundedSender<Option<String>>,
    screens: Mutex<Option<mpsc::UnboundedReceiver<Part>>>,
    link_out: mpsc::UnboundedSender<KernelFrame>,
    link_in: broadcast::Sender<KernelFrame>,
    dispatch: AbortGuard,
    link: AbortGuard,
    streams: AbortGuard,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.dispatch.abort();
        self.link.abort();
        self.streams.abort();
    }
}

impl DaemonClient {
    pub async fn start_save(
        &self,
        story_id: &str,
        model: Option<&str>,
    ) -> Result<String, ApiError> {
        let info = self.stories.start_narrator(story_id, model).await?;
        let id = info.record.id;
        if let Err(err) = self
            .prompts
            .control(&id, crate::agent::ControlAction::StoryStart)
            .await
        {
            let _ = self.narrators.delete(&id).await;
            return Err(err);
        }
        Ok(id)
    }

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
        if let Err(err) = self.prompts.chat(&info.record.id, &content).await {
            let _ = self.agents.delete(&info.record.id).await;
            return Err(err);
        }
        Ok(info)
    }

    pub async fn connect(url: Option<String>) -> Self {
        let paths = RidePaths::default();
        let running = if url.is_none() {
            bus::call(
                CallContext::default(),
                "daemon.running_url".into(),
                KernelFrame::new(paths.root().to_string_lossy().into_owned(), Vec::new()),
            )
            .await
            .ok()
            .and_then(|f| String::from_utf8(f.body).ok())
            .filter(|s| !s.is_empty())
        } else {
            None
        };
        let url = url.or(running).unwrap_or_else(|| local_url(DEFAULT_PORT));
        Self::with_files(paths, url)
    }

    pub fn with_files(paths: RidePaths, base_url: impl Into<String>) -> Self {
        Self::assemble(Credential::Key(paths), base_url)
    }

    pub async fn probe(base_url: &str, token: Option<&str>) -> Result<(), ApiError> {
        let credential = match token {
            Some(token) => Credential::Token(token.to_string()),
            None => {
                let paths = RidePaths::default();
                if crate::daemon::is_loopback(base_url) {
                    let _ = bus::call(
                        CallContext::default(),
                        "daemon.embedded".into(),
                        KernelFrame::new(paths.root().to_string_lossy().into_owned(), Vec::new()),
                    )
                    .await;
                }
                Credential::Key(paths)
            }
        };
        let session = Session::new(credential, base_url);
        let answer = session.sse::<serde_json::Value>("/api/models/events");
        match timeout(PROBE_WAIT, answer).await {
            Ok(answer) => answer.map(drop),
            Err(()) => Err(ApiError::Other(format!(
                "no answer within {}s",
                PROBE_WAIT.as_secs()
            ))),
        }
    }

    pub async fn login(base_url: &str, secret: &str) -> Result<String, ApiError> {
        let challenge: Challenge = post_unsigned(base_url, "/api/auth/challenge", &()).await?;
        let key = challenge.stretch.key(secret)?;
        let answer = Answer {
            proof: proof(&key, &challenge.nonce),
            nonce: challenge.nonce,
        };
        let issued: Issued = post_unsigned(base_url, "/api/auth/token", &answer).await?;
        Ok(issued.token)
    }

    pub fn with_token(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::assemble(Credential::Token(token.into()), base_url)
    }

    pub fn new(base_url: impl Into<String>) -> Self {
        Self::with_files(RidePaths::default(), base_url)
    }

    fn assemble(credential: Credential, base_url: impl Into<String>) -> Self {
        let session = Arc::new(Session::new(credential, base_url));
        let url = session.base_url().to_string();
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
        state.cache = Some(cache);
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
        let (link_out, link_rx) = mpsc::unbounded_channel::<KernelFrame>();
        let (link_in, _) = broadcast::channel::<KernelFrame>(256);
        let running = Running {
            url,
            state,
            selects,
            screens: Mutex::new(Some(raw_screens)),
            link_out,
            link_in: link_in.clone(),
            dispatch: spawn_abortable(serve_dispatch(session.clone())),
            link: spawn_abortable(serve_link(session, link_rx, link_in)),
            streams: spawn_abortable(follow),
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

    pub fn url(&self) -> &str {
        &self.running.url
    }

    /// Sends a frame over the shared `/api/link` WebSocket to the daemon's
    /// kernel orchestrator.
    pub fn link_send(&self, frame: KernelFrame) -> Result<(), String> {
        self.running
            .link_out
            .send(frame)
            .map_err(|_| "link closed".into())
    }

    /// Subscribes to frames arriving from the daemon over `/api/link`.
    pub fn link_subscribe(&self) -> broadcast::Receiver<KernelFrame> {
        self.running.link_in.subscribe()
    }

    pub fn agent_list(&self) -> watch::Receiver<Option<Vec<AgentInfo>>> {
        self.running.state.agent_list.subscribe()
    }

    pub fn story_list(&self) -> watch::Receiver<Option<Vec<StoryInfo>>> {
        self.running.state.story_list.subscribe()
    }

    pub fn narrator_list(&self) -> watch::Receiver<Option<Vec<NarratorInfo>>> {
        self.running.state.narrator_list.subscribe()
    }

    pub fn models(&self) -> watch::Receiver<Option<Vec<ModelEntry>>> {
        self.running.state.models.subscribe()
    }

    pub fn resources(&self) -> watch::Receiver<Option<ResourceSnapshot>> {
        self.running.state.resources.subscribe()
    }

    pub fn history(&self) -> watch::Receiver<Option<Replica>> {
        self.running.state.history.subscribe()
    }

    pub fn errors(&self) -> watch::Receiver<StreamErrors> {
        self.running.state.errors.subscribe()
    }

    pub fn refresh_pending(&self, agent_id: &str) {
        self.running.state.publish_live(agent_id);
    }

    pub fn select(&self, agent_id: &str) {
        self.running.state.select(Some(agent_id));
        let state = self.running.state.clone();
        let prompts = self.prompts.clone();
        let selects = self.running.selects.clone();
        let id = agent_id.to_string();
        spawn(async move {
            prompts.load_cached(&id).await;
            if lock(&state.selected).as_deref() != Some(id.as_str()) {
                return;
            }
            let _ = selects.send(Some(id.clone()));
            let copy = prompts.replica_of(&id);
            state.history.send_modify(|h| *h = copy);
            let rows = state
                .history
                .borrow()
                .as_ref()
                .map(|replica| replica.row_len())
                .unwrap_or(0);
            state.publish_moved(&id, (rows > 0).then_some(rows), None);
            state.publish_live(&id);
        });
    }

    pub fn rescreen(&self, agent_id: &str) {
        *lock(&self.running.state.sent) = Sent::default();
        self.running
            .state
            .publish_moved(agent_id, Some(listing_len(&self.running.state)), None);
        self.running.state.publish_live(agent_id);
    }

    pub fn unselect(&self) {
        self.running.state.select(None);
        let _ = self.running.selects.send(None);
    }

    pub fn take_screens(&self) -> Option<mpsc::UnboundedReceiver<Part>> {
        lock(&self.running.screens).take()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamErrors {
    pub agents: Option<Failure>,
    pub stories: Option<Failure>,
    pub narrators: Option<Failure>,
    pub agent: Option<Failure>,
    pub models: Option<Failure>,
    pub health: Option<Failure>,
}

impl StreamErrors {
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

type Slot = fn(&mut StreamErrors) -> &mut Option<Failure>;

struct State {
    agent_list: watch::Sender<Option<Vec<AgentInfo>>>,
    story_list: watch::Sender<Option<Vec<StoryInfo>>>,
    narrator_list: watch::Sender<Option<Vec<NarratorInfo>>>,
    models: watch::Sender<Option<Vec<ModelEntry>>>,
    resources: watch::Sender<Option<ResourceSnapshot>>,
    history: watch::Sender<Option<Replica>>,
    errors: watch::Sender<StreamErrors>,
    resync: watch::Sender<u64>,
    selected: Mutex<Option<String>>,
    screens: Mutex<Option<mpsc::UnboundedSender<Part>>>,
    sent: Mutex<Sent>,
    server_vv: Mutex<Option<loro::VersionVector>>,
    cache: Option<Cache>,
}

#[derive(Debug, Default)]
struct Sent {
    live_stamp: Option<String>,
    listing: Option<usize>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            agent_list: watch::channel(None).0,
            story_list: watch::channel(None).0,
            narrator_list: watch::channel(None).0,
            models: watch::channel(None).0,
            resources: watch::channel(None).0,
            history: watch::channel(None).0,
            errors: watch::channel(StreamErrors::default()).0,
            resync: watch::channel(0).0,
            selected: Mutex::new(None),
            screens: Mutex::new(None),
            sent: Mutex::new(Sent::default()),
            server_vv: Mutex::new(None),
            cache: None,
        }
    }
}

impl State {
    fn select(&self, agent_id: Option<&str>) {
        let mut selected = lock(&self.selected);
        *selected = agent_id.map(str::to_string);
        self.history.send_replace(None);
        *lock(&self.sent) = Sent::default();
        *lock(&self.server_vv) = None;
        self.set_error(|e| &mut e.agent, None);
    }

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
            if let Some(mut info) = read_row::<NarratorInfo>(&dir.join("agent.json")) {
                info.status = crate::agent::Status::Idle;
                info.busy = false;
                info.failed = None;
                info.interrupted = false;
                narrators.push(info);
            } else if let Some(mut info) = read_row::<AgentInfo>(&dir.join("agent.json")) {
                if info.record.is_narrator() {
                    eprintln!(
                        "warning: save `{}` cannot be listed: its Story is missing",
                        info.record.id
                    );
                    continue;
                }
                info.status = crate::agent::Status::Idle;
                info.busy = false;
                info.failed = None;
                info.interrupted = false;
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

    fn apply_story_list(&self, stories: &[StoryInfo]) {
        for info in stories {
            self.keep_row(&info.record.id, "story.json", info);
        }
    }

    fn keep_row(&self, owner: &str, file: &str, row: &impl serde::Serialize) {
        let Some(cache) = self.cache.clone() else {
            return;
        };
        let Ok(json) = serde_json::to_vec(row) else {
            return;
        };
        let path = cache.row(owner, file);
        spawn(async move {
            let _ = cache.write(&path, &json).await;
        });
    }

    fn forget_row(&self, owner: &str) {
        let Some(cache) = self.cache.clone() else {
            return;
        };
        let owner = owner.to_string();
        spawn(async move { cache.remove(&owner).await });
    }

    async fn push(&self, agent_id: &str, prompts: &Prompts) {
        if lock(&self.selected).as_deref() != Some(agent_id) {
            return;
        }
        let from = lock(&self.server_vv).clone().unwrap_or_default();
        let Some(bytes) = prompts.delta_since(agent_id, &from).await else {
            return;
        };
        if bytes.is_empty() {
            return;
        }
        if prompts.write_update(&bytes).await
            && let Some(view) = prompts.view_of(agent_id)
        {
            *lock(&self.server_vv) = Some(view.version_now());
        }
    }

    fn land(&self, agent_id: &str, prompts: &Prompts) {
        let held = prompts.replica_of(agent_id);
        let writing = held.as_ref().and_then(|replica| replica.view().writing());
        let rows = held.as_ref().map(|replica| replica.row_len()).unwrap_or(0);
        let same_handle = matches!(
            (self.history.borrow().as_ref(), held.as_ref()),
            (Some(held_now), Some(held)) if held_now.view().shares_document(held.view())
        );
        let listing_changed = lock(&self.sent).listing != Some(rows);
        let pure_token = same_handle && writing.is_some() && !listing_changed;
        if !pure_token {
            lock(&self.sent).listing = Some(rows);
            self.history.send_modify(|h| *h = held);
        }
        self.publish_moved(agent_id, Some(rows), writing);
        self.publish_live(agent_id);
    }

    async fn apply_step(state: Arc<State>, agent_id: &str, frame: Frame, prompts: &Prompts) {
        if lock(&state.selected).as_deref() != Some(agent_id) {
            return;
        }
        match frame {
            Frame::Update { update } => {
                match prompts.apply_update(agent_id, &update).await {
                    Ok(landed) => lock(&state.server_vv)
                        .get_or_insert_with(loro::VersionVector::new)
                        .merge(&landed),
                    Err(err) => {
                        state.agent_stream_broke(agent_id, err);
                        state.request_resync_because("an update would not apply");
                        return;
                    }
                }
                state.set_error(|e| &mut e.agent, None);
                state.land(agent_id, prompts);
            }
            Frame::Ready { vv } => {
                if prompts.view_of(agent_id).is_none() {
                    let empty = loro::LoroDoc::new()
                        .export(loro::ExportMode::Snapshot)
                        .unwrap_or_default();
                    let _ = prompts.attach(agent_id, &empty).await;
                }
                if let Some(decoded) = Prompts::decode_vv(&vv) {
                    *lock(&state.server_vv) = Some(decoded);
                }
                state.set_error(|e| &mut e.agent, None);
                state.land(agent_id, prompts);
                state.publish_moved(agent_id, Some(listing_len(&state)), None);
                state.push(agent_id, prompts).await;
            }
        }
    }

    fn publish_moved(&self, agent_id: &str, listing: Option<usize>, writing: Option<Uuid>) {
        if !self.listening(agent_id) {
            return;
        }
        self.deliver(Part::Moved { listing, writing });
    }

    fn publish_live(&self, agent_id: &str) {
        if !self.listening(agent_id) {
            return;
        }
        let stamp = self
            .history
            .borrow()
            .as_ref()
            .map(|replica| replica.live_stamp())
            .unwrap_or_default();
        {
            let mut sent = lock(&self.sent);
            if sent.live_stamp.as_deref() == Some(stamp.as_str()) {
                return;
            }
            sent.live_stamp = Some(stamp);
        }
        self.deliver(Part::Live);
    }

    fn listening(&self, agent_id: &str) -> bool {
        lock(&self.selected).as_deref() == Some(agent_id)
    }

    fn deliver(&self, part: Part) -> bool {
        let delivered = lock(&self.screens)
            .as_ref()
            .is_some_and(|screens| screens.send(part).is_ok());
        if !delivered {
            *lock(&self.sent) = Sent::default();
        }
        delivered
    }

    fn agent_stream_broke(&self, agent_id: &str, err: ApiError) {
        if lock(&self.selected).as_deref() == Some(agent_id) {
            self.set_error(|e| &mut e.agent, Some(err.failure()));
        }
    }

    fn request_resync_because(&self, why: &'static str) {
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

fn listing_len(state: &State) -> usize {
    state
        .history
        .borrow()
        .as_ref()
        .map(|replica| replica.row_len())
        .unwrap_or(0)
}

async fn serve_dispatch(session: Arc<Session>) {
    let path = feed_path();
    loop {
        if let Ok(feed) = session.sse::<Message>(&path).await {
            let messages = feed
                .take_while(|message| ready(message.is_ok()))
                .filter_map(|message| ready(message.ok()));
            serve(Box::pin(messages), |task_id, frames| {
                let session = session.clone();
                async move {
                    let path = format!("/api/exec/{task_id}");
                    let _ = session.post_stream(&path, ndjson_body(frames)).await;
                }
            })
            .await;
        }
        sleep(REOPEN).await;
    }
}

async fn serve_link(
    session: Arc<Session>,
    mut link_rx: mpsc::UnboundedReceiver<KernelFrame>,
    link_in: broadcast::Sender<KernelFrame>,
) {
    loop {
        if let Ok((mut inbound, egress)) = session.socket::<KernelFrame>("/api/link").await {
            loop {
                tokio::select! {
                    Some(outbound) = link_rx.recv() => {
                        let Ok(text) = serde_json::to_string(&outbound) else { continue };
                        if egress.send(text).await.is_err() {
                            break;
                        }
                    }
                    next = inbound.next() => {
                        let Some(Ok(frame)) = next else { break };
                        let _ = link_in.send(frame);
                    }
                }
            }
        }
        sleep(REOPEN).await;
    }
}

fn feed_path() -> String {
    let cwd = crate::daemon::connection::host_cwd();
    let machine = crate::daemon::connection::machine_code();
    let (os, arch) = crate::daemon::connection::host_os_arch();
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("cwd", &cwd)
        .append_pair("os", &os)
        .append_pair("arch", &arch)
        .append_pair("machine", &machine)
        .finish();
    format!("/api/dispatch?{query}")
}

fn ndjson_body(frames: FrameStream) -> BoxStream<'static, Result<bytes::Bytes, std::io::Error>> {
    frames
        .map(|frame| {
            let line = serde_json::to_string(&frame).unwrap_or_default() + "\n";
            Ok::<_, std::io::Error>(bytes::Bytes::from(line))
        })
        .boxed()
}

struct Followed {
    agents: Agents,
    narrators: Narrators,
    stories: Stories,
    prompts: Prompts,
    health: Health,
}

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
    let (written, mut writes) = mpsc::unbounded_channel::<String>();
    prompts.watch_writes(written);
    loop {
        tokio::select! {
            Some(agent_id) = selected.recv() => {
                watched = agent_id.map(|id| {
                    let steps = domains.prompts.events(&id);
                    (id, steps)
                });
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
                match step {
                    Some(Ok(step)) => {
                        State::apply_step(state.clone(), &agent_id, step, &prompts).await;
                    }
                    Some(Err(err)) => state.agent_stream_broke(&agent_id, err),
                    None => {
                        watched = None;
                        sleep(REOPEN).await;
                        if lock(&state.selected).as_deref() == Some(agent_id.as_str()) {
                            watched =
                                Some((agent_id.clone(), domains.prompts.events(&agent_id)));
                        }
                    }
                }
            }
            Some(written) = writes.recv() => {
                state.push(&written, &prompts).await;
            }
            _ = resync.changed() => {
                if let Some((agent_id, _)) = watched.take() {
                    if lock(&state.selected).as_deref() == Some(agent_id.as_str()) {
                        watched = Some((agent_id.clone(), domains.prompts.events(&agent_id)));
                    }
                }
            },
        }
    }
}

fn read_row<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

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
    use crate::ai::{ContentBlock, Role};
    use crate::runtime::Prompt;
    use crate::runtime::store::model::prompts;

    fn user(n: u128) -> prompts::Model {
        prompts::Model {
            id: Uuid::from_u128(n),
            parent_id: None,
            created_at: Default::default(),
            sender: None,
            prompt: Prompt::Provider(crate::ai::Prompt {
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
        let replica = crate::daemon::prompts::history_of(&records);
        state.history.send_modify(|h| *h = Some(replica));
    }

    fn held(state: &State) -> usize {
        state
            .history
            .borrow()
            .as_ref()
            .map(|replica| replica.row_len())
            .unwrap_or(0)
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
    fn a_conversation_with_no_rows_yet_still_has_its_listing_told() {
        let state = State::default();
        let (screens, mut heard) = mpsc::unbounded_channel();
        *lock(&state.screens) = Some(screens);
        state.select(Some("a1"));

        state.publish_moved("a1", Some(0), None);
        let part = heard.try_recv().expect("a screen for the selected agent");
        let Part::Moved { listing, .. } = part else {
            panic!("the conversation is what moved");
        };
        assert_eq!(listing, Some(0));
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
}
