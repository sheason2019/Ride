//! Client-side conversation replica and sync logic.

use crate::MessageDraft;
use crate::client::api_error::ApiError;
use crate::client::cache::Cache;
use crate::client::session::Session;
use crate::client::session::SseStream;
use crate::view::row::{MediaStat as AssetStat, PromptView, media_paths};
use base64::Engine;
use ride_std_conversation::SyncFrame;
use ride_std_conversation::error::RideError;
use ride_std_conversation::store::model::prompts;
use ride_std_conversation::wire::{decode_bytes as decode, encode_bytes as encode, media_route};
use ride_std_conversation::wit::ride::std_protocol::types::{ContentBlock, Role};
use ride_std_conversation::{Conversation, InboxItem, Prompt as WorkspacePrompt};
use ride_std_conversation::{decode_vv, encode_vv};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The status name a live stamp carries: unlike `is_busy`, it tells an answer
/// from a compaction of the same conversation.
fn status_tag(
    status: &ride_std_conversation::wit::ride::std_protocol::types::Status,
) -> &'static str {
    use ride_std_conversation::wit::ride::std_protocol::types::Status;
    match status {
        Status::Idle => "idle",
        Status::Answering => "answering",
        Status::Compacting => "compacting",
        Status::Interrupted => "interrupted",
        Status::Failed(_) => "failed",
    }
}

/// One agent's conversation as the daemon has it, as this process holds it:
/// the same Loro document, kept up to date by the versions the stream names,
/// and read for the rows a screen shows.
#[derive(Debug, Clone)]
pub struct Replica {
    view: Conversation,
}

impl Replica {
    /// The conversation `snapshot` holds, whole.
    ///
    /// Reading a conversation of thousands of records is work worth the better
    /// part of two seconds — the import, then the index that says which
    /// records are rows — and none of it may run on the runtime: a worker
    /// held here carries no stream frame and answers no row until it returns,
    /// which a screen feels as the conversation freezing. So it runs on a
    /// thread of its own, and the caller waits for it there.
    async fn open(snapshot: &[u8]) -> Result<Self, ApiError> {
        Self::from_view(Conversation::open_snapshot(snapshot).map_err(settle)?).map_err(settle)
    }

    /// The document itself, cheap to hold: a copy of it is what the cache
    /// writes, and the write happens away from every other reader of this
    /// copy.
    fn document(&self) -> Conversation {
        self.view.clone()
    }

    pub(crate) fn from_view(view: Conversation) -> Result<Self, RideError> {
        Ok(Self { view })
    }

    /// The conversation a row is read from, by its place.
    pub fn view(&self) -> &Conversation {
        &self.view
    }

    /// What the document says the agent is doing, and what this client last
    /// asked for when that is newer: a wish is written into the document too,
    /// so the two are one value and this reads the one that stands.
    fn status(&self) -> ride_std_conversation::wit::ride::std_protocol::types::Status {
        self.view
            .state()
            .unwrap_or(ride_std_conversation::wit::ride::std_protocol::types::Status::Idle)
    }

    /// A cheap stamp of the state: everything that would make
    /// the live state differ, written small. Counting and joining what
    /// it holds keeps a streamed token — which moves no part of it — from
    /// building the state whole on every event.
    pub fn live_stamp(&self) -> String {
        use std::fmt::Write as _;
        let mut stamp = String::new();
        let _ = write!(
            stamp,
            "{}|{}|{}|",
            self.view.inbox_count(),
            self.row_len(),
            status_tag(&self.status())
        );
        stamp
    }

    /// The inbox as a screen lists it, oldest first: what no pass has taken
    /// in yet, read off the copy — nothing beside the document keeps them.
    pub fn inbox(&self) -> Vec<MessageDraft> {
        self.view
            .inbox()
            .iter()
            .map(crate::view::row::inbox_draft)
            .collect()
    }

    /// How many rows a screen draws: one read of the list's length.
    pub fn row_len(&self) -> usize {
        self.view.row_count()
    }

    /// The record at place `at`, with how many places there are.
    pub fn row_at(&self, at: usize) -> Option<(prompts::Model, usize)> {
        Some((self.view.record_at(at)?, self.view.row_count()))
    }
}

