//! The daemon client: one session, the dialing end of every domain, and the
//! background tasks serving the live state streams.
//!
//! The conversation itself is not held here. The persistence module keeps this
//! side's copy of it; what this client does is ask that module for the rows a
//! screen draws, tell it what a screen decided, and hear what moved.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use crate::client::api_error::ApiError;
use crate::client::cache::Cache;
use crate::client::conversation::{self, Snapshot};
use crate::client::domains::{AGENTS_LIVE_CHANNEL, Agents, MODELS_LIVE_CHANNEL, Media};
use crate::client::media::MediaCache;
use crate::client::session::Session;
use crate::network::sleep;
use crate::protocol::wire::Failure;
use crate::ride::kernel::bus;
use crate::ride::std_client::view::{ConversationMove, RowsMove};
use crate::sync::{self, MovedEvent, PersistEvent, SyncFailedEvent};
use crate::view::{AgentChange, AgentInfo, CatalogResponse, PublicModel};
use wit_bindgen::rt::async_support::{JoinHandle, spawn_local};

/// How long a row's bytes wait before the disk sees them: a burst of listing
/// changes shares one write, carrying the last word any of them said.
const ROW_WRITE_WINDOW: Duration = Duration::from_secs(1);

/// The latest row bytes per row this client owes the disk: what a write
/// waits to carry once its window closes.
type RowWrites = Arc<Mutex<HashMap<(String, String), Vec<u8>>>>;

#[derive(Clone)]
pub struct DaemonClient {
    pub agents: Agents,
    pub media: Media,
    /// What the pictures this client keeps came to, read once per file.
    pub(crate) media_cache: MediaCache,
    running: Arc<Running>,
}

struct Running {
    url: String,
    state: Arc<State>,
    streams: Mutex<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
    }
}

impl DaemonClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let session = Arc::new(Session::new(base_url));
        let url = session.base_url().to_string();
        let cache = Cache::of(&url);
        crate::sync::point_at(cache.root().display().to_string());
        let (agents, media) = (
            Agents::new(session.clone()),
            Media::new(session.clone(), cache.clone()),
        );
        let state = State {
            cache: Some(cache.clone()),
            ..State::default()
        };
        state.seed();
        let state = Arc::new(state);
        let (events, heard) = mpsc::unbounded_channel();
        *lock(&HEARD) = Some(events);
        let follow = follow(state.clone(), agents.clone(), heard);
        let running = Running {
            url,
            state,
            streams: Mutex::new(spawn_local(follow)),
        };
        Self {
            agents,
            media,
            media_cache: MediaCache::new(cache),
            running: Arc::new(running),
        }
    }

    pub fn url(&self) -> &str {
        &self.running.url
    }

    pub fn selected(&self) -> Option<String> {
        lock(&self.running.state.selected).clone()
    }

    pub fn agent_list(&self) -> watch::Receiver<Option<Vec<AgentInfo>>> {
        self.running.state.agent_list.subscribe()
    }

    pub fn models(&self) -> watch::Receiver<Option<Vec<PublicModel>>> {
        self.running.state.models.subscribe()
    }

    /// The selected conversation as it stood when it last changed: what a
    /// screen draws its rows by.
    pub(crate) fn conversation(&self) -> watch::Receiver<Option<Snapshot>> {
        self.running.state.conversation.subscribe()
    }

    pub fn errors(&self) -> watch::Receiver<StreamErrors> {
        self.running.state.errors.subscribe()
    }

    /// Reads the live state again and says so when it moved: a write of this
    /// side's own asks, since its own move is the screen's to see at once.
    pub async fn refresh_pending(&self, agent_id: &str) {
        self.running.state.refresh(agent_id, None).await;
    }

    /// Selects `agent_id`: the module opens its copy, subscribes it, and this
    /// side reads the conversation as it stands.
    pub async fn select(&self, agent_id: &str) -> Result<(), ApiError> {
        if lock(&self.running.state.selected).as_deref() == Some(agent_id) {
            return Ok(());
        }
        self.running.state.select(Some(agent_id));
        if let Err(err) = sync::select(agent_id) {
            self.running.state.select(None);
            return Err(err);
        }
        self.running.state.land(agent_id).await;
        Ok(())
    }

    pub async fn unselect(&self) -> Result<(), ApiError> {
        self.running.state.select(None);
        sync::unselect();
        Ok(())
    }

    /// Forgets this agent's cached copy: what a delete leaves behind.
    pub async fn forget(&self, agent_id: &str) {
        self.running.state.agent_list.send_if_modified(|list| {
            let Some(items) = list.as_mut() else {
                return false;
            };
            let before = items.len();
            items.retain(|info| info.meta.id != agent_id);
            items.len() != before
        });
        self.running.state.evict(agent_id);
    }

    /// Every move the engine publishes for the selected conversation, as
    /// this stream's own copy of it: each reader is told each move.
    pub fn watch_moves(&self) -> tokio::sync::broadcast::Receiver<ConversationMove> {
        self.running.state.moves.subscribe()
    }
}

