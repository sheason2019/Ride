//! The daemon client: one session, the dialing end of every domain, and the
//! background tasks serving dispatch and live state streams.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::StreamExt;
use futures::future::pending;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::client::api_error::ApiError;
use crate::client::cache::Cache;
use crate::client::domains::Agents;
use crate::client::domains::{Bundles, Media};
use crate::client::http::{Session, SseStream};
use crate::client::replica::{Part, Prompts, Replica};
use crate::platform::paths::{DEFAULT_PORT, local_url};
use crate::platform::rt::{AbortGuard, sleep, spawn, spawn_abortable};
use crate::platform::wire::{Failure, decode_bytes as decode};
use crate::view::status::{AgentChange, AgentInfo, ModelEntry};
use ride_std_conversation::Conversation;
use ride_std_conversation::SyncFrame;
use ride_std_core::channel::DispatchMessage as Message;
use ride_std_core::types::ContentBlock;

const REOPEN: Duration = Duration::from_millis(500);

/// How long a row's bytes wait before the disk sees them: a burst of listing
/// changes shares one write, carrying the last word any of them said.
const ROW_WRITE_WINDOW: Duration = Duration::from_secs(1);

/// The latest row bytes per row this client owes the disk: what a write
/// waits to carry once its window closes.
type RowWrites = Arc<Mutex<HashMap<(String, String), Vec<u8>>>>;

#[derive(Clone)]
pub struct DaemonClient {
    pub agents: Agents,
    pub bundles: Bundles,
    pub media: Media,
    pub prompts: Prompts,
    running: Arc<Running>,
}

struct Running {
    url: String,
    state: Arc<State>,
    selects: mpsc::UnboundedSender<Option<String>>,
    screens: Mutex<Option<mpsc::UnboundedReceiver<Part>>>,
    dispatch: AbortGuard,
    streams: AbortGuard,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.dispatch.abort();
        self.streams.abort();
    }
}

impl DaemonClient {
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
        let url = url.unwrap_or_else(|| local_url(DEFAULT_PORT));
        Self::new(url)
    }

    pub fn with_token(base_url: impl Into<String>) -> Self {
        Self::new(base_url)
    }

    pub fn new(base_url: impl Into<String>) -> Self {
        let session = Arc::new(Session::new(base_url));
        let url = session.base_url().to_string();
        let cache = Cache::of(&url);
        let (agents, bundles, media, prompts) = (
            Agents::new(session.clone()),
            Bundles::new(session.clone()),
            Media::new(session.clone(), cache.clone()),
            Prompts::new(session.clone(), cache.clone()),
        );
        let state = State {
            cache: Some(cache),
            ..State::default()
        };
        state.seed();
        let state = Arc::new(state);
        let (selects, selected) = mpsc::unbounded_channel();
        let (screens, raw_screens) = mpsc::unbounded_channel();
        *lock(&state.screens) = Some(screens);
        let follow = follow(
            state.clone(),
            Followed {
                agents: agents.clone(),
                prompts: prompts.clone(),
            },
            selected,
        );
        let running = Running {
            url,
            state,
            selects,
            screens: Mutex::new(Some(raw_screens)),
            dispatch: spawn_abortable(serve_dispatch(Arc::clone(&session))),
            streams: spawn_abortable(follow),
        };
        Self {
            agents,
            bundles,
            media,
            prompts,
            running: Arc::new(running),
        }
    }

    pub fn url(&self) -> &str {
        &self.running.url
    }

    pub fn agent_list(&self) -> watch::Receiver<Option<Vec<AgentInfo>>> {
        self.running.state.agent_list.subscribe()
    }

    pub fn models(&self) -> watch::Receiver<Option<Vec<ModelEntry>>> {
        self.running.state.models.subscribe()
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
        if lock(&self.running.state.selected).as_deref() == Some(agent_id) {
            return;
        }
        self.running.state.select(Some(agent_id));
        let state = self.running.state.clone();
        let prompts = self.prompts.clone();
        let selects = self.running.selects.clone();
        let id = agent_id.to_string();
        spawn(async move {
            let cached = prompts.load_cached(&id).await;
            if lock(&state.selected).as_deref() != Some(id.as_str()) {
                return;
            }
            // What this client already holds is what the stream is asked from:
            // the daemon then answers with the ops that moved since, not with
            // the whole conversation again. It is written before the selection
            // is announced, since announcing it is what opens the stream — and
            // nothing between the check above and the send waits, so no other
            // selection can slip in between and leave its version here.
            state.seed_server_vv(cached.as_ref());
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
    pub agent: Option<Failure>,
    pub models: Option<Failure>,
}

impl StreamErrors {
    pub fn daemon(&self) -> Option<&Failure> {
        [&self.agents, &self.models]
            .into_iter()
            .find_map(|error| error.as_ref())
    }
}

type Slot = fn(&mut StreamErrors) -> &mut Option<Failure>;

/// A large update being assembled: which one, how big, and what has arrived.
struct Pending {
    id: String,
    total: usize,
    bytes: Vec<u8>,
}

struct State {
    agent_list: watch::Sender<Option<Vec<AgentInfo>>>,
    models: watch::Sender<Option<Vec<ModelEntry>>>,
    history: watch::Sender<Option<Replica>>,
    errors: watch::Sender<StreamErrors>,
    resync: watch::Sender<u64>,
    selected: Mutex<Option<String>>,
    screens: Mutex<Option<mpsc::UnboundedSender<Part>>>,
    sent: Mutex<Sent>,
    server_vv: std::sync::Arc<Mutex<Option<loro::VersionVector>>>,
    /// A chunked update this reader is in the middle of: which update it is,
    /// how many bytes it holds, and the bytes so far.
    pending: Mutex<Option<Pending>>,
    cache: Option<Cache>,
    /// The latest row bytes this client owes the disk, per row: a burst of
    /// listing changes leaves one write waiting, carrying the last word.
    row_writes: RowWrites,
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
            models: watch::channel(None).0,
            history: watch::channel(None).0,
            errors: watch::channel(StreamErrors::default()).0,
            resync: watch::channel(0).0,
            selected: Mutex::new(None),
            screens: Mutex::new(None),
            sent: Mutex::new(Sent::default()),
            server_vv: std::sync::Arc::new(Mutex::new(None)),
            pending: Mutex::new(None),
            cache: None,
            row_writes: RowWrites::default(),
        }
    }
}