/// What a message carries, with its pictures kept as files and named by the
/// reference the document holds instead of the bytes it would otherwise hold.
///
/// A reference is a line the conversation syncs once. The bytes behind it
/// would be synced to every side that ever reads the conversation, and read
/// again on every frame that touches it, for as long as the conversation is
/// kept. The name is the content's hash, so the same picture is one file
/// however often it is sent.
impl Prompts {
    async fn keep_images(
        &self,
        agent_id: &str,
        content: &[ride_std_conversation::wit::ride::std_protocol::types::ContentBlock],
    ) -> Vec<ride_std_conversation::wit::ride::std_protocol::types::ContentBlock> {
        let mut kept = content.to_vec();
        for block in &mut kept {
            if let ride_std_conversation::wit::ride::std_protocol::types::ContentBlock::Image(
                source,
            ) = block
                && let Some(reference) = self.keep_image(agent_id, source).await
            {
                *source = reference;
            }
        }
        kept
    }

    /// The reference `source` becomes once its bytes are kept; none for one
    /// that is a reference already, or whose bytes cannot be read or written.
    ///
    /// The bytes go to the daemon, which keeps them under the agent's media
    /// directory: the document names them, and every side that reads the name
    /// reads them from there. A client that kept them only for itself would
    /// write a document no other side could read.
    async fn keep_image(
        &self,
        agent_id: &str,
        source: &ride_std_conversation::wit::ride::std_protocol::types::ImageSource,
    ) -> Option<ride_std_conversation::wit::ride::std_protocol::types::ImageSource> {
        let ride_std_conversation::wit::ride::std_protocol::types::ImageSource::Base64(image) =
            source
        else {
            return None;
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .ok()?;
        let relative = ride_std_conversation::media::content_path(&bytes);
        let route = media_route(agent_id, &relative);
        self.session
            .post_bytes::<ride_std_conversation::wire::Kept>(&route, bytes)
            .await
            .ok()?;
        Some(
            ride_std_conversation::wit::ride::std_protocol::types::ImageSource::Url(format!(
                "asset:{relative}"
            )),
        )
    }
}

fn settle(err: RideError) -> ApiError {
    ApiError::Other(err.to_string())
}

/// Why a copy this client does not hold cannot be read or written: every
/// command names an agent through a copy, and a copy exists once the
/// conversation has been opened. There is one such failure, so it is said
/// once.
fn unopened() -> ApiError {
    ApiError::Other("the conversation has not been read yet".into())
}

/// How long a moved copy waits for the snapshot that carries it: updates that
/// arrive together — a burst of follow-ups — share one rewrite.
const KEEP_WINDOW: std::time::Duration = std::time::Duration::from_secs(3);

/// How far a wait stretches past the first move that opened it. Streaming
/// pushes each window back as the next token lands, so the cap is what keeps
/// the disk's copy from lagging a run that never pauses.
const KEEP_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// How long the wait stretches once a rewrite took longer than the window it
/// was for. A conversation of tens of megabytes costs most of a second to
/// export, so rewriting it every window spends the whole time between windows
/// writing; the copy on disk is a cache, and one that lags is worth far more
/// than one that keeps a screen waiting for a stream the writes crowd out.
const KEEP_WINDOW_MOST: std::time::Duration = std::time::Duration::from_secs(30);

/// How long the next rewrite of a copy waits, given how long the last one
/// took: the window it took to keep up with, at least a window and at most
/// the longest.
fn keep_window(took: std::time::Duration) -> std::time::Duration {
    took.clamp(KEEP_WINDOW, KEEP_WINDOW_MOST)
}

/// Writes what [`Prompts::keep_update`] names, away from the request that
/// took it: the copy in memory is what moved, and the snapshot on disk
/// follows at most [`KEEP_WINDOW`] behind — the document whole, rewritten,
/// never a log replayed. What the window still holds when the client dies is
/// lost: the snapshot is a cache of what the daemon holds, and the next pull
/// rebuilds it.
async fn keep_updates(
    cache: Cache,
    replicas: Arc<std::sync::Mutex<HashMap<String, Replica>>>,
    mut inbox: tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    // The agents whose copy the disk's snapshot stands behind, and when
    // their window closes.
    let mut due: HashMap<String, std::time::Instant> = HashMap::new();
    // The first move of the wait each agent is in: streaming keeps pushing
    // the window's end back, so this is what holds it to [`KEEP_MAX_WAIT`].
    let mut first_dirty: HashMap<String, std::time::Instant> = HashMap::new();
    // How long each agent's window is: the window the last rewrite took to
    // keep up with, at least KEEP_WINDOW. A rewrite that outlasts its window
    // is one the next window would arrive in the middle of, so the wait
    // stretches to what the write actually costs.
    let mut windows: HashMap<String, std::time::Duration> = HashMap::new();
    loop {
        // The next window to close, when one is open.
        let earliest = due.values().copied().min();
        tokio::select! {
            batch = inbox.recv() => {
                let Some(first) = batch else { break };
                let mut agents = vec![first];
                while let Ok(more) = inbox.try_recv() {
                    agents.push(more);
                }
                let now = std::time::Instant::now();
                for agent in agents {
                    let window = windows
                        .get(&agent)
                        .copied()
                        .unwrap_or(KEEP_WINDOW);
                    let began = *first_dirty.entry(agent.clone()).or_insert(now);
                    let deadline = (now + window).min(began + KEEP_MAX_WAIT);
                    due.insert(agent, deadline);
                }
            }
            _ = maybe_sleep(earliest), if earliest.is_some() => {
                let now = std::time::Instant::now();
                let ready: Vec<String> = due
                    .iter()
                    .filter(|(_, at)| **at <= now)
                    .map(|(agent, _)| agent.clone())
                    .collect();
                for agent in ready {
                    due.remove(&agent);
                    first_dirty.remove(&agent);
                    // The lock is held for the lookup alone: the document it
                    // hands back is a handle on the same document, and the
                    // export the write needs runs after the lock is given up.
                    let document = {
                        let replicas = replicas
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        replicas.get(&agent).map(Replica::document)
                    };
                    let Some(document) = document else {
                        continue;
                    };
                    let writing = std::time::Instant::now();
                    let Ok(snapshot) = document.snapshot() else {
                        continue;
                    };
                    let _ = cache.write(&cache.snapshot(&agent), &snapshot).await;
                    windows.insert(agent, keep_window(writing.elapsed()));
                }
            }
        }
    }
}

async fn maybe_sleep(until: Option<std::time::Instant>) {
    match until {
        Some(at) => {
            crate::platform::rt::sleep(at.saturating_duration_since(std::time::Instant::now()))
                .await
        }
        None => std::future::pending().await,
    }
}

/// What a screen is told about the conversation it draws: that it moved, and
/// what of it. The document is the screen's own to read — the rows it lists,
/// the row being written, the live state beside them are all in the copy this
/// client holds — so nothing derived travels here. What travels is what a copy
/// cannot work out by itself: which of the two halves moved, and which rows,
/// so a screen reads those and no others.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Part {
    /// The conversation moved.
    ///
    /// `listing` is how long the listing is, when that changed. A screen keys
    /// its rows by place, so the length is what it draws; the side that
    /// counted it says the number rather than saying "it moved" and letting
    /// the screen ask.
    ///
    /// `writing` is the record whose body a token moved, when one did. A
    /// token is the answer being written, and a row that is not that answer
    /// is not told anything.
    Moved {
        #[serde(skip_serializing_if = "Option::is_none")]
        listing: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        writing: Option<Uuid>,
    },
    /// The live state beside the rows moved: what the agent is doing, the
    /// inbox, the questions and the running calls. What it comes to is read
    /// from the store that holds it, where the screen asks for it.
    Live,
}