/// Where a frame on the event channel goes: the one client this instance
/// holds, which reads it as the move it names.
static HEARD: LazyLock<Mutex<Option<mpsc::UnboundedSender<PersistEvent>>>> =
    LazyLock::new(|| Mutex::new(None));

/// An event announced by the local Peer conversation replica.
pub(crate) fn on_persist_event(event: PersistEvent) {
    if let Some(heard) = lock(&HEARD).as_ref() {
        let _ = heard.send(event);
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

struct State {
    agent_list: watch::Sender<Option<Vec<AgentInfo>>>,
    models: watch::Sender<Option<Vec<PublicModel>>>,
    conversation: watch::Sender<Option<Snapshot>>,
    errors: watch::Sender<StreamErrors>,
    selected: Mutex<Option<String>>,
    moves: tokio::sync::broadcast::Sender<ConversationMove>,
    /// What the live state came to the last time a screen was told: a move
    /// that leaves it standing is not said again.
    stamp: Mutex<Option<String>>,
    cache: Option<Cache>,
    /// The latest row bytes this client owes the disk, per row: a burst of
    /// listing changes leaves one write waiting, carrying the last word.
    row_writes: RowWrites,
}

impl Default for State {
    fn default() -> Self {
        Self {
            agent_list: watch::channel(None).0,
            models: watch::channel(None).0,
            conversation: watch::channel(None).0,
            errors: watch::channel(StreamErrors::default()).0,
            selected: Mutex::new(None),
            moves: tokio::sync::broadcast::channel(1024).0,
            stamp: Mutex::new(None),
            cache: None,
            row_writes: RowWrites::default(),
        }
    }
}

impl State {
    fn select(&self, agent_id: Option<&str>) {
        let mut selected = lock(&self.selected);
        *selected = agent_id.map(str::to_string);
        self.conversation.send_replace(None);
        *lock(&self.stamp) = None;
        self.set_error(|e| &mut e.agent, None);
        // No conversation stands here now: said whole, as a screen reads it.
        self.deliver(ConversationMove::Whole);
    }

    fn listening(&self, agent_id: &str) -> bool {
        lock(&self.selected).as_deref() == Some(agent_id)
    }

    /// The conversation as the module holds it now, said whole: a selection
    /// opened on it, or another document stands here.
    async fn land(&self, agent_id: &str) {
        let Ok((snapshot, stamp)) = conversation::snapshot(agent_id).await else {
            return;
        };
        if !self.listening(agent_id) {
            return;
        }
        *lock(&self.stamp) = stamp;
        self.conversation.send_replace(Some(snapshot));
        self.deliver(ConversationMove::Whole);
    }

    /// Reads the live state — the inbox, the length, the status — and says so
    /// when it moved. When `pre_stamp` is already carried by `PersistEvent::Moved`,
    /// an unchanged stamp returns without any bus call.
    async fn refresh(&self, agent_id: &str, pre_stamp: Option<&str>) {
        if !self.listening(agent_id) {
            return;
        }
        if let Some(stamp) = pre_stamp {
            let mut sent = lock(&self.stamp);
            if sent.as_deref() == Some(stamp) {
                return;
            }
            *sent = Some(stamp.to_string());
        }
        let Ok((snapshot, stamp)) = conversation::snapshot(agent_id).await else {
            return;
        };
        if !self.listening(agent_id) {
            return;
        }
        if pre_stamp.is_none() {
            let mut sent = lock(&self.stamp);
            if sent.is_some() && *sent == stamp {
                return;
            }
            *sent = stamp;
        }
        self.conversation.send_replace(Some(snapshot));
        self.deliver(ConversationMove::Live);
    }

    /// What the persistence module announced: the document moved, or its
    /// stream broke.
    async fn heard_event(&self, event: PersistEvent) {
        match event {
            PersistEvent::Moved(MovedEvent {
                agent_id,
                whole,
                listing,
                changed,
                live_stamp,
            }) => {
                if !self.listening(&agent_id) {
                    return;
                }
                if whole {
                    // A whole move stands for every row: the conversation it
                    // names is the one a screen draws now, and one it already
                    // drew is not said again.
                    let before = self.conversation.borrow().clone();
                    let Ok((snapshot, stamp)) = conversation::snapshot(&agent_id).await else {
                        return;
                    };
                    if before.as_ref() == Some(&snapshot) {
                        return;
                    }
                    *lock(&self.stamp) = stamp;
                    self.conversation.send_replace(Some(snapshot));
                    self.deliver(ConversationMove::Whole);
                    return;
                }
                // A move with nothing to say is not sent: a write to the
                // state or the inbox moves no row and no listing.
                if listing.is_some() || !changed.is_empty() {
                    self.deliver(ConversationMove::Rows(RowsMove { listing, changed }));
                }
                self.refresh(&agent_id, Some(&live_stamp)).await;
            }
            PersistEvent::SyncFailed(SyncFailedEvent { agent_id, failure }) => {
                if self.listening(&agent_id) {
                    self.set_error(|e| &mut e.agent, Some(failure));
                }
            }
        }
    }

    fn deliver(&self, moved: ConversationMove) -> bool {
        let delivered = self.moves.send(moved).is_ok();
        if !delivered {
            *lock(&self.stamp) = None;
        }
        delivered
    }

    fn seed(&self) {
        let Some(cache) = &self.cache else {
            return;
        };
        let mut agents = Vec::new();
        for owner in cache.owners() {
            let dir = cache.owner(&owner);
            if let Some(mut info) = read_row::<AgentInfo>(&dir.join("agent.json")) {
                info.status = crate::protocol::status::Status::Idle;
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
            .map(|list| list.iter().map(|info| info.meta.id.clone()).collect())
            .unwrap_or_default();
        self.agent_list
            .send_modify(|list| change.apply(list.get_or_insert_default()));
        if matches!(change, AgentChange::Snapshot(_)) {
            self.clear_daemon_errors();
        }
        match change {
            AgentChange::Snapshot(all) => {
                for info in all {
                    self.keep_row(&info.meta.id, "agent.json", info);
                }
                let kept: Vec<&str> = all.iter().map(|info| info.meta.id.as_str()).collect();
                for id in before {
                    if !kept.contains(&id.as_str()) {
                        self.evict(&id);
                    }
                }
            }
            AgentChange::Changed(info) => self.keep_row(&info.meta.id, "agent.json", info),
            AgentChange::Removed(id) => self.evict(id),
        }
    }

    fn evict(&self, agent_id: &str) {
        if lock(&self.selected).as_deref() == Some(agent_id) {
            self.select(None);
        }
        sync::forget(agent_id);
        self.forget_row(agent_id);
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
            drop(spawn_local(async move {
                sleep(ROW_WRITE_WINDOW).await;
                let json = lock(&writes).remove(&key);
                if let Some(json) = json {
                    let _ = cache.write(&path, &json).await;
                }
            }));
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
        drop(spawn_local(async move { cache.remove(&owner).await }));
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

fn apply_models(state: &Arc<State>, models: Result<Vec<PublicModel>, ApiError>) {
    state.heard(
        |e| &mut e.models,
        models,
        |models| {
            state.agent_list.send_modify(|list| {
                if let Some(list) = list.as_mut() {
                    for info in list.iter_mut() {
                        if let Some(model) = info.meta.model.as_deref()
                            && let Some(entry) = models.iter().find(|m| m.name == model)
                        {
                            info.window = entry.context_length;
                        }
                    }
                }
            });
            state.models.send_replace(Some(models));
        },
    );
}

async fn refresh_snapshots(state: &Arc<State>, agents: &Agents) {
    match agents.list().await {
        Ok(list) => {
            state.apply_change(&AgentChange::Snapshot(list));
            state.clear_daemon_errors();
        }
        Err(err) => state.set_error(|e| &mut e.agents, Some(err.failure())),
    }
    apply_models(state, agents.models().await);
}

async fn follow(
    state: Arc<State>,
    agents: Agents,
    mut events: mpsc::UnboundedReceiver<PersistEvent>,
) {
    let mut agent_sub = bus::subscribe(AGENTS_LIVE_CHANNEL.to_string()).await.ok();
    let mut model_sub = bus::subscribe(MODELS_LIVE_CHANNEL.to_string()).await.ok();
    let link = crate::network::link_up();
    refresh_snapshots(&state, &agents).await;
    loop {
        let agent_next = async {
            match agent_sub.as_mut() {
                Some(sub) => sub.next().await,
                None => std::future::pending().await,
            }
        };
        let model_next = async {
            match model_sub.as_mut() {
                Some(sub) => sub.next().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some(delivery) = agent_next => {
                if let Ok(change) = serde_json::from_slice::<AgentChange>(&delivery.payload()) {
                    state.apply_change(&change);
                }
            },
            Some(delivery) = model_next => {
                if let Ok(catalog) = serde_json::from_slice::<CatalogResponse>(&delivery.payload()) {
                    apply_models(&state, Ok(catalog.models));
                }
            },
            _ = link.notified() => {
                refresh_snapshots(&state, &agents).await;
            },
            Some(event) = events.recv() => state.heard_event(event).await,
        }
    }
}

fn read_row<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{ContentBlock, Role};
    use crate::sync::{InboxEntry, PersistStatus};

    fn snapshot_of(agent_id: &str, rows: usize) -> Snapshot {
        Snapshot {
            agent_id: agent_id.to_string(),
            doc_id: 7,
            row_count: rows,
            inbox: vec![InboxEntry {
                id: uuid::Uuid::now_v7().to_string(),
                role: Role::User,
                content: vec![ContentBlock::Text("hello".into())],
                sent_at: chrono::Utc::now().to_rfc3339(),
                extra_json: None,
                taken: None,
                notification: false,
            }],
            status: Some(PersistStatus::Answering),
        }
    }

    /// A move that names no row and no listing is not worth a frame: the
    /// screen would rebuild nothing from it.
    #[test]
    fn a_named_row_move_is_sent_as_the_move_it_is() {
        let state = State::default();
        let mut moves = state.moves.subscribe();
        state.select(Some("an-agent"));
        assert_eq!(
            moves.try_recv(),
            Ok(ConversationMove::Whole),
            "the selection"
        );

        state.deliver(ConversationMove::Rows(RowsMove {
            listing: Some(4),
            changed: vec![3],
        }));
        assert!(matches!(
            moves.try_recv(),
            Ok(ConversationMove::Rows(rows)) if rows.changed == vec![3] && rows.listing == Some(4)
        ));
    }

    /// A selection that moves leaves no conversation for the next agent to
    /// inherit: a screen applies the whole of whatever it is told next.
    #[test]
    fn a_selection_that_moves_drops_the_conversation_it_held() {
        let state = State::default();
        state.conversation.send_replace(Some(snapshot_of("one", 3)));
        *lock(&state.stamp) = Some("3|3|answering".into());

        state.select(Some("two"));

        assert!(
            state.conversation.borrow().is_none(),
            "another agent, another copy"
        );
        assert!(
            lock(&state.stamp).is_none(),
            "and nothing to compare against"
        );
    }
}