impl State {
    fn select(&self, agent_id: Option<&str>) {
        let mut selected = lock(&self.selected);
        *selected = agent_id.map(str::to_string);
        self.history.send_replace(None);
        *lock(&self.sent) = Sent::default();
        self.forget_server_vv();
        *lock(&self.pending) = None;
        self.set_error(|e| &mut e.agent, None);
    }

    /// Takes what this client already holds of the conversation as the version
    /// its stream is asked from: the daemon then answers with the ops that
    /// moved since, not with the whole conversation again. Nothing is written
    /// for a client that holds no copy — it knows no version, and asks for
    /// everything, which is what a first opening is.
    fn seed_server_vv(&self, copy: Option<&Conversation>) {
        let Some(copy) = copy else { return };
        *self.server_vv.lock().unwrap_or_else(|e| e.into_inner()) = Some(copy.version_now());
    }

    /// Drops the version the stream is asked from: the next subscription reads
    /// the whole conversation instead of a delta.
    fn forget_server_vv(&self) {
        *self.server_vv.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn seed(&self) {
        let Some(cache) = &self.cache else {
            return;
        };
        let mut agents = Vec::new();
        for owner in cache.owners() {
            let dir = cache.owner(&owner);
            if let Some(mut info) = read_row::<AgentInfo>(&dir.join("agent.json")) {
                info.status = ride_std_core::engine::Status::Idle;
                agents.push(info);
            }
        }
        if !agents.is_empty() {
            self.agent_list.send_modify(|list| {
                AgentChange::Snapshot(agents).apply(list.get_or_insert_default());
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

    fn keep_row(&self, owner: &str, file: &str, row: &impl serde::Serialize) {
        let Some(cache) = self.cache.clone() else {
            return;
        };
        let Ok(json) = serde_json::to_vec(row) else {
            return;
        };
        let path = cache.row(owner, file);
        let key = (owner.to_string(), file.to_string());
        // The row waits one window and writes whatever stands last: a burst
        // of listing changes costs one trip to the disk, not one per change.
        let writes = Arc::clone(&self.row_writes);
        let owed = lock(&writes).insert(key.clone(), json).is_none();
        if owed {
            spawn(async move {
                sleep(ROW_WRITE_WINDOW).await;
                let json = lock(&writes).remove(&key);
                if let Some(json) = json {
                    let _ = cache.write(&path, &json).await;
                }
            });
        }
    }

    fn forget_row(&self, owner: &str) {
        let Some(cache) = self.cache.clone() else {
            return;
        };
        // The row's owed bytes go with it: a write still waiting in its
        // window would put the row back on the disk after the removal.
        lock(&self.row_writes).retain(|(id, _), _| id != owner);
        let owner = owner.to_string();
        spawn(async move { cache.remove(&owner).await });
    }

    async fn push(&self, agent_id: &str, prompts: &Prompts) {
        if lock(&self.selected).as_deref() != Some(agent_id) {
            return;
        }
        let from = self
            .server_vv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default();
        let Some(bytes) = prompts.delta_since(agent_id, &from).await else {
            return;
        };
        if bytes.is_empty() {
            return;
        }
        if prompts.write_update(&bytes).await
            && let Some(view) = prompts.view_of(agent_id)
        {
            *self.server_vv.lock().unwrap_or_else(|e| e.into_inner()) = Some(view.version_now());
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

    /// The frame a stream sent after its refusal is the old stream's last
    /// word: a subscription is one reader per channel, and a switch leaves
    /// the replaced daemon stream's in-flight frames queued ahead of the new
    /// stream's. Once the opening was refused the read is over — the frames
    /// behind the refusal belong to the conversation being switched away
    /// from, and applying them would answer the new agent with the old one's
    /// words and wipe its refusal.
    async fn apply_step(
        state: Arc<State>,
        agent_id: &str,
        frame: SyncFrame,
        prompts: &Prompts,
        refused: &mut bool,
    ) {
        if lock(&state.selected).as_deref() != Some(agent_id) {
            return;
        }
        if matches!(frame, SyncFrame::Error { .. }) {
            *refused = true;
        } else if *refused {
            return;
        }
        match frame {
            SyncFrame::Update { update } => {
                let landed = prompts.apply_update(agent_id, &update).await;
                State::apply_landed(state, agent_id, landed, prompts).await;
            }
            SyncFrame::UpdateStart { id, total } => {
                let mut bytes = Vec::new();
                let _ = bytes.try_reserve_exact(total);
                *lock(&state.pending) = Some(Pending { id, total, bytes });
            }
            SyncFrame::UpdateChunk { id, offset, update } => {
                let Ok(bytes) = decode(&update) else {
                    *lock(&state.pending) = None;
                    state.agent_stream_broke(
                        agent_id,
                        ApiError::from(Failure::new(
                            "conversation",
                            "conversation: a chunk did not decode",
                        )),
                    );
                    state.request_resync_because("an update chunk would not decode");
                    return;
                };
                let acked = {
                    let mut pending = lock(&state.pending);
                    let Some(held) = pending.as_mut().filter(|held| held.id == id) else {
                        // A slice of an update this reader is not in: it lost the
                        // start, or the boundary fell between two reads. Saying so
                        // is what gets it resumed from where it actually got to,
                        // instead of a document stitched from two halves.
                        drop(pending);
                        state.request_resync_because("an update slice arrived out of its update");
                        return;
                    };
                    // A slice that does not begin where the held bytes end is a
                    // gap: refuse it and ask again from the end of what is here.
                    if held.bytes.len() != offset {
                        drop(pending);
                        state.request_resync_because("an update slice did not meet the bytes held");
                        return;
                    }
                    held.bytes.extend_from_slice(&bytes);
                    held.bytes.len()
                };
                prompts.write_ack(&id, acked).await;
            }
            SyncFrame::UpdateEnd { id } => {
                // The whole of it arrived: the bytes leave the lock before the
                // import, which waits.
                let whole = {
                    let mut pending = lock(&state.pending);
                    match pending.as_ref().filter(|held| held.id == id) {
                        Some(held) if held.total == held.bytes.len() => {
                            pending.take().map(|held| held.bytes)
                        }
                        // The update ended early, or it is not the one this
                        // reader is in: ask for the rest from what it holds.
                        Some(_) => None,
                        None => return,
                    }
                };
                match whole {
                    Some(bytes) => {
                        let landed = prompts.apply_bytes(agent_id, bytes).await;
                        State::apply_landed(state, agent_id, landed, prompts).await;
                    }
                    None => state.request_resync_because("an update ended before its bytes did"),
                }
            }
            SyncFrame::UpdateAck { .. } => {}
            SyncFrame::Ready { vv } => {
                *lock(&state.pending) = None;
                if prompts.view_of(agent_id).is_none() {
                    let empty = loro::LoroDoc::new()
                        .export(loro::ExportMode::Snapshot)
                        .unwrap_or_default();
                    let _ = prompts.attach(agent_id, &empty).await;
                }
                if let Some(decoded) = Prompts::decode_vv(&vv) {
                    *state.server_vv.lock().unwrap_or_else(|e| e.into_inner()) = Some(decoded);
                }
                state.set_error(|e| &mut e.agent, None);
                state.land(agent_id, prompts);
                state.publish_moved(agent_id, Some(listing_len(&state)), None);
                state.push(agent_id, prompts).await;
            }
            SyncFrame::Error { failure } => {
                *lock(&state.pending) = None;
                // A replaced daemon module says goodbye with `stream_gone`:
                // the conversation is intact on its disk, and the successor
                // serves it. Ask for the reopen now, from the version this
                // copy holds — waiting for the stream to end would wait on a
                // reader the aborted instance can no longer end.
                if failure.code == "stream_gone" {
                    state.request_resync_because("the daemon module was replaced");
                }
                state.agent_stream_broke(agent_id, ApiError::from(failure));
            }
        }
    }

    async fn apply_landed(
        state: Arc<State>,
        agent_id: &str,
        landed: Result<loro::VersionVector, ApiError>,
        prompts: &Prompts,
    ) {
        match landed {
            Ok(landed) => state
                .server_vv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(loro::VersionVector::new)
                .merge(&landed),
            Err(err) => {
                state.update_would_not_apply(agent_id, err);
                return;
            }
        }
        state.set_error(|e| &mut e.agent, None);
        state.land(agent_id, prompts);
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

    /// What an update that arrived whole and would not apply leaves behind:
    /// nothing, and a read of the whole conversation.
    ///
    /// The copy this client holds would not take what the daemon sent, so the
    /// version it names is one the daemon cannot aim from — a copy that wrote
    /// past it, or a history rewritten under it — and asking from that version
    /// again leaves the same gap and fails the same way, round after round.
    /// The version goes, and whatever part of an update was being assembled
    /// with it: the next read is the whole conversation, which the copy takes
    /// as its own.
    ///
    /// The other resync — a large update that broke while it arrived — keeps
    /// both, and is what `resume_at` and `server_vv` are for.
    fn update_would_not_apply(&self, agent_id: &str, err: ApiError) {
        self.agent_stream_broke(agent_id, err);
        *lock(&self.pending) = None;
        self.forget_server_vv();
        self.request_resync_because("an update would not apply");
    }

    /// Where a resume should pick up: the update this reader is in the middle
    /// of, and the byte it got to. None when it is not mid-update.
    fn resume_at(&self) -> Option<(String, usize)> {
        lock(&self.pending)
            .as_ref()
            .map(|held| (held.id.clone(), held.bytes.len()))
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
            // A refusal only the handler can give about the selected agent —
            // a deleted agent's 404 — is the answer to the read itself, not a
            // daemon break a healthy listing mends: it stands until a read of
            // that agent succeeds or fails anew.
            let refusal = errors
                .agent
                .as_ref()
                .and_then(|failure| failure.status)
                .is_some_and(|status| (400..500).contains(&status));
            let had = errors.daemon().is_some() || (!refusal && errors.agent.is_some());
            errors.agents = None;
            errors.models = None;
            if !refusal {
                errors.agent = None;
            }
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
    let query = feed_query();
    loop {
        // The dial opens the feed and names this machine; the identity line
        // is the subscribe, so the daemon attaches a link for it and every
        // task it dispatches here arrives on this stream. A frame has to be
        // put back on this table's bus to reach the listener that runs it —
        // the machine module, mounted for this client's target — which is why
        // it is emitted rather than merely read. The answer travels out over
        // the same link as a `DispatchResult` naming the task, so the daemon
        // can hand each frame to the call that waits on it.
        if let Ok(mut feed) = session.sse::<Message>("dispatch", query.clone()).await {
            while let Some(Ok(message)) = feed.next().await {
                use crate::ride::kernel::ride_network_host::{self, Context};
                let Ok(frame) = serde_json::to_vec(&message) else {
                    continue;
                };
                let ctx = Context::new();
                ctx.set_value("frame", frame.as_slice());
                if ride_network_host::emit("dispatch".to_string(), &ctx)
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
        // The reopen wait hears the link: the dialer announces a fresh one,
        // and the machine's feed is asked for again at once, not at the end
        // of the half-second a break the link already paid for is worth.
        let link = crate::network::link_up();
        tokio::select! {
            _ = sleep(REOPEN) => {}
            _ = link.notified() => {}
        }
    }
}

fn feed_query() -> String {
    let cwd = ride_std_core::identity::host_cwd();
    let machine = ride_std_core::identity::machine_code();
    let (os, arch) = ride_std_core::identity::host_os_arch();

    form_urlencoded::Serializer::new(String::new())
        .append_pair("cwd", &cwd)
        .append_pair("os", &os)
        .append_pair("arch", &arch)
        .append_pair("machine", &machine)
        .finish()
}

struct Followed {
    agents: Agents,
    prompts: Prompts,
}

async fn follow(
    state: Arc<State>,
    domains: Followed,
    mut selected: mpsc::UnboundedReceiver<Option<String>>,
) {
    let mut changes = domains.agents.changes();
    let mut model_lists = domains.agents.watch_models();
    let mut watched: Option<(String, SseStream<SyncFrame>)> = None;
    // Whether the open stream was refused: its trailing frames are the old
    // conversation's, dropped until the next stream opens.
    let mut refused = false;
    let mut resync = state.resync.subscribe();
    let prompts = domains.prompts.clone();
    let (written, mut writes) = mpsc::unbounded_channel::<String>();
    prompts.watch_writes(written);
    loop {
        tokio::select! {
            Some(agent_id) = selected.recv() => {
                let unchanged = match (&watched, &agent_id) {
                    (Some((id, _)), Some(new)) => id == new,
                    (None, None) => true,
                    _ => false,
                };
                if !unchanged {
                    *lock(&state.pending) = None;
                    refused = false;
                    // The first open is a resume like any other: a 50 MB
                    // snapshot that breaks mid-flight is picked up from the
                    // byte it got to on the next open, not read whole again.
                    watched = agent_id.map(|id| {
                        let steps = domains.prompts.events_resumable(
                            &id,
                            state.server_vv.clone(),
                            resume_ask(&state),
                        );
                        (id, steps)
                    });
                }
            }
            Some(change) = changes.next() => match change {
                Ok(change) => state.apply_change(&change),
                Err(err) => state.set_error(|e| &mut e.agents, Some(err.failure())),
            },
            Some(models) = model_lists.next() => {
                state.heard(|e| &mut e.models, models, |models| {
                    state.models.send_replace(Some(models));
                });
            }
            (agent_id, step) = next_step(&mut watched) => {
                match step {
                    Some(Ok(step)) => {
                        State::apply_step(state.clone(), &agent_id, step, &prompts, &mut refused)
                            .await;
                    }
                    Some(Err(err)) => {
                        *lock(&state.pending) = None;
                        state.agent_stream_broke(&agent_id, err);
                    }
                    None => {
                        // The stream ended for good. A retrying ends its
                        // stream only on a failure no redial mends — an agent
                        // deleted, a credential refused — so re-subscribing
                        // here would hear the same answer forever, every half
                        // second. The error stays on the board for the
                        // reader; selecting this agent again opens a stream
                        // anew.
                        watched = None;
                        refused = false;
                    }
                }
            }
            Some(written) = writes.recv() => {
                state.push(&written, &prompts).await;
            }
            _ = resync.changed() => {
                // Two failures ask for this, and they ask for different
                // things. A large update that broke while it arrived — a
                // slice that would not decode, a gap between slices, an end
                // that came early — keeps what this reader already assembled
                // and the version it is catching up from, and asks for the
                // rest of it: that is what carrying the offset is for, and a
                // 50 MB opening that broke at 40 MB sends 10. An update that
                // arrived whole and would not apply has already dropped both
                // (the copy cannot take that version), so the read that
                // follows is the whole conversation. Nothing is cleared here:
                // what a resync starts from is what the failure left, read
                // where the stream opens — every reopen of this stream asks
                // from what the reader holds then, not from what it held
                // when the resync was asked for.
                refused = false;
                if let Some((agent_id, _)) = watched.take()
                    && lock(&state.selected).as_deref() == Some(agent_id.as_str()) {
                        watched = Some((
                            agent_id.clone(),
                            domains.prompts.events_resumable(
                                &agent_id,
                                state.server_vv.clone(),
                                resume_ask(&state),
                            ),
                        ));
                    }
            },
        }
    }
}

/// What an opening of an agent's stream asks to resume from: what the reader
/// holds *where the stream opens* — every reopen of the stream, whichever of
/// its paths opens it, reads the state as it stands then, not as it stood
/// when the stream was first asked for.
fn resume_ask(state: &Arc<State>) -> impl Fn() -> Option<(String, usize)> + Send + Sync + 'static {
    let state = Arc::clone(state);
    move || state.resume_at()
}

fn read_row<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

async fn next_step(
    watched: &mut Option<(String, SseStream<SyncFrame>)>,
) -> (String, Option<Result<SyncFrame, ApiError>>) {
    match watched {
        Some((agent_id, steps)) => (agent_id.clone(), steps.next().await),
        None => pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_std_conversation::Prompt;
    use ride_std_conversation::store::model::prompts;
    use ride_std_core::types::{ContentBlock, Role};

    /// A conversation holding one message: the copy a client that opened this
    /// agent before already has.
    fn copy_with_a_message() -> Conversation {
        let record = prompts::Model {
            id: Uuid::now_v7(),
            parent_id: None,
            created_at: chrono::Utc::now(),
            prompt: Prompt::Provider(ride_std_core::types::Prompt {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "hello".into(),
                }],
                extra: Default::default(),
            }),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: Default::default(),
            thinking_started_at: None,
            thinking_ended_at: None,
        };
        Conversation::from_records(&[record]).expect("a conversation")
    }

    /// The version the stream would be asked from.
    fn asked_from(state: &State) -> Option<loro::VersionVector> {
        state
            .server_vv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The point of the seed: a conversation this client already holds is
    /// asked for from the version it stands at, so the daemon answers with
    /// what moved since instead of the whole of it again.
    #[test]
    fn a_copy_a_client_holds_names_the_version_its_opening_asks_from() {
        let state = State::default();
        let copy = copy_with_a_message();
        state.seed_server_vv(Some(&copy));
        let seeded = asked_from(&state).expect("the copy names a version");
        assert_eq!(seeded, copy.version_now());
        assert!(
            !seeded.is_empty(),
            "a copy holding a message stands past version zero"
        );
    }

    /// A conversation this client holds nothing of is asked for whole: it
    /// knows no version, and a first opening is unchanged by the seed.
    #[test]
    fn a_conversation_held_nowhere_is_still_read_whole() {
        let state = State::default();
        state.seed_server_vv(None);
        assert!(
            asked_from(&state).is_none(),
            "no copy, no version: the daemon sends it all"
        );
    }

    /// The version names the copy of one agent, so a selection that moves
    /// leaves none behind for the agent it moved to.
    #[test]
    fn a_selection_that_moves_forgets_the_version_it_held() {
        let state = State::default();
        state.seed_server_vv(Some(&copy_with_a_message()));
        state.select(Some("another"));
        assert!(asked_from(&state).is_none(), "another agent, another copy");
    }

    /// The two failures ask for different things: a large update that broke
    /// while it arrived asks again from where it got to, and one that arrived
    /// whole and would not apply is worth nothing to ask from.
    #[test]
    fn an_update_that_will_not_apply_is_read_whole_where_a_broken_one_asks_again() {
        let state = State::default();
        // A selection, then the copy it found: the order an opening runs in.
        state.select(Some("an-agent"));
        state.seed_server_vv(Some(&copy_with_a_message()));
        *lock(&state.pending) = Some(Pending {
            id: "one".into(),
            total: 9,
            bytes: b"half".to_vec(),
        });

        // A slice that arrived out of the update it belongs to: what the
        // reader holds and the version it catches up from both stand, or the
        // rest of a large opening would be lost with it.
        state.request_resync_because("an update slice arrived out of its update");
        assert!(
            asked_from(&state).is_some(),
            "a broken read keeps the version it catches up from"
        );
        assert!(
            state.resume_at().is_some(),
            "and the update it is in the middle of"
        );

        // An update that arrived whole and would not apply: neither is worth
        // keeping, since the copy cannot take the version it names. It goes,
        // and the next read is the whole conversation.
        state.update_would_not_apply("an-agent", ApiError::Other("it would not apply".into()));
        assert!(
            asked_from(&state).is_none(),
            "an update that will not apply drops the version"
        );
        assert!(
            state.resume_at().is_none(),
            "and the bytes it was assembling"
        );
    }
}