/// The prompts of a daemon's agents. Built by the client and held as one of
/// its fields, so a caller reaches them by name: `client.prompts.inbox(...)`.
///
/// Each agent's conversation is held here as a Loro document and its live
/// state as a Loro ephemeral store, both read from the daemon and kept up to
/// date by its stream: what a screen reads, instead of asking the daemon for
/// its records again.
#[derive(Debug, Clone)]
pub struct Prompts {
    session: Arc<Session>,
    /// What this client already read of each conversation: what a screen
    /// opens on, and what an away daemon still leaves readable.
    cache: Cache,
    /// Held behind a std lock: a sync round reads the version here while
    /// building its request, which is no place to wait.
    replicas: Arc<std::sync::Mutex<HashMap<String, Replica>>>,
    /// Where `keep_update` hands an update over: started when the first one
    /// arrives — an async context, where the writer's task can spawn — and
    /// shared by every copy of this `Prompts`.
    disk: Arc<std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<String>>>,
    /// Where a write of this client's own says so: the syncer watching that
    /// agent wakes and pushes what the copy holds and the daemon lacks. Set
    /// once, when a client that has a syncer is built.
    wake: Arc<std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<String>>>,
    /// What each kept media file came to — its bytes, its pixels, its type —
    /// by the owner and the path it was kept under. A row asks for this as it
    /// draws, and reading it means opening the file; the same picture is drawn
    /// by every frame of a scroll, so it is read once.
    media: KeptMediaMap,
}

/// What each kept media file came to, by the owner and the path it was kept
/// under.
type KeptMediaMap = Arc<std::sync::Mutex<HashMap<(String, String), Option<KeptMedia>>>>;

/// What a media file this client keeps came to: the size the screen lays a row
/// out by, and the type it draws it as. Read once from the file and kept, so a
/// row that redraws does not read it again.
#[derive(Debug, Clone, Copy)]
struct KeptMedia {
    bytes: u64,
    pixels: Option<(u32, u32)>,
    kind: Option<&'static str>,
}

impl Prompts {
    pub(crate) fn new(session: Arc<Session>, cache: Cache) -> Self {
        Self {
            session,
            cache,
            replicas: Arc::default(),
            disk: Arc::default(),
            wake: Arc::default(),
            media: Arc::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Replica>> {
        self.replicas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The ops this copy holds past `from`: what a push hands over, only what
    /// the daemon lacks. The export runs off the runtime and away from the
    /// replicas' lock, so a screen reading a row never waits on it.
    pub async fn delta_since(&self, agent_id: &str, from: &loro::VersionVector) -> Option<Vec<u8>> {
        let view = self.view_of(agent_id)?;
        view.update_since(from)
    }

    /// Opens the copy this client kept of `agent_id`, unless one is held, and
    /// answers what it lists: what a screen opens on before the stream says
    /// anything, and what an away daemon still leaves readable.
    pub async fn load_cached(&self, agent_id: &str) -> Option<Conversation> {
        if let Some(held) = self.view_of(agent_id) {
            return Some(held);
        }
        let replica = self.open_cached(agent_id).await?;
        let held = replica.view.clone();
        self.lock().insert(agent_id.to_string(), replica);
        Some(held)
    }

    /// Takes `snapshot` — the document whole, its own bytes — as what this
    /// client holds of `agent_id`, and keeps it as the copy's base.
    pub async fn attach(&self, agent_id: &str, snapshot: &[u8]) -> Result<(), ApiError> {
        let replica = Replica::open(snapshot).await?;
        self.lock().insert(agent_id.to_string(), replica);
        self.keep_base(agent_id, snapshot).await;
        Ok(())
    }

    /// The copy itself, as a screen reads it: the document, what the agent
    /// is doing, and the version the daemon named — one value, cloned.
    pub fn replica_of(&self, agent_id: &str) -> Option<Replica> {
        self.lock().get(agent_id).cloned()
    }

    pub fn view_of(&self, agent_id: &str) -> Option<Conversation> {
        self.lock()
            .get(agent_id)
            .map(|replica| replica.view.clone())
    }

    /// The conversation this client kept: what a screen opens on without
    /// asking the daemon.
    async fn open_cached(&self, agent_id: &str) -> Option<Replica> {
        let snapshot = self.cache.read(&self.cache.snapshot(agent_id)).await?;
        Replica::open(&snapshot).await.ok()
    }

    /// Keeps `snapshot` as what this conversation starts from.
    async fn keep_base(&self, agent_id: &str, snapshot: &[u8]) {
        let _ = self
            .cache
            .write(&self.cache.snapshot(agent_id), snapshot)
            .await;
    }

    /// Notes that the copy moved, without waiting on the file it goes to:
    /// the writer behind `disk` rewrites the snapshot the copy stands as,
    /// at most one rewrite a window. A client that dies loses what the
    /// window held — the copy was a cache, and the next stream rebuilds it
    /// from the daemon.
    fn keep_update(&self, agent_id: &str) {
        let writer = self.disk.get_or_init(|| {
            let (writer, inbox) = tokio::sync::mpsc::unbounded_channel();
            drop(wit_bindgen::rt::async_support::spawn_local(keep_updates(
                self.cache.clone(),
                Arc::clone(&self.replicas),
                inbox,
            )));
            writer
        });
        let _ = writer.send(agent_id.to_string());
    }

    /// Applies the history the stream carried: a frame's payload, base64 as
    /// it travels, decoded to the document's own bytes and applied. Answers
    /// the version the bytes landed at, so the caller can aim its next push.
    pub async fn apply_update(
        &self,
        agent_id: &str,
        update: &str,
    ) -> Result<loro::VersionVector, ApiError> {
        self.apply_bytes(agent_id, decode(update)?).await
    }

    /// Applies the document's own bytes: a frame's payload decoded, or a
    /// pull's answer bare. The import runs off the runtime and away from the
    /// replicas' lock — a catch-up piece is heavy, and a screen reading a row
    /// must not wait on it. It lands in the shared document, so every handle
    /// reads what arrives without being handed a new one.
    pub async fn apply_bytes(
        &self,
        agent_id: &str,
        update: Vec<u8>,
    ) -> Result<loro::VersionVector, ApiError> {
        // A copy this client does not hold yet is opened from the update
        // itself: the first frame a conversation sent whole is the document,
        // and there is nothing it could be applied to otherwise.
        let attached = !self.lock().contains_key(agent_id);
        if attached {
            self.attach(agent_id, &update).await?;
        }
        let view = self.view_of(agent_id).ok_or_else(unopened)?;
        let landed = if attached {
            view.version_now()
        } else {
            view.apply(&update).map_err(settle)?
        };
        self.keep_update(agent_id);
        Ok(landed)
    }

    /// What a media file this client keeps came to, read once: the file is
    /// opened for its size, its pixels and its type the first time a row draws
    /// it, and every frame after that takes the answer already here.
    ///
    /// A row asks for this as it draws — on the screen's own thread — so the
    /// file is read once per picture and never once per frame.
    fn kept_media(&self, agent_id: &str, path: &str) -> Option<KeptMedia> {
        let relative = path.trim_start_matches('/');
        let key = (agent_id.to_string(), relative.to_string());
        {
            let held = self
                .media
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(known) = held.get(&key) {
                return *known;
            }
        }
        let read = self.read_kept_media(agent_id, relative);
        self.media
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, read);
        read
    }

    /// The file itself, read: its bytes, its pixels when it is an image, and
    /// its type. None when this client does not keep it.
    fn read_kept_media(&self, agent_id: &str, relative: &str) -> Option<KeptMedia> {
        let kept = self.cache.media(agent_id, relative)?;
        let bytes = std::fs::metadata(&kept).ok()?.len();
        let pixels = image::image_dimensions(&kept).ok();
        let kind = std::fs::File::open(&kept).ok().and_then(|mut file| {
            let mut head = [0u8; 256];
            let read = std::io::Read::read(&mut file, &mut head).ok()?;
            ride_std_conversation::media::media_type(&head[..read])
        });
        Some(KeptMedia {
            bytes,
            pixels,
            kind,
        })
    }

    /// What this client already knows about the media `paths` it keeps: read
    /// from the files themselves, nothing asked of anyone. A path whose file
    /// has not been kept yet is left out.
    pub(crate) fn held_stats(
        &self,
        agent_id: &str,
        paths: &[String],
    ) -> HashMap<String, AssetStat> {
        let mut stats = HashMap::new();
        for path in paths {
            let relative = path.trim_start_matches('/');
            if let Some(stat) = self.held_stat(agent_id, relative) {
                stats.insert(relative.to_string(), stat);
            }
        }
        stats
    }

    /// The media types of the files `paths` name that this client keeps,
    /// read from their first bytes: what a row draws is decided once.
    pub(crate) fn held_kinds(
        &self,
        agent_id: &str,
        paths: &[String],
    ) -> HashMap<String, &'static str> {
        let mut kinds = HashMap::new();
        for path in paths {
            let relative = path.trim_start_matches('/');
            if let Some(kind) = self
                .kept_media(agent_id, relative)
                .and_then(|kept| kept.kind)
            {
                kinds.insert(relative.to_string(), kind);
            }
        }
        kinds
    }

    /// What this client's kept copy of one media file says: its bytes, and an
    /// image's pixels; none when the file has not been kept here yet.
    pub fn held_stat(&self, agent_id: &str, path: &str) -> Option<AssetStat> {
        let kept = self.kept_media(agent_id, path)?;
        Some(AssetStat {
            width: kept.pixels.map(|(width, _)| width),
            height: kept.pixels.map(|(_, height)| height),
            bytes: Some(kept.bytes),
        })
    }

    /// The pixels of one media file this client keeps, when it is an image it
    /// can read; none when it is not, or has not been kept here yet.
    pub fn held_size(&self, agent_id: &str, path: &str) -> Option<(u32, u32)> {
        let stat = self.held_stat(agent_id, path)?;
        Some((stat.width?, stat.height?))
    }

    /// The row of record `id`, shaped for a screen, from the records this
    /// client holds and the live state beside them.
    ///
    /// Addressed by the record, not its place: a row stays the row it is when
    /// the conversation grows above it, and a handle on it does not have to be
    /// handed back for the position to be worked out again.
    pub fn row_view(&self, replica: &Replica, agent: &str, index: usize) -> Option<PromptView> {
        // The row at the place the screen draws it at: one record read from
        // the document this copy holds, and the number of rows beside it.
        let (record, len) = replica.row_at(index)?;
        // A standalone tool-result record is absorbed by the row above it:
        // it has no row of its own to draw.
        if matches!(&record.prompt, WorkspacePrompt::Provider(prompt) if prompt.role == Role::ToolResult)
        {
            return None;
        }
        // The row and the results its calls answered, read by the places
        // those calls name: the place the screen asks for is the place the
        // record stands at, so nothing is looked up by id.
        let mut records = vec![record];
        records.extend(replica.view().results_of(index));
        // What the row's calls answered is the conversation's own: a result
        // is a record from the moment its call starts, so nothing is read
        // beside the document.
        let answers = crate::view::row::answers(crate::view::row::record_results(&records));
        let paths = media_paths(&records);
        // The sizes come from the media files this client keeps: a picture's
        // pixels are the file's, not a field the conversation carries.
        let sizes = self.held_stats(agent, &paths);
        let kinds = self.held_kinds(agent, &paths);
        let (record, _) = records.split_first()?;
        Some(crate::view::row::row(
            record, &answers, index, len, &sizes, &kinds,
        ))
    }

    /// Tells `wake` when the record at `at` of `agent` changes, and nothing
    /// else.
    ///
    /// A screen with thirty rows open holds thirty of these: each wakes its
    /// own row, where one watch on the conversation would wake all thirty to
    /// find out that none of them moved.
    pub fn watch_row(
        &self,
        agent_id: &str,
        at: usize,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<loro::Subscription> {
        let replicas = self.lock();
        let replica = replicas.get(agent_id)?;
        replica.view.watch_record(at, wake)
    }

    /// Sends the message to the conversation: one command, the daemon
    /// appends it to the inbox and takes it in — the message shows in the
    /// chat stream as the conversation's own event says it did, and the
    /// inbox a screen lists is what the daemon holds, never a local guess.
    pub async fn chat(
        &self,
        agent_id: &str,
        content: &[ride_std_conversation::wit::ride::std_protocol::types::ContentBlock],
    ) -> Result<(), ApiError> {
        self.ensure(agent_id).await?;
        // The pictures a message carries are kept as files here, and the
        // document names them. Bytes in the document are bytes every side
        // syncs, re-reads and re-writes for as long as the conversation is
        // kept; a reference is one line, and the file behind it is written
        // once because its name is its hash.
        let content = self.keep_images(agent_id, content).await;
        let mut entry = self.entry(
            ride_std_conversation::wit::ride::std_protocol::types::Role::User,
            content,
        );
        // Enrich the entry's metadata on the client bus: the machine module
        // there fills in `source`, this machine's URL and the time. Going out
        // through the chain is what lets a listener see and patch the frame.
        let frame = crate::ride::std_protocol::ext::PromptExtraFrame {
            agent_id: agent_id.to_string(),
            entry_id: entry.id.to_string(),
            extra_json: Some(serde_json::to_string(&entry.extra).unwrap_or_default()),
        };
        let reply = if let Ok(frame_bytes) = serde_json::to_vec(&frame) {
            let ctx = crate::ride::kernel::ride_network_host::Context::new();
            ctx.set_value("frame", &frame_bytes);
            ctx.set_value("optional", b"1".as_slice());
            match crate::ride::kernel::ride_network_host::emit(
                "ride-std::ext::prompt-extra".to_string(),
                &ctx,
            )
            .await
            {
                Ok(()) => ctx.get_value("response"),
                Err(_) => None,
            }
        } else {
            None
        };
        if let Some(raw) = reply
            && let Ok(enriched) =
                serde_json::from_slice::<crate::ride::std_protocol::ext::PromptExtraFrame>(&raw)
        {
            entry.extra =
                serde_json::from_str(&enriched.extra_json.unwrap_or_default()).unwrap_or_default();
        }
        self.ask_with_turn(agent_id, entry).await?;
        Ok(())
    }

    /// A write of this client's making reached its own copy, and the daemon
    /// has not heard of it: the wake says so, and the syncer pushes what the
    /// copy holds and the daemon lacks. Nothing is kept here — the copy is
    /// the record, and a version vector names exactly what the daemon is
    /// missing — so a push that fails is not a write lost, only one still to
    /// send, and the next wake sends it.
    pub(crate) fn send_doc_update(&self, agent_id: &str) {
        if let Some(wake) = self.wake.get() {
            let _ = wake.send(agent_id.to_string());
        }
    }

    /// What this copy's live store holds, whole, for the daemon to be told:
    /// the store's own bytes. Nothing says which of them are new — it has no
    /// version to ask from — so the whole of it goes, which is small: a
    /// Where a write of this client's own says so: a channel whose reader
    /// wakes the syncer for the agent named. Set when the client that owns
    /// this copy starts, and only once.
    pub(crate) fn watch_writes(&self, documents: tokio::sync::mpsc::UnboundedSender<String>) {
        let _ = self.wake.set(documents);
    }

    /// The messages waiting in the conversation, as a screen lists them,
    /// oldest first: what no pass has taken in yet.
    pub fn inbox_lines(&self, agent_id: &str) -> Vec<MessageDraft> {
        let replicas = self.lock();
        let Some(replica) = replicas.get(agent_id) else {
            return Vec::new();
        };
        replica.inbox()
    }

    /// A turn and the run it asks for, in one write: the state says
    /// `Answering` — the loop is to take the turn up — and the entry waits in
    /// the inbox beside it, so a pass woken by the state finds the turn to run
    /// on already there.
    ///
    /// One write rather than two: a state pushed alone is a state whose turn
    /// may not have landed, and the pass it wakes finds nothing to take and
    /// goes back to sleep with the turn still waiting.
    async fn ask_with_turn(
        &self,
        agent_id: &str,
        entry: ride_std_conversation::InboxEntry,
    ) -> Result<Uuid, ApiError> {
        self.ensure(agent_id).await?;
        let view = self.on_copy(agent_id, |replica| Ok(replica.view.clone()))?;
        view.set_state(&ride_std_conversation::wit::ride::std_protocol::types::Status::Answering)
            .map_err(settle)?;
        view.inbox_append(&entry).map_err(settle)?;
        self.send_doc_update(agent_id);
        Ok(entry.id)
    }

    /// The entry a client writes of what it asks the agent: one shape, from
    /// the role it says and whatever that role carries.
    fn entry(
        &self,
        role: ride_std_conversation::wit::ride::std_protocol::types::Role,
        content: Vec<ContentBlock>,
    ) -> ride_std_conversation::InboxEntry {
        ride_std_conversation::InboxEntry {
            id: Uuid::new_v4(),
            role,
            content,
            sent_at: chrono::Utc::now(),
            taken: None,
            extra: ride_std_conversation::types_ext::Extra::new(),
            notification: false,
        }
    }

    /// Runs `f` on `agent_id`'s copy, holding the lock for the call.
    ///
    /// Every read of a held copy goes through here, so the one thing that can
    /// go wrong — this client has not opened that conversation — is said in
    /// one place, in one way, and the twelve callers that used to spell it out
    /// do not.
    fn on_copy<T>(
        &self,
        agent_id: &str,
        f: impl FnOnce(&Replica) -> Result<T, ApiError>,
    ) -> Result<T, ApiError> {
        let replicas = self.lock();
        let replica = replicas.get(agent_id).ok_or_else(unopened)?;
        f(replica)
    }

    /// Picks the model `agent_id` runs on from now on: written into the
    /// document, which is where both sides say it.
    pub async fn set_model(&self, agent_id: &str, model: &str) -> Result<(), ApiError> {
        self.ensure(agent_id).await?;
        let (_, effort) = self.config_of(agent_id)?;
        self.write_config(agent_id, Some(model), effort.as_deref())
            .await
    }

    /// Picks `agent_id`'s thinking effort; none is the model's own default.
    pub async fn set_effort(&self, agent_id: &str, effort: Option<&str>) -> Result<(), ApiError> {
        self.ensure(agent_id).await?;
        let (model, _) = self.config_of(agent_id)?;
        self.write_config(agent_id, model.as_deref(), effort).await
    }

    /// What this copy holds the agent running on, as the document says it.
    fn config_of(&self, agent_id: &str) -> Result<(Option<String>, Option<String>), ApiError> {
        self.on_copy(agent_id, |replica| Ok(replica.view.config()))
    }

    /// Writes what the agent runs on into the document, and wakes the
    /// syncer: the daemon reads it there and makes the row say so.
    async fn write_config(
        &self,
        agent_id: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), ApiError> {
        let view = self.on_copy(agent_id, |replica| Ok(replica.view.clone()))?;
        view.set_config(model, effort).map_err(settle)?;
        self.send_doc_update(agent_id);
        Ok(())
    }

    /// Stops the agent's run: written as the status the client wants, which
    /// is the one field both sides say a state in. The daemon reads it off
    /// the store as somebody else's write, settles the run, and the status
    /// it writes next is what the agent is.
    pub async fn interrupt(&self, agent_id: &str) -> Result<(), ApiError> {
        self.want(
            agent_id,
            ride_std_conversation::wit::ride::std_protocol::types::Status::Interrupted,
        )
        .await
    }

    /// Asks the agent to summarise its context, the same way: the status a
    /// client writes is what it wants, and `compacting` is the move.
    pub async fn compact(&self, agent_id: &str) -> Result<(), ApiError> {
        self.want(
            agent_id,
            ride_std_conversation::wit::ride::std_protocol::types::Status::Compacting,
        )
        .await
    }

    /// Writes `status` as the client's wish on the live store it holds, and
    /// wakes the syncer: the daemon reads it as an import, which is the whole
    /// of how it tells its own writing from a client's.
    async fn want(
        &self,
        agent_id: &str,
        status: ride_std_conversation::wit::ride::std_protocol::types::Status,
    ) -> Result<(), ApiError> {
        self.ensure(agent_id).await?;
        let view = self.on_copy(agent_id, |replica| Ok(replica.view.clone()))?;
        view.set_state(&status).map_err(settle)?;
        // The document carries it: a wish is a write like any other, and what
        // the daemon makes of it comes back the way a state always does.
        self.send_doc_update(agent_id);
        Ok(())
    }

    /// Takes back the newest message the daemon has not read yet, answering
    /// what it took: none once there is nothing to take.
    ///
    /// The message waits in the inbox until the take-in that gives it to the
    /// agent. What was taken leaves the document by this client's own write,
    /// and the words are the entry's — nothing is asked of any side.
    pub async fn withdraw(&self, agent_id: &str) -> Result<Option<InboxItem>, ApiError> {
        self.ensure(agent_id).await?;
        let content = self.on_copy(agent_id, |replica| {
            Ok(replica
                .view
                .inbox_take()
                .map_err(settle)?
                .map(|(entry, _)| entry.content))
        })?;
        let Some(content) = content else {
            return Ok(None);
        };
        // The removal travels the way the append came.
        self.send_doc_update(agent_id);
        Ok(Some(InboxItem::Prompt(content)))
    }

    /// Sends `bytes` as an `Update` frame over the active conversation socket.
    pub(crate) async fn write_update(&self, bytes: &[u8]) -> bool {
        let Ok(text) = serde_json::to_string(&SyncFrame::Update {
            update: encode(bytes),
        }) else {
            return false;
        };
        self.session.write(text).await
    }

    /// Confirms receipt of a chunked update up to `offset` bytes so the daemon
    /// can advance its send window.
    pub(crate) async fn write_ack(&self, id: &str, offset: usize) -> bool {
        let Ok(text) = serde_json::to_string(&SyncFrame::UpdateAck {
            id: id.to_string(),
            offset,
        }) else {
            return false;
        };
        self.session.write(text).await
    }

    /// Decodes a `vv` string from a `Ready` frame.
    pub(crate) fn decode_vv(text: &str) -> Option<loro::VersionVector> {
        decode_vv(text)
    }

    /// The agent's stream, opened as a resume of a large update this reader is
    /// in the middle of: `resume_at` names that update and the byte it got to,
    /// so a link that dropped mid-snapshot asks for the rest instead of the
    /// whole of it again.
    ///
    /// The ask is read at every open, not once. The session re-opens this
    /// stream itself after every break, and each open names what this reader
    /// holds *then*: a snapshot finished since the last open names only its
    /// version, and the daemon sends the ops after it — the conversation
    /// never travels whole because a break happened to land inside it once.
    pub fn events_resumable(
        &self,
        agent_id: &str,
        server_vv: std::sync::Arc<std::sync::Mutex<Option<loro::VersionVector>>>,
        resume_at: impl Fn() -> Option<(String, usize)> + Send + Sync + 'static,
    ) -> SseStream<SyncFrame> {
        let agent_id = agent_id.to_string();
        self.session.live_duplex("agent-events", move || {
            let mut query = match server_vv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(encode_vv)
            {
                Some(vv) => format!("vv={vv}&chunks=1&ack=1"),
                None => "chunks=1&ack=1".to_string(),
            };
            if let Some((update, offset)) = resume_at() {
                query.push_str(&format!("&update={update}&offset={offset}"));
            }
            serde_json::json!({ "id": agent_id, "query": query }).to_string()
        })
    }

    /// Works from the copy this client holds, opening what it kept on disk
    /// or a fresh local copy when none is held yet.
    async fn ensure(&self, agent_id: &str) -> Result<(), ApiError> {
        if self.view_of(agent_id).is_some() || self.load_cached(agent_id).await.is_some() {
            return Ok(());
        }
        let empty = loro::LoroDoc::new()
            .export(loro::ExportMode::Snapshot)
            .unwrap_or_default();
        self.attach(agent_id, &empty).await
    }
}

/// A screen's history holding `records`, for a test that needs one without a
/// daemon: the document those records make is what a row is read from.
#[doc(hidden)]
pub fn history_of(records: &[prompts::Model]) -> Replica {
    let view = ride_std_conversation::Conversation::from_records(records).expect("a conversation");
    Replica::from_view(view).expect("a copy")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_std_conversation::wit::ride::std_protocol::types::Status;

    #[test]
    fn answering_and_compacting_stamp_differently() {
        let replica = history_of(&[]);
        replica
            .view()
            .set_state(&Status::Answering)
            .expect("answering");
        let answering = replica.live_stamp();
        replica
            .view()
            .set_state(&Status::Compacting)
            .expect("compacting");
        assert_ne!(answering, replica.live_stamp());
    }
}
