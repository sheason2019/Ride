//! One agent's prompts, both ends: its history a page at a time, a prompt to
//! it, and the stream of the agent: as it is, then what it does. The stream is
//! a client's one source of the agent's history and inbox. The dialing end
//! also holds both as a screen shows them, [`History`]: the same document and
//! ephemeral store as the daemon, read once per state. A row is `ride`'s own
//! record: the store, the server and the client read the same fields, so
//! there is no second copy of them to keep in step.

use crate::cache::Cache;
use crate::http::extract::{BodyJson, SentBy};
use crate::http::{ApiError, MAX_SOCKET_FRAME_BYTES, ServeError, Session, SseStream};
use crate::media::{MediaStat as AssetStat, stat as media_stat};
use axum::Json;
use axum::Router;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::{get, post, put};
use base64::Engine;
use chrono::{DateTime, Utc};
use futures::{SinkExt, Stream, StreamExt};
use reqwest::Method;
use ride_ai::{ContentBlock, ImageSource, Role, ToolResult};
use ride_runtime::ask::AskAnswer;
use ride_runtime::store::model::prompts;
use ride_runtime::{
    AgentRuntimeEvent, ControlAction, ConversationView, DraftText, InboxItem, LiveState, Prompt,
    Ride, RideError, ToolOutput,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

// ---- the shapes both ends exchange ----

/// What a stream says: that the document moved, and where it stands.
///
/// The document itself never travels here. A conversation is hundreds of
/// megabytes after enough turns, and a socket that carries it refuses the
/// frame long before the whole of it can be sent — so what goes on the
/// stream is the version alone, and the bytes take their own request, with
/// a length the client reads its progress against. A client that hears a
/// version it does not stand at pulls what it lacks; one that holds more
/// pushes what it has.
///
/// The live state is small and moves every token, so it stays here: a
/// screen redraws on it, and a round trip per token would be felt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Frame {
    /// The conversation moved: the version it stands at now.
    Vv { vv: String },
    /// The live state moved: the ephemeral store written whole, as base64.
    Live { update: String },
    /// The opening is over: where this document stands, so the client knows
    /// whether it lacks (it pulls) or holds beyond (it pushes). What follows
    /// is `vv` frames only.
    Ready { vv: String },
}

impl Frame {
    /// The frame as it travels: text, since every frame is JSON.
    pub fn text(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

/// The slot of the socket a conversation is taken whole on: its own, beside
/// the screen's, so an opening never takes the screen's socket away. A new
/// agent has no stream yet, and a document taken whole has a stream that
/// ended with it.
fn whole_slot(agent_id: &str) -> String {
    format!("{agent_id}#whole")
}

/// The path the document is pulled from: `vv` is what the client stands at,
/// encoded as the stream encodes it, and no `vv` asks for it whole.
pub fn doc_path(agent_id: &str, vv: Option<&str>) -> String {
    let base = format!("/api/agents/{agent_id}/doc");
    match vv {
        Some(vv) if !vv.is_empty() => {
            let held = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(vv.as_bytes());
            format!("{base}?vv={held}")
        }
        _ => base,
    }
}

/// Does what one queued action asks, once it has reached the daemon.
///
/// The action is the client's, and nothing is sent back: what it became is in
/// the document — the records a rewind left, the agent a fork made, the model
/// the agent now runs on — and the client reads that from the copy it holds.
/// Only a failure is said here, and only where a client can still be told:
/// the queue entry stays, and the next pass tries it again.
/// Whether `err` says the action can never do anything, however often it is
/// tried: the question it answers is not one a run waits on, so no pass can
/// land it. Kept, it would block everything behind it in the queue.
fn settles_nothing(err: &ServeError) -> bool {
    matches!(
        err,
        ServeError::Domain(RideError::UnknownQuestion { .. })
    )
}

async fn act(
    workspace: &Arc<Ride>,
    agent_id: &str,
    agent: &Arc<ride_runtime::AgentRuntime>,
    action: ride_runtime::ActionRequest,
    sender: Option<&ride_runtime::SenderInfo>,
) -> Result<(), ServeError> {
    match action {
        // A message and a control were taken in above, where each becomes the
        // thing it is; they never reach here.
        ride_runtime::ActionRequest::Message { .. } | ride_runtime::ActionRequest::Control(_) => {
            Ok(())
        }
        ride_runtime::ActionRequest::Interrupt => {
            agent.interrupt().await;
            Ok(())
        }
        ride_runtime::ActionRequest::Answer { question, answers } => {
            agent.answer_question(&question, answers).await?;
            Ok(())
        }
        ride_runtime::ActionRequest::SetModel { model } => {
            agent.set_model(&model).await?;
            Ok(())
        }
        ride_runtime::ActionRequest::SetEffort { effort } => {
            agent.set_effort(effort.as_deref()).await?;
            Ok(())
        }
        ride_runtime::ActionRequest::Slash { line } => {
            workspace
                .slash
                .run(workspace, agent_id, &line, sender.cloned())
                .await?;
            Ok(())
        }
    }
}

/// Takes a conversation's inbox in: each message waiting in the document is
/// queued with the agent under the entry's own id, and the entry is then
/// marked taken — it waits only for the take-in, whose write takes it out of
/// the document and carries the message to every side as the document moved.
/// The client that appended a message has shown it from the moment it landed
/// in its own copy; this is where that wait ends. A message that cannot
/// queue stays where it is, waiting for the next pass.
///
/// The mark is the whole of the guard against taking one message in twice:
/// an entry whose mark a rewind undid is a message the undo brought back, to
/// be taken in again — the run that answered it was undone with it.
/// The guards against one message being taken in twice are two, and each
/// owns one race:
///
/// - this sentinel keeps two passes of the same agent from running at once.
///   The pass is reached from several entries — every stream's frame that
///   carries an append, the daemon's own pass on every change and on its
///   timer — and no two of them are serialized against each other. A pass
///   that starts while another of the same agent is mid-walk would read the
///   same entries before the first marked them taken, and queue them twice.
///   A pass that arrives while another runs skips its round; the change or
///   the timer that follows brings it back.
/// - the taken mark, and the queue's own idempotence, keep one entry from
///   being queued twice across passes that do not overlap.
///
/// Why skip rather than wait: a waiting pass would hold a stream's frame on
/// a walk the timer owns, and the pass it waits for marks what it read — the
/// next round takes the rest.
static CONSUMING: std::sync::OnceLock<std::sync::Mutex<HashMap<String, ()>>> =
    std::sync::OnceLock::new();

/// Lets go of the agent a pass was walking when the pass ends, however it
/// ends — the guards sit on returns inside the walk.
struct Consuming(String);

impl Drop for Consuming {
    fn drop(&mut self) {
        if let Some(consuming) = CONSUMING.get() {
            let mut busy = consuming
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            busy.remove(&self.0);
        }
    }
}

/// Puts the agent's name in [`CONSUMING`] if no pass of theirs is walking
/// now, and tells whether it went in. The lock is held for the check alone:
/// the walk below runs with the sentinel set, not with the lock.
fn claim_consuming(agent_id: &str) -> bool {
    let consuming = CONSUMING.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let mut busy = consuming
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if busy.contains_key(agent_id) {
        return false;
    }
    busy.insert(agent_id.to_string(), ());
    true
}

async fn consume_inbox(
    workspace: &Arc<Ride>,
    agent_id: &str,
    agent: &Arc<ride_runtime::AgentRuntime>,
    sender: Option<&ride_runtime::SenderInfo>,
) {
    if !claim_consuming(agent_id) {
        return;
    }
    let _consumed = Consuming(agent_id.to_string());

    // What a stop left marked, with no queue to take it in, waits for a
    // take-in that will never come: a restart reads each inbox as it stands,
    // and what the stop left waiting is taken in then. The marks the queue
    // this agent holds stay on — their take-ins are the writes that take
    // them out, and releasing those would have them answered twice — the
    // rest go back to be sent, and the pass below takes them in afresh.
    let queued = agent.queued_ids().await;
    if let Err(err) = agent.history().inbox_release_orphans(&queued).await {
        eprintln!("warning: inbox marks of {agent_id} did not release: {err}");
    }
    // The queue is what a client writes: every send arrives here first, and
    // what the daemon takes in becomes what the thing itself is. A message
    // becomes an entry in the inbox, appended where the inbox ends so it keeps
    // the order its sender wrote it in; a control becomes what the agent does
    // about it. Both leave the queue as they land, so a pass that stops
    // halfway leaves the queue holding only what it has not read.
    let held: Vec<Uuid> = agent
        .history()
        .inbox_entries()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    for entry in agent.history().queue_entries() {
        let id = entry.id.to_string();
        match entry.action {
            ride_runtime::ActionRequest::Message { content } => {
                // A message the inbox already carries is one a pass before
                // this left behind: it needs no second copy.
                if !held.contains(&entry.id) {
                    let held = ride_runtime::InboxEntry {
                        id: entry.id,
                        content,
                        sent_at: entry.sent_at,
                        taken: None,
                    };
                    if let Err(err) = agent.history().inbox_append(&held).await {
                        eprintln!("warning: queued message {id} of {agent_id} did not land: {err}");
                        return;
                    }
                }
                let _ = agent.history().queue_take_out(&id).await;
            }
            ride_runtime::ActionRequest::Control(action) => {
                if let Err(err) = agent
                    .send_as(
                        ride_runtime::InboxItem::Control(action),
                        sender.cloned(),
                        entry.id,
                    )
                    .await
                {
                    eprintln!("warning: queued control {id} of {agent_id} did not queue: {err}");
                    return;
                }
                let _ = agent.history().queue_take_out(&id).await;
            }
            // Everything else the agent does about it, in the order it was
            // written: the queue keeps that order for everything a client
            // sends, so a turn and the action it carries arrive together.
            action => {
                if let Err(err) = act(workspace, agent_id, agent, action, sender).await {
                    // An action the queue can never do again is taken out, not
                    // kept: an answer naming a question no run waits on — a
                    // card a client still holds after the run that asked it
                    // ended — would otherwise be retried on every pass, and
                    // the queue would never move past it. What can still
                    // happen waits for the next pass, as it always has.
                    if settles_nothing(&err) {
                        eprintln!("warning: queued action {id} of {agent_id} is dropped: {err}");
                        let _ = agent.history().queue_take_out(&id).await;
                        continue;
                    }
                    eprintln!("warning: queued action {id} of {agent_id} did not run: {err}");
                    return;
                }
                let _ = agent.history().queue_take_out(&id).await;
            }
        }
    }
    // Every message the inbox holds now: the queue's own, the ones a client
    // wrote before the queue was the way in, and what a stop left waiting.
    for entry in agent.history().inbox_entries() {
        let id = entry.id.to_string();
        if entry.taken.is_some() {
            // Taken in already: the entry waits for the take-in whose write
            // removes it. Queuing it again would answer it twice.
            continue;
        }
        if !take_in(workspace, agent_id, agent, &entry, sender).await {
            return;
        }
        let _ = agent.history().inbox_mark_taken(&id, Utc::now()).await;
    }
}

/// Takes `entry` in: the message reaches the agent's own inbox under the id
/// the document holds it by, so the take-in and the entry tell of one
/// message. False when it could not be taken in, and the pass stops where it
/// stands — the entry stays in the document, and the next pass tries again.
async fn take_in(
    workspace: &Arc<Ride>,
    agent_id: &str,
    agent: &Arc<ride_runtime::AgentRuntime>,
    entry: &ride_runtime::InboxEntry,
    sender: Option<&ride_runtime::SenderInfo>,
) -> bool {
    let id = entry.id.to_string();
    if let Err(err) = check_images(&entry.content) {
        eprintln!("warning: inbox entry {id} of {agent_id} did not read: {err}");
        let _ = agent.history().inbox_remove(&id).await;
        return true;
    }
    let content = workspace
        .externalize_images(agent_id, entry.content.clone())
        .await;
    match agent
        .send_as(
            ride_runtime::InboxItem::Prompt(content),
            sender.cloned(),
            entry.id,
        )
        .await
    {
        Ok(_) => true,
        Err(err) => {
            eprintln!("warning: inbox entry {id} of {agent_id} did not queue: {err}");
            false
        }
    }
}

/// Keeps every open conversation's inbox moving, driven by the documents
/// themselves.
///
/// 为什么：消费不欠任何连接。一条消息等待被取走，从它进入文档起就是事实，
/// 与哪个屏幕正开着流无关：流断了、屏幕走了、一次没能排上的（agent 正忙、
/// 队列拒了），消费都要继续。所以每个打开的会话订阅自己的文档：客户端推
/// 上来一条，文档动了，订阅唤醒，就地试一遍。没有定时器，没有空转的扫描：
/// 文档不动，就没有事情要发生。
///
/// 冷 agent 不为订阅而打开：这里只走已打开的。
pub(crate) fn serve_inboxes(workspace: Arc<Ride>) {
    tokio::spawn(async move {
        let mut watching: HashMap<String, loro::Subscription> = HashMap::new();
        let mut changes = workspace.changes.subscribe();
        watch_open(&workspace, &mut watching).await;
        loop {
            match changes.recv().await {
                Ok(_) => watch_open(&workspace, &mut watching).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            }
        }
    });
}

/// Subscribes every opened agent that is not watched yet: a document that
/// moves — a client's push, an agent's write — wakes the pass that takes its
/// inbox in.
async fn watch_open(workspace: &Arc<Ride>, watching: &mut HashMap<String, loro::Subscription>) {
    for agent in workspace.opened().await {
        let id = agent.id().to_string();
        if watching.contains_key(&id) {
            continue;
        }
        // What the document already holds is taken in now: a message that
        // landed before this pass watched the agent — the daemon restarting
        // over a document a client wrote to, an agent opened with an inbox
        // its last run left — is not a wake a subscription can hear, since
        // its write is older than the subscription.
        consume_inbox(workspace, &id, &agent, None).await;
        let (wake, mut woken) = tokio::sync::mpsc::unbounded_channel::<()>();
        let subscription = agent.history().subscribe(move || {
            let _ = wake.send(());
        });
        watching.insert(id.clone(), subscription);
        let workspace = workspace.clone();
        tokio::spawn(async move {
            while woken.recv().await.is_some() {
                if let Ok(found) = workspace.runtime(&id).await {
                    consume_inbox(&workspace, &id, &found, None).await;
                }
            }
        });
    }
}

// ---- the serving end ----

/// How long a stream holds a conversation's writes before one frame carries
/// them: the first wake opens the window, the wakes a burst of writes sends
/// behind it wait it out, and one export closes it. A busy answer writes a
/// token at a time and would push a frame — an export, a serialization, a
/// send — for each; merged, the most it can push is one frame a window,
/// about sixty-two a second. The sixteen milliseconds are the disk side's
/// own `KEEP_NOW_WINDOW` (in the history's conversation): a write waits
/// there to share an fs write with its neighbours, so the frames a client
/// reads arrive no faster than the durable writes that carry them, and the
/// two windows close together. The merged frame loses nothing: updates are
/// exported since the last frame's version and Loro folds them, so what a
/// client lands on is what frame-by-frame would have left it, later and at
/// once.
const PUSH_WINDOW: std::time::Duration = std::time::Duration::from_millis(16);

/// How often a stream pings its reader: the same ten seconds the client's
/// own socket pings on. A thinking answer sends no frames — the model is
/// reading, not writing — and a reader that goes thirty seconds without one
/// gives the stream up as dead and opens another, so the quiet between
/// tokens would cut a long thought into a chain of openings. The ping
/// carries nothing but liveness, and the reader counts any frame, pong
/// included, as life.
const PING_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a reader may leave a ping unanswered before the socket is taken
/// for dead. A link that dies without a word looks like an open one: nothing
/// fails, the writes go nowhere, and a screen keeps a conversation that
/// stopped moving. Three beats is long enough for a slow phone to answer and
/// short enough that a screen waits less than a minute for the next stream.
const QUIET_AFTER: std::time::Duration = std::time::Duration::from_secs(30);

/// How long the taking of a new agent's conversation whole may wait for the
/// snapshot a stream opened without a version owes it. A start that hangs
/// here is a start whose daemon cannot speak 鈥?dead socket, absent daemon 鈥?
/// and holding the creation open forever serves nobody: past this the error
/// goes back up, and the caller rolls the fresh agent or save away.
const TAKE_WHOLE_WITHIN: std::time::Duration = std::time::Duration::from_secs(15);

/// A page of history and the sizes of the images its records name, so a
/// client reserves those images' boxes from the moment the records arrive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryPage {
    pub records: Vec<prompts::Model>,
    #[serde(default)]
    pub assets: HashMap<String, AssetStat>,
}

pub(crate) fn routes() -> Router<Arc<Ride>> {
    Router::new()
        .route("/api/agents/{id}/assets", post(asset_sizes))
        .route("/api/agents/{id}/socket", get(socket))
        .route("/api/agents/{id}/doc", get(download_doc))
        .route("/api/agents/{id}/doc", put(upload_doc))
}

/// What a client pulls: the document it lacks, as raw bytes.
///
/// A request of its own, not a frame on a socket: the bytes go out with a
/// length, so a phone shows how far along the conversation is, and no
/// ceiling turns a long one away. A `vv` in the query is what the client
/// stands at — the answer is what it lacks since then — and no `vv` is a
/// copy that kept nothing, answered whole.
async fn download_doc(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
    Query(query): Query<StreamQuery>,
) -> Result<Response, ServeError> {
    let agent = workspace.runtime(&id).await?;
    let history = agent.history();
    let held = held_version(&query.vv);
    // The version is read before the export: a write that lands while it
    // runs is in what the next ask carries, and the header the client keeps
    // names the document this answer leaves it standing at.
    let at = history.version().await?;
    let bytes = match held.as_deref() {
        Some(held) => {
            // A version this document never went through is no different to
            // one it never held: Loro names what it can give, which is
            // everything.
            let mut update = history.updates_since(held).await?;
            if update.is_empty() {
                update = history.snapshot().await?;
            }
            update
        }
        None => history.snapshot().await?,
    };
    let mut response = Response::new(axum::body::Body::from(bytes.clone()));
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/octet-stream"),
    );
    let mut length = axum::http::HeaderValue::from_str(&bytes.len().to_string())
        .map_err(|_| ServeError::InvalidRequest("a length that will not read".into()))?;
    length.set_sensitive(false);
    response
        .headers_mut()
        .insert(axum::http::header::CONTENT_LENGTH, length);
    if let Ok(vv) = axum::http::HeaderValue::from_str(&at) {
        response.headers_mut().insert(
            axum::http::HeaderName::from_static("x-ride-vv"),
            vv,
        );
    }
    Ok(response)
}

/// What a client pushes: the ops it wrote, which the daemon folds in.
///
/// The body is the Loro update, bare: no base64, no envelope. The daemon
/// answers the version the document stands at after taking it, so the
/// client knows where the two meet without asking again.
async fn upload_doc(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
    SentBy(sender): SentBy,
    body: axum::body::Bytes,
) -> Result<Json<VvReply>, ServeError> {
    if body.is_empty() {
        return Err(ServeError::InvalidRequest("an empty update".into()));
    }
    let agent = workspace.runtime(&id).await?;
    agent.history().apply_remote(&body).await?;
    // What the document now holds: a message now readable is taken in here,
    // as a write on the socket used to be.
    consume_inbox(&workspace, &id, &agent, Some(&sender)).await;
    Ok(Json(VvReply {
        vv: agent.history().version().await?,
    }))
}

/// The version a document stands at, as a client is told it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VvReply {
    pub vv: String,
}

/// The largest prompt body, attachments and all.
const MAX_CHAT_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Every `asset:<path>` a record names, in its text, its images and its tool
/// results.
pub(crate) fn media_paths(records: &[prompts::Model]) -> Vec<String> {
    let mut paths = HashSet::new();
    for record in records {
        if let Prompt::Provider(prompt) = &record.prompt {
            for block in &prompt.content {
                match block {
                    ContentBlock::Text { text } => collect_media_paths(text, &mut paths),
                    ContentBlock::Image { source } => collect_image_path(source, &mut paths),
                    ContentBlock::ToolResult(result) => {
                        for inner in &result.content {
                            match inner {
                                ContentBlock::Text { text } => {
                                    collect_media_paths(text, &mut paths)
                                }
                                ContentBlock::Image { source } => {
                                    collect_image_path(source, &mut paths)
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    paths.into_iter().collect()
}

/// The path an image's `asset:` reference names, for its size to be reserved.
fn collect_image_path(source: &ImageSource, paths: &mut HashSet<String>) {
    if let ImageSource::Url { url } = source
        && let Some(relative) = url.strip_prefix("asset:")
    {
        paths.insert(relative.trim_start_matches('/').to_string());
    }
}

fn collect_media_paths(text: &str, paths: &mut HashSet<String>) {
    let mut rest = text;
    while let Some(at) = rest.find("asset:") {
        let tail = &rest[at + "asset:".len()..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | '"' | '\'' | '>' | '<'))
            .unwrap_or(tail.len());
        if end > 0 && end <= 512 {
            paths.insert(tail[..end].trim_start_matches('/').to_string());
        }
        rest = &tail[end..];
    }
}

/// The sizes of the images the page names, read once per file.
async fn page_assets(
    workspace: &Arc<Ride>,
    context: &str,
    records: &[prompts::Model],
) -> HashMap<String, AssetStat> {
    let paths = media_paths(records);
    if paths.is_empty() {
        return HashMap::new();
    }
    let mut set = tokio::task::JoinSet::new();
    for path in paths {
        let workspace = workspace.clone();
        let context = context.to_string();
        set.spawn(async move {
            let stat = media_stat(&workspace, &context, &path).await;
            (path, stat)
        });
    }
    let mut assets = HashMap::new();
    while let Some(joined) = set.join_next().await {
        if let Ok((path, Some(stat))) = joined {
            assets.insert(path, stat);
        }
    }
    assets
}

/// An agent's whole conversation as a Loro document, base64: what a client
/// that holds no copy reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetsRequest {
    pub ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetsReply {
    pub assets: HashMap<String, AssetStat>,
}

/// `bytes` as a JSON string.
fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The frames a socket of the second protocol carries whole — a
/// conversation's move and the live state's, the two a busy answer sends a
/// The sizes of the images the records `ids` name, for a client that reads
/// the records from its own copy of the conversation.
async fn asset_sizes(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
    BodyJson(request): BodyJson<AssetsRequest>,
) -> Result<Json<AssetsReply>, ServeError> {
    let records = workspace
        .runtime(&id)
        .await?
        .history()
        .records_by_ids(&request.ids)
        .await?;
    let assets = page_assets(&workspace, &id, &records).await;
    Ok(Json(AssetsReply { assets }))
}

/// A prompt to the agent, from the machine whose token came with it. It is
/// queued before this answers.

/// What a stream opening asks for: the version the client holds, its JSON in
/// url-safe base64, when it holds one. Without one the client holds nothing
/// and is sent the document whole.
#[derive(Debug, Deserialize)]
struct StreamQuery {
    vv: Option<String>,
}

/// The version a stream opened with, as the document takes it.
///
/// Not checked against what this document went through: `export(updates)` from
/// a version this document never stood at is no error — Loro gives what it
/// has, which for an unknown version is the whole history. So there is one
/// path, from nothing at all to everything, and no branch that reads a
/// version and decides to resend.
fn held_version(query: &Option<String>) -> Option<String> {
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(query.as_deref()?)
        .ok()?;
    String::from_utf8(raw).ok()
}

/// One conversation over one socket, both directions.
///
/// The opening: the live state whole, then what the client's version lacks,
/// then `ready` with the version this document stands at. From there both
/// ends do the same thing — subscribe to their own document, and send what it
/// wrote. What the other end wrote arrives as an import, and an import is not
/// sent back: that one test is the whole of what keeps a write from orbiting.
async fn socket(
    State(workspace): State<Arc<Ride>>,
    Path(id): Path<String>,
    Query(query): Query<StreamQuery>,
    SentBy(sender): SentBy,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ServeError> {
    // The agent is named here, not opened: opening one cold takes as long
    // as its conversation is big, and the handshake answers before that.
    // What the opening would have said of an agent that is not there is
    // read here instead, without opening anything.
    workspace.agent_record(&id).await?;
    let held = held_version(&query.vv);
    Ok(upgrade
        .max_message_size(MAX_SOCKET_FRAME_BYTES)
        .max_frame_size(MAX_SOCKET_FRAME_BYTES)
        .on_upgrade(move |socket| async move {
            let Ok(agent) = workspace.runtime(&id).await else {
                eprintln!("warning: stream of {id} did not open");
                return;
            };
            let live = agent.live();
            let history = agent.history();
            let (mut out, mut input) = socket.split();
            // What the client lacks, then the word that says the opening is
            // over. The live state goes first: a screen draws what the agent
            // is doing before it has the history to draw it against.
            put_commands(&live, &workspace.slash.list());
            let Ok(opening) = opening_frames(&history, &live, held.as_deref()).await else {
                eprintln!("warning: stream of {id} did not open");
                return;
            };
            for frame in opening {
                let Ok(text) = frame.text() else { continue };
                if out.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
            // What the client wrote while no stream of theirs was open, and
            // what an earlier run of this daemon left waiting: the document
            // holds it, and the pass that takes conversations in reads it.
            consume_inbox(&workspace, &id, &agent, Some(&sender)).await;
            // Both sides now send what they wrote. A write lands here as a
            // wake; the window gathers the burst a streamed answer is, so one
            // token is not one socket write, and `wrote` is read once for the
            // lot.
            let (touched, mut writes) = tokio::sync::mpsc::unbounded_channel::<()>();
            let watched = history.subscribe_local(move || {
                let _ = touched.send(());
            });
            let mut sent = history.version().await.unwrap_or_default();
            let (live_touched, mut live_changed) = tokio::sync::mpsc::unbounded_channel::<()>();
            let live_watch = live.subscribe_local_updates(Box::new(move |_| {
                let _ = live_touched.send(());
                true
            }));
            let mut beat = tokio::time::interval(PING_EVERY);
            beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // A long thought sends no frame for a while, and a link a proxy
            // has forgotten about looks as open as one that works. The beat
            // is the protocol's own Ping: it carries nothing, and the pong
            // that comes back is what says the link is still there.
            let mut heard = std::time::Instant::now();
            loop {
                tokio::select! {
                    _ = beat.tick() => {
                        if reader_gone(heard.elapsed())
                            || out.send(Message::Ping(Vec::new().into())).await.is_err()
                        {
                            break;
                        }
                    }
                    frame = input.next() => {
                        let Some(Ok(message)) = frame else { break };
                        // Anything that crossed is life, whatever it said.
                        heard = std::time::Instant::now();
                        let Message::Text(_text) = message else { continue };
                        // The document is written by its own request now, so
                        // nothing on this socket carries it: what a client
                        // sends here is read and dropped, and the write it
                        // made has already been folded in by the upload.
                        continue;
                    }
                    Some(()) = writes.recv() => {
                        // The burst a streamed answer arrives in gathers for
                        // one window, then goes as one frame.
                        tokio::time::sleep(PUSH_WINDOW).await;
                        // The bytes and the version they stand at are read
                        // together: a write that lands after this export
                        // belongs to the next frame, and naming a version read
                        // later would step over it.
                        // What goes is where the document stands, not what
                        // it holds: a client that stands behind pulls the
                        // difference by its own request, and one that
                        // streamed a burst does not push a copy of it back
                        // through a socket that was never built for one.
                        let Ok(at) = history.version().await else {
                            break;
                        };
                        if at == sent {
                            continue;
                        }
                        sent = at.clone();
                        let frame = Frame::Vv { vv: at.clone() };
                        let Ok(text) = frame.text() else { continue };
                        if out.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(()) = live_changed.recv() => {
                        let frame = Frame::Live { update: encode(&live.encode_all()) };
                        let Ok(text) = frame.text() else { continue };
                        if out.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            drop(watched);
            drop(live_watch);
            let _ = out.close().await;
        }))
}

/// What a stream opens with: the live state whole, what the client's version
/// lacks, and the version this document stands at.
///
/// The document goes whole when the client named no version — its first
/// opening, or one that kept nothing. A version this document never stood at
/// is no different to `export(updates)`: it answers with everything it has, so
/// nothing here reads a version to decide whether to resend.
async fn opening_frames(
    history: &ride_runtime::History,
    live: &loro::awareness::EphemeralStore,
    _held: Option<&str>,
) -> Result<Vec<Frame>, ride_runtime::RideError> {
    let vv = history.version().await?;
    // The document does not travel here: the client pulls what it lacks by
    // its own request, with a length it reads progress against. What the
    // stream opens with is the small half — the live state, which a screen
    // draws before it has the history — and where the document stands.
    Ok(vec![
        Frame::Live {
            update: encode(&live.encode_all()),
        },
        Frame::Ready { vv },
    ])
}

/// Whether a reader has left a ping unanswered long enough to be a link that
/// died without a word: the socket looks open, nothing fails, and the stream
/// goes on writing into it. The window is where the beat's interval is, so a
/// reader that answers any one of them is alive.
fn reader_gone(silent: std::time::Duration) -> bool {
    silent >= QUIET_AFTER
}

/// An attached image must be base64 that decodes, under a MIME type.
fn check_images(content: &[ContentBlock]) -> Result<(), ServeError> {
    for (i, block) in content.iter().enumerate() {
        let ContentBlock::Image {
            source: ImageSource::Base64 { media_type, data },
        } = block
        else {
            continue;
        };
        let media_type = media_type.trim();
        if media_type.is_empty() || !media_type.contains('/') {
            return Err(ServeError::InvalidRequest(format!(
                "block #{i}: media_type must be a non-empty MIME type, got {media_type:?}"
            )));
        }
        if data.is_empty() {
            return Err(ServeError::InvalidRequest(format!(
                "block #{i}: empty base64 data"
            )));
        }
        base64::engine::general_purpose::STANDARD
            .decode(data.as_bytes())
            .map_err(|e| ServeError::InvalidRequest(format!("block #{i}: invalid base64 ({e})")))?;
    }
    Ok(())
}

/// One agent's conversation as the daemon has it, as this process holds it:
/// the same Loro document, kept up to date by the history the daemon sends,
/// and read for the rows a screen shows.
#[derive(Debug)]
struct Replica {
    view: ConversationView,
    /// Every record id the conversation held, oldest first, as the document
    /// last left it.
    order: Vec<Uuid>,
    /// The rows a screen lists: the same ids, but for the tool results, which
    /// a screen shows inside the card of their call.
    rows: Vec<Uuid>,
    /// The answer being written, as far as its open block went at the last
    /// update: what tells an append of text from a row that moved.
    draft: Option<DraftText>,
    /// The tool results each record's calls returned, by the record they
    /// answer: a row is read with them, so a card is drawn with its output in
    /// the frame the row first appears.
    results: HashMap<Uuid, Vec<Uuid>>,
    /// What the agent is doing right now, as the daemon's ephemeral store
    /// has it.
    live: loro::awareness::EphemeralStore,
    /// The version the daemon last named: what this copy is known to share
    /// with it, and so what a stream opening declares. This client's own
    /// writes are not in it until the daemon has heard of them.
    told: String,
}

/// What one update left of the answer being written.
#[derive(Debug, Clone, Default)]
pub struct Writing {
    /// The open block as it now stands; none when nothing is being written.
    pub text: Option<DraftText>,
    /// The row whole, when what moved is not text appended to the block the
    /// screen was sent.
    pub row: Option<prompts::Model>,
}

/// The listing, the rows a screen lists and the results each record's calls
/// returned, as the document holds them.
///
/// None of it is worked out from the records: `order` is the rows, and each
/// call's own list says which results it answered. Asking every record what it
/// was — which is what this used to do — cost a second on a conversation of
/// seven thousand, and it was asked on every open.
fn index_of(view: &ConversationView) -> (Vec<Uuid>, Vec<Uuid>, HashMap<Uuid, Vec<Uuid>>) {
    (view.ids(), view.rows(), view.results())
}

/// Whether `now` only added text to what `held` said.
fn extends(held: &DraftText, now: &DraftText) -> bool {
    held.id == now.id
        && held.kind == now.kind
        && held.signature == now.signature
        && now.text.starts_with(&held.text)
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
    async fn open(snapshot: Vec<u8>) -> Result<Self, ApiError> {
        Self::off_thread(move || Self::from_view(ConversationView::open(&snapshot)?)).await
    }

    /// The conversation `snapshot` holds, with the updates applied after it:
    /// what this client kept of it.
    async fn replay(snapshot: Vec<u8>, updates: Vec<Vec<u8>>) -> Result<Self, ApiError> {
        Self::off_thread(move || {
            let view = ConversationView::open(&snapshot)?;
            for update in &updates {
                view.apply(update)?;
            }
            Self::from_view(view)
        })
        .await
    }

    /// `read` run on a thread of its own, its failure settled the way a
    /// document's is.
    async fn off_thread(
        read: impl FnOnce() -> Result<Self, RideError> + Send + 'static,
    ) -> Result<Self, ApiError> {
        tokio::task::spawn_blocking(read)
            .await
            .map_err(|err| ApiError::Other(format!("the conversation could not be read: {err}")))?
            .map_err(settle)
    }

    /// The document itself, cheap to hold: a copy of it is what the cache
    /// writes, and the write happens away from every other reader of this
    /// copy. Exporting the whole of a long conversation is the better part of
    /// a second, and holding the replicas' lock for it would stop the stream
    /// that keeps it current — and every row a screen reads — for as long as
    /// the disk took.
    fn document(&self) -> ConversationView {
        self.view.clone()
    }

    fn from_view(view: ConversationView) -> Result<Self, RideError> {
        let (order, rows, results) = index_of(&view);
        // Opened from a snapshot the daemon sent: what this copy holds is
        // what the daemon stood at, until a frame says otherwise.
        let told = view.version();
        Ok(Self {
            draft: view.draft_text(),
            view,
            order,
            rows,
            results,
            live: loro::awareness::EphemeralStore::new(i64::MAX / 2),
            told,
        })
    }

    /// Applies the history the daemon sent: the listing follows the document,
    /// and what the answer being written came to is read from the one block
    /// that moved rather than from the record it belongs to. `show` names the
    /// bodies that joined, for a stream to hold; a catch-up holds none. The
    /// `vv` is the version the daemon says the history leaves it at: the one
    /// a stream opening names from here on, this copy's own writes being
    /// ahead of it.
    fn apply(
        &mut self,
        update: &[u8],
    ) -> Result<(Vec<Uuid>, Vec<prompts::Model>, Writing), ApiError> {
        self.view.apply(update).map_err(settle)?;
        let held = self.order.len();
        let listed = self.view.order_len();
        // What the listing held, it still holds where it stood, and may have
        // grown at its end. The place is asked for on its own: unfolding the
        // whole listing to compare one id cost the stream its window.
        let kept = listed >= held
            && (held == 0 || self.view.id_at(held - 1) == self.order.last().copied());
        if !kept {
            // The conversation lost rows 鈥?a rewind, or a fork written over
            // it: the listing is the document's again.
            let (order, rows, results) = index_of(&self.view);
            self.order = order;
            self.rows = rows;
            self.results = results;
            let text = self.view.draft_text();
            let row = text.as_ref().and_then(|text| self.view.record(text.id));
            self.draft = text.clone();
            return Ok((self.rows.clone(), Vec::new(), Writing { text, row }));
        }
        let appended = self.view.order_from(held);
        self.order.extend(appended.iter().copied());
        let records = self.view.lookup(&appended);
        let rows: Vec<Uuid> = records
            .iter()
            .filter(|record| !is_tool_result(record))
            .map(|record| record.id)
            .collect();
        for record in records.iter().filter(|record| is_tool_result(record)) {
            if let Some(parent) = record.parent_id {
                self.results.entry(parent).or_default().push(record.id);
            }
        }
        self.rows.extend(rows);
        let bodies = records;
        let writing = self.writing();
        Ok((self.rows.clone(), bodies, writing))
    }

    /// What the answer being written came to since the last update.
    fn writing(&mut self) -> Writing {
        let now = self.view.draft_text();
        let writing = match (&self.draft, &now) {
            (None, None) => Writing::default(),
            (held, Some(text)) if held.as_ref().is_none_or(|held| !extends(held, text)) => {
                Writing {
                    row: self.view.record(text.id),
                    text: Some(text.clone()),
                }
            }
            (_, text) => Writing {
                text: text.clone(),
                row: None,
            },
        };
        self.draft = now;
        writing
    }

    /// What the document holds, as the version vector the daemon's updates
    /// go on from: the daemon's own version, not the one this copy stands at
    /// 鈥?its writes are its own, and no stream declares them.
    fn vv(&self) -> String {
        self.view.version()
    }

    /// The version the daemon last named, which is what this copy is known to
    /// share with it: the one a stream opening declares.
    fn told(&self) -> String {
        self.told.clone()
    }

    /// Whether the copy holds the version `vv` the stream said the update
    /// leaves it at, or more.
    fn holds(&self, vv: &str) -> bool {
        self.view.holds(vv)
    }

    /// At most `limit` records, oldest first: those just before `before`, or
    /// the last ones without it.
    fn page(&self, before: Option<Uuid>, limit: u32) -> Result<Vec<prompts::Model>, ApiError> {
        self.view.page(before, limit).ok_or_else(|| {
            before.map_or_else(
                || ApiError::Other("the conversation is gone".into()),
                |record| ApiError::Other(format!("the conversation has no `{record}`")),
            )
        })
    }

    /// One page of the save's log, newest first, from the copy held.
    fn logs(&self, filter: &ride_runtime::LogFilter) -> ride_runtime::LogPage {
        ride_runtime::log_page(self.view.logs(), filter)
    }

    /// A character card from the copy held.
    fn character(&self, id: &str) -> Option<ride_runtime::store::model::characters::Model> {
        self.view
            .characters()
            .into_iter()
            .find(|card| card.id == id)
    }
}

/// Writes the commands a client offers into the store the agent's live state
/// is kept in.
/// Writes the commands a client offers into the store the agent's live state
/// is kept in.
fn put_commands<T: serde::Serialize>(store: &loro::awareness::EphemeralStore, commands: &T) {
    if let Ok(value) = serde_json::to_value(commands) {
        store.set(ride_runtime::COMMANDS, loro::LoroValue::from(value));
    }
}

fn is_tool_result(record: &prompts::Model) -> bool {
    matches!(
        &record.prompt,
        Prompt::Provider(ride_ai::Prompt {
            role: Role::ToolResult,
            ..
        })
    )
}

/// The line a message waiting in the document's inbox reads as: the same
/// words an inbox item does, its images as `[image]`.
fn doc_inbox_line(entry: &ride_runtime::InboxEntry) -> crate::view::InboxLine {
    let text = entry
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            ContentBlock::Image { .. } => Some("[image]"),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    crate::view::InboxLine {
        kind: "prompt".into(),
        action: None,
        text,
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
        content: &[ride_ai::ContentBlock],
    ) -> Vec<ride_ai::ContentBlock> {
        let mut kept = content.to_vec();
        for block in &mut kept {
            if let ride_ai::ContentBlock::Image { source } = block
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
        source: &ride_ai::ImageSource,
    ) -> Option<ride_ai::ImageSource> {
        let ride_ai::ImageSource::Base64 { data, .. } = source else {
            return None;
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data.as_bytes())
            .ok()?;
        let relative = ride_runtime::content_path(&bytes);
        let route = crate::media::route(agent_id, &relative);
        self.session
            .post_bytes::<crate::media::Kept>(&route, bytes)
            .await
            .ok()?;
        Some(ride_ai::ImageSource::Url {
            url: format!("asset:{relative}"),
        })
    }
}

fn settle(err: RideError) -> ApiError {
    ApiError::Other(err.to_string())
}

fn decode(text: &str) -> Result<Vec<u8>, ApiError> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|err| ApiError::Other(format!("conversation: {err}")))
}

/// `update` as the log it joins holds it: base64 and a newline, so no byte
/// of it can pass for the end of a line and a write cut short is a line that
/// does not decode.
/// Writes what [`Prompts::keep_update`] names, away from the stream that
/// made it: the copy in memory is what moved, and the snapshot on disk
/// follows at most [`KEEP_WINDOW`] behind — the document whole, rewritten,
/// never a log replayed. What the window still holds when the client dies is
/// lost: the snapshot is a cache of what the daemon holds, and the next
/// stream rebuilds it.
/// How long a moved copy waits for the snapshot that carries it: frames that
/// arrive together — a burst of follow-ups — share one rewrite.
const KEEP_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);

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

async fn keep_updates(
    cache: Cache,
    replicas: Arc<std::sync::Mutex<HashMap<String, Replica>>>,
    mut inbox: tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    // The agents whose copy the disk's snapshot stands behind, and when
    // their window closes.
    let mut due: HashMap<String, std::time::Instant> = HashMap::new();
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
                    due.entry(agent).or_insert(now + window);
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
                    // A conversation of tens of megabytes is exported off the
                    // runtime: the export blocks, and a blocked worker is a
                    // stream that stops carrying frames until it returns.
                    let writing = std::time::Instant::now();
                    let exported = tokio::task::spawn_blocking(move || document.snapshot()).await;
                    let Ok(Ok(snapshot)) = exported else {
                        continue;
                    };
                    let _ = cache.write(&cache.snapshot(&agent), &snapshot).await;
                    let _ = tokio::fs::remove_file(cache.updates(&agent)).await;
                    // The next window is at least as long as this write took:
                    // one that costs a second cannot be repeated every second
                    // without spending the stream's whole budget on the cache.
                    windows.insert(agent, keep_window(writing.elapsed()));
                }
            }
        }
    }
}

/// Sleeps until `until`; never settles for None, which the select that calls
/// this disables anyway.
async fn maybe_sleep(until: Option<std::time::Instant>) {
    match until {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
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
    /// The conversation moved: `listing` when the rows a screen lists are not
    /// the ones it held — a row joined, a rewind took rows out — and the
    /// `rows` whose bodies moved, oldest first, so a screen reads those and
    /// leaves the rest where they are. An empty `rows` with no `listing` is
    /// the answer being written and nothing beside it.
    Moved { listing: bool, rows: Vec<Uuid> },
    /// The live state beside the rows moved: what the agent is doing, the
    /// inbox, the questions and the running calls. What it comes to is read
    /// from the store that holds it, where the screen asks for it.
    Live,
    /// How the copy stands against the version the daemon named: whether it
    /// holds that version, which version that is, and whether the stream
    /// saying so is open. The document travels as one update now, so there
    /// is no part-way to show.
    Sync {
        synced: bool,
        version: String,
        online: bool,
    },
}

/// The live half of a screen: what the agent is doing, as the ephemeral
/// store has it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LiveData {
    /// The inbox as a screen lists it: without the prompts an idle agent is
    /// already taking in.
    pub inbox: Vec<crate::view::InboxLine>,
    /// The question the agent waits on, when one does.
    pub waiting: Option<String>,
    /// Whether a run is in flight.
    pub busy: bool,
    /// Whether the conversation has a row already: a Story's stage.
    pub started: bool,
    /// The slash catalog a screen offers, as one menu.
    pub menu: crate::commands::Menu,
    /// What a row drawing the running calls depends on: a screen reads that
    /// row again when this moves.
    pub calls_revision: String,
    /// Results the running tools already returned, before their turn is
    /// recorded.
    #[serde(skip)]
    pub returned: Vec<ToolResult>,
    /// When the tools now running began, by call id.
    #[serde(skip)]
    pub tool_started: BTreeMap<String, DateTime<Utc>>,
    /// What the running tools print, by call id.
    #[serde(skip)]
    pub tool_output: BTreeMap<String, ToolOutput>,
    /// The work this agent handed off and has not seen end.
    pub tasks: Vec<ride_runtime::DelegateTask>,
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
    /// What this client already read of each conversation: what a stream
    /// opening starts from, and what an away daemon still leaves readable.
    cache: Cache,
    /// Held behind a std lock: a stream opening reads the version here while
    /// building its request, which is no place to wait.
    replicas: Arc<std::sync::Mutex<HashMap<String, Replica>>>,
    /// What this client appended and the daemon may not have heard of, by
    /// agent: the entry's id and the history the append wrote, so a send the
    /// connection dropped travels with the next one. What left here goes
    /// when the daemon says the document moved.
    unsent: Arc<std::sync::Mutex<HashMap<String, HashMap<Uuid, Vec<u8>>>>>,
    /// Where `keep_update` hands an update over: started when the first one
    /// arrives — an async context, where the writer's task can spawn — and
    /// shared by every copy of this `Prompts`.
    disk: Arc<std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<String>>>,
    /// What each kept media file came to — its bytes, its pixels, its type —
    /// by the owner and the path it was kept under. A row asks for this as it
    /// draws, and reading it means opening the file; the same picture is drawn
    /// by every frame of a scroll, so it is read once.
    media: Arc<std::sync::Mutex<HashMap<(String, String), Option<KeptMedia>>>>,
}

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
            unsent: Arc::default(),
            disk: Arc::default(),
            media: Arc::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Replica>> {
        self.replicas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The session this client reaches the daemon through: needed by a pull
    /// or a push of the document, which are requests of their own.
    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    /// The update a pull's bytes carry: the daemon answers the bare bytes,
    /// and the apply below reads them as base64, as a frame's payload always
    /// was.
    pub fn update_of(bytes: &[u8]) -> String {
        encode(bytes)
    }

    /// The version this client holds of `agent_id`: what a stream opening
    /// declares, so the daemon answers only what is missing.
    pub fn version(&self, agent_id: &str) -> Option<String> {
        self.lock().get(agent_id).map(Replica::vv)
    }

    /// The version the daemon last said it stood at, which is the one a
    /// stream opening declares.
    ///
    /// Not what this copy holds: a message this client wrote is in the copy
    /// and not yet in the daemon's document, so a version naming it is one the
    /// daemon never stood at — `export(updates)` from it answers nothing, and
    /// every message would reopen the stream to be told the whole document.
    /// A version the daemon named is one it can answer from.
    pub fn told_version(&self, agent_id: &str) -> Option<String> {
        self.lock().get(agent_id).map(Replica::told)
    }

    /// Whether the copy holds the version `vv` a stream said it stands at,
    /// or more.
    pub fn holds(&self, agent_id: &str, vv: &str) -> bool {
        self.lock()
            .get(agent_id)
            .is_some_and(|replica| replica.holds(vv))
    }

    /// Takes the version the daemon says it stands at: what the next stream
    /// opening declares, and what tells this copy whether it holds more than
    /// the daemon does.
    pub fn name_version(&self, agent_id: &str, vv: &str) {
        if let Some(replica) = self.lock().get_mut(agent_id) {
            replica.told = vv.to_string();
        }
    }

    /// What this copy holds beyond the version `vv` — the daemon's own, said
    /// by the frame that closes a stream's opening: handed back, the two
    /// converge where this copy stands. None is a copy with nothing beyond to
    /// give.
    pub fn ahead_update(&self, agent_id: &str, vv: &str) -> Option<Vec<u8>> {
        let replicas = self.lock();
        let replica = replicas.get(agent_id)?;
        replica
            .view
            .updates_since(vv)
            .ok()
            .filter(|u| !u.is_empty())
    }

    /// Opens the copy this client kept of `agent_id`, unless one is held, and
    /// answers what it lists: what a screen opens on before the stream says
    /// anything, and what an away daemon still leaves readable.
    pub async fn load_cached(&self, agent_id: &str) -> Option<(Vec<Uuid>, Option<DraftText>)> {
        if let Some(held) = self.held_rows(agent_id) {
            return Some(held);
        }
        let replica = self.open_cached(agent_id).await?;
        let held = (replica.rows.clone(), replica.view.draft_text());
        self.lock().insert(agent_id.to_string(), replica);
        Some(held)
    }

    /// Takes `conversation` 鈥?the document whole, base64 鈥?as what this
    /// client holds of `agent_id`, and keeps it as the copy's base: what a
    /// stream that could not join the version held answered.
    pub async fn attach(
        &self,
        agent_id: &str,
        conversation: &str,
    ) -> Result<(Vec<Uuid>, Option<DraftText>), ApiError> {
        let snapshot = decode(conversation)?;
        let replica = Replica::open(snapshot.clone()).await?;
        let held = (replica.rows.clone(), replica.view.draft_text());
        self.lock().insert(agent_id.to_string(), replica);
        self.keep_base(agent_id, &snapshot).await;
        Ok(held)
    }

    /// What the copy holds, once a stream opened with a version this client
    /// sent: there is one, or the stream would have answered the document.
    pub fn attach_held(&self, agent_id: &str) -> Result<(Vec<Uuid>, Option<DraftText>), ApiError> {
        self.held(agent_id)
    }

    /// Takes the conversation of an agent this client has never read 鈥?one
    /// just created, whose first command must ride a copy of it 鈥?from its
    /// stream: asked with no version, it answers the document whole, and ends
    /// once that has arrived.
    pub async fn attach_new(&self, agent_id: &str) -> Result<(), ApiError> {
        // The wait runs within [`TAKE_WHOLE_WITHIN`]: a stream that owes a
        // snapshot and never tells one is dropped, socket and all, rather
        // than followed forever.
        let taken = match tokio::time::timeout(TAKE_WHOLE_WITHIN, self.take_whole(agent_id)).await {
            Ok(taken) => taken,
            Err(_) => Err(ApiError::Other(format!(
                "the agent's conversation did not arrive within {}s",
                TAKE_WHOLE_WITHIN.as_secs()
            ))),
        };
        // The socket the document whole rode is done with: none is left open
        // behind it.
        self.session.close_socket(&whole_slot(agent_id));
        taken
    }

    /// The agent's conversation whole, pulled by its own request.
    ///
    /// Not a frame on the stream: the bytes come with a length, so a client
    /// reads its progress against it, and a conversation too big for a
    /// socket frame is no longer too big to open.
    async fn take_whole(&self, agent_id: &str) -> Result<(), ApiError> {
        if self.held_rows(agent_id).is_some() {
            return Ok(());
        }
        let bytes = self.session.bytes(&doc_path(agent_id, None)).await?;
        self.attach(agent_id, &encode(&bytes)).await.map(|_| ())
    }

    /// What this client already holds of the agent's conversation, when it
    /// holds one: what a screen opens on before the stream answers.
    pub(crate) fn held_rows(&self, agent_id: &str) -> Option<(Vec<Uuid>, Option<DraftText>)> {
        let replicas = self.lock();
        let replica = replicas.get(agent_id)?;
        Some((replica.rows.clone(), replica.view.draft_text()))
    }

    /// What the copy now holds.
    fn held(&self, agent_id: &str) -> Result<(Vec<Uuid>, Option<DraftText>), ApiError> {
        let replicas = self.lock();
        let replica = replicas
            .get(agent_id)
            .ok_or_else(|| ApiError::Other("the conversation is gone".into()))?;
        Ok((replica.rows.clone(), replica.view.draft_text()))
    }

    /// The conversation this client kept: what a stream opening starts from
    /// without asking the daemon.
    async fn open_cached(&self, agent_id: &str) -> Option<Replica> {
        let snapshot = self.cache.read(&self.cache.snapshot(agent_id)).await?;
        let updates = self.cache.updates_since(agent_id).await;
        if updates.is_empty() {
            return Replica::open(snapshot).await.ok();
        }
        // A log an earlier keeping left beside the snapshot: replayed once,
        // here, and folded away — the cache is one file from here on.
        let replica = Replica::replay(snapshot, updates).await.ok()?;
        let folded = replica.document().snapshot().ok()?;
        self.keep_base(agent_id, &folded).await;
        Some(replica)
    }

    /// Keeps `snapshot` as what this conversation starts from, and drops the
    /// updates it already holds.
    async fn keep_base(&self, agent_id: &str, snapshot: &[u8]) {
        let _ = self
            .cache
            .write(&self.cache.snapshot(agent_id), snapshot)
            .await;
        let _ = tokio::fs::remove_file(self.cache.updates(agent_id)).await;
    }

    /// Notes that the copy moved, without waiting on the file it goes to:
    /// the writer behind `disk` rewrites the snapshot the copy stands as,
    /// at most one rewrite a window. A client that dies loses what the
    /// window held — the copy was a cache, and the next stream rebuilds it
    /// from the daemon.
    fn keep_update(&self, agent_id: &str) {
        let writer = self.disk.get_or_init(|| {
            let (writer, inbox) = tokio::sync::mpsc::unbounded_channel();
            tokio::spawn(keep_updates(
                self.cache.clone(),
                Arc::clone(&self.replicas),
                inbox,
            ));
            writer
        });
        let _ = writer.send(agent_id.to_string());
    }

    /// Applies the history the stream carried: the rows the conversation now
    /// lists, the bodies that joined it, and the answer being written. The
    /// flag says whether the copy landed on the version the stream said the
    /// update leaves it at, or past it; a copy that did not opens the stream
    /// again.
    pub async fn apply_update(
        &self,
        agent_id: &str,
        update: &str,
    ) -> Result<(Vec<Uuid>, Vec<prompts::Model>, Writing), ApiError> {
        let update = decode(update)?;
        // A copy this client does not hold yet is opened from the update
        // itself: the first frame a conversation sent whole is the document,
        // and there is nothing it could be applied to otherwise.
        if !self.lock().contains_key(agent_id) {
            self.attach(agent_id, &encode(&update)).await?;
        }
        let (rows, bodies, writing) = {
            let mut replicas = self.lock();
            let replica = replicas
                .get_mut(agent_id)
                .ok_or_else(|| ApiError::Other("the conversation was not read".into()))?;
            replica.apply(&update)?
        };
        self.keep_update(agent_id);
        Ok((rows, bodies, writing))
    }

    /// The row the answer being written belongs to, whole: what a screen that
    /// holds none of it needs.
    pub fn draft_row(&self, agent_id: &str) -> Option<prompts::Model> {
        let replicas = self.lock();
        let replica = replicas.get(agent_id)?;
        let text = replica.view.draft_text()?;
        replica.view.record(text.id)
    }

    /// Replaces the live state with the daemon's, whole: what a stream
    /// opening carries.
    pub async fn apply_live_snapshot(
        &self,
        agent_id: &str,
        ephemeral: &str,
    ) -> Result<LiveState, ApiError> {
        let update = decode(ephemeral)?;
        let mut replicas = self.lock();
        let replica = replicas
            .get_mut(agent_id)
            .ok_or_else(|| ApiError::Other("the conversation is gone".into()))?;
        // A fresh store: what the daemon no longer holds 鈥?an answer that
        // ended while the stream was closed 鈥?must not survive here.
        let live = loro::awareness::EphemeralStore::new(i64::MAX / 2);
        live.apply(&update)
            .map_err(|err| ApiError::Other(format!("live state: {err}")))?;
        replica.live = live;
        Ok(LiveState::read(&replica.live))
    }

    /// Applies the live state the stream carried, as it now stands.
    pub async fn apply_live(&self, agent_id: &str, update: &str) -> Result<LiveState, ApiError> {
        let update = decode(update)?;
        let mut replicas = self.lock();
        let replica = replicas
            .get_mut(agent_id)
            .ok_or_else(|| ApiError::Other("the conversation is gone".into()))?;
        replica
            .live
            .apply(&update)
            .map_err(|err| ApiError::Other(format!("live state: {err}")))?;
        Ok(LiveState::read(&replica.live))
    }

    /// At most `limit` records of the agent's history, oldest first: those
    /// just before `before`, or the last ones without it. A page shorter than
    /// `limit` reaches the start.
    pub async fn history(
        &self,
        agent_id: &str,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<HistoryPage, ApiError> {
        self.ensure(agent_id).await?;
        let records = {
            let replicas = self.lock();
            let replica = replicas
                .get(agent_id)
                .ok_or_else(|| ApiError::Other("the conversation is gone".into()))?;
            replica.page(before, limit)?
        };
        let assets = self.assets(agent_id, &records).await?;
        Ok(HistoryPage { records, assets })
    }

    /// One page of the save's log, newest first, read from this client's copy.
    pub async fn logs(
        &self,
        narrator_id: &str,
        filter: &ride_runtime::LogFilter,
    ) -> Result<ride_runtime::LogPage, ApiError> {
        self.ensure(narrator_id).await?;
        let replicas = self.lock();
        let replica = replicas
            .get(narrator_id)
            .ok_or_else(|| ApiError::Other("the conversation is gone".into()))?;
        Ok(replica.logs(filter))
    }

    /// The character card `character` of the save, from this client's copy.
    pub async fn character(
        &self,
        narrator_id: &str,
        character: &str,
    ) -> Result<ride_runtime::store::model::characters::Model, ApiError> {
        self.ensure(narrator_id).await?;
        let replicas = self.lock();
        let replica = replicas
            .get(narrator_id)
            .ok_or_else(|| ApiError::Other("the conversation is gone".into()))?;
        replica
            .character(character)
            .ok_or_else(|| ApiError::Other(format!("unknown character `{character}`")))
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
            ride_runtime::media_type(&head[..read])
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

    /// The body of `id` as this client's copy holds it right now, with the
    /// results its calls returned: no stream, no disk, nothing to wait for.
    /// A row is drawn from this on its first frame, so it enters the list at
    /// the height it will keep, its cards complete.
    ///
    /// Read by its own map, not by filtering the conversation: a screen asks
    /// this once per row, and the whole conversation is not the answer.
    pub(crate) fn record_held(&self, agent_id: &str, id: Uuid) -> Option<Vec<prompts::Model>> {
        let replicas = self.lock();
        let replica = replicas.get(agent_id)?;
        let record = replica.view.record(id)?;
        let mut held = vec![record];
        for result in replica.results.get(&id).into_iter().flatten() {
            if let Some(result) = replica.view.record(*result) {
                held.push(result);
            }
        }
        Some(held)
    }

    /// Row `index` of `agent`'s conversation, shaped for a screen, from the
    /// records this client holds and the live state beside them.
    pub fn row_view(
        &self,
        history: &History,
        agent: &str,
        index: usize,
        open: &[u32],
        avatars: &HashMap<String, String>,
    ) -> Option<crate::view::ChatRow> {
        let id = *history.ids().get(index)?;
        let records = self.record_held(agent, id)?;
        let (record, _) = records.split_first()?;
        // A row reads the live state beside it, not a copy of it: this runs
        // once per row drawn, on the screen's own thread, and building the
        // state whole would clone every tool's output for every row.
        let answers = crate::view::answers(
            crate::view::record_results(&records),
            history.returned_borrowed().values(),
        );
        let running = history.running();
        let paths = media_paths(&records);
        let mut sizes = self.held_stats(agent, &paths);
        // What the daemon reported is there even before this client keeps the
        // file, and each side may know what the other does not: the fields
        // merge, one at a time.
        for (path, stat) in history.assets() {
            let held = sizes.entry(path.clone()).or_insert(*stat);
            held.width = held.width.or(stat.width);
            held.height = held.height.or(stat.height);
            held.bytes = held.bytes.or(stat.bytes);
        }
        let kinds = self.held_kinds(agent, &paths);
        Some(crate::view::row(
            record,
            &answers,
            index,
            history.ids().len(),
            open,
            &running,
            &sizes,
            &kinds,
            avatars,
        ))
    }

    /// Sends the message to the conversation: one command, the daemon
    /// appends it to the inbox and takes it in — the message shows in the
    /// chat stream as the conversation's own event says it did, and the
    /// inbox a screen lists is what the daemon holds, never a local guess.
    pub async fn chat(
        &self,
        agent_id: &str,
        content: &[ride_ai::ContentBlock],
    ) -> Result<(), ApiError> {
        self.ensure(agent_id).await?;
        // The pictures a message carries are kept as files here, and the
        // document names them. Bytes in the document are bytes every side
        // syncs, re-reads and re-writes for as long as the conversation is
        // kept; a reference is one line, and the file behind it is written
        // once because its name is its hash.
        let content = self.keep_images(agent_id, content).await;
        // The message is the document's, and it joins the queue every send
        // joins: what a client writes and the daemon reads. The daemon takes
        // it in from its own copy — the message becomes an entry in the
        // conversation's inbox, and the agent reads it from there — so there
        // is nothing to ask and nothing to wait for, and so nothing that can
        // go unanswered.
        let entry = ride_runtime::QueuedAction {
            id: Uuid::new_v4(),
            action: ride_runtime::ActionRequest::Message { content },
            sent_at: chrono::Utc::now(),
        };
        let update = {
            let replicas = self.lock();
            let replica = replicas
                .get(agent_id)
                .ok_or_else(|| ApiError::Other("the conversation was not read".into()))?;
            replica.view.queue_append(&entry).map_err(settle)?
        };
        self.send_doc_update(agent_id, entry.id, update);
        Ok(())
    }

    /// Takes a write of this client's making to the conversation, and hands
    /// it over: now if the socket takes it, with the next send if it does
    /// not. Either way the write stands in this copy, and what a screen
    /// shows of it does not wait.
    pub(crate) fn send_doc_update(&self, agent_id: &str, id: Uuid, update: Vec<u8>) {
        self.remember_unsent(agent_id, id, &update);
        let prompts = self.clone();
        let agent_id = agent_id.to_string();
        tokio::spawn(async move {
            prompts.flush_unsent(&agent_id).await;
        });
    }

    /// Hands over what this client has written and no daemon has confirmed
    /// hearing: each write on the agent's command socket, waiting for it to
    /// open as a first send does, until the wait runs out. What is still
    /// here when it does waits for the next flush 鈥?the stream's next
    /// opening brings one.
    async fn flush_unsent(&self, agent_id: &str) {
        let batch: Vec<(Uuid, Vec<u8>)> = {
            let unsent = self.unsent();
            match unsent.get(agent_id) {
                Some(held) if !held.is_empty() => {
                    held.iter().map(|(id, u)| (*id, u.clone())).collect()
                }
                _ => return,
            }
        };
        // The document takes its own request now: one upload carries every
        // write this client holds, so a burst a streamed answer makes is one
        // push and not one per token. A push that fails leaves them all
        // waiting — the next flush tries again.
        //
        // The updates are merged as Loro merges them, not laid side by side:
        // an update is a checksummed body, and two put end to end decode as
        // one corrupt body — the daemon refuses the whole of it, and every
        // write in the batch is lost with it.
        // Each write goes up as it is: an update is a checksummed body, and
        // the daemon's `apply_remote` takes one at a time. Folding them here
        // would need a scratch document whose own peer id would then travel
        // with the ops, and the daemon would read them as a stranger's — so
        // the batch goes one body after another, and the last answer names
        // where the document stands.
        let path = doc_path(agent_id, None);
        for (id, update) in batch {
            match self.session.put_bytes::<VvReply>(&path, update).await {
                Ok(reply) => {
                    self.forget_unsent(agent_id, &id);
                    // What the daemon stands at now: the version the next
                    // stream opening declares, and the one a later pull is
                    // measured against. Left unnamed, every later version
                    // would be read as the daemon holding more than it does.
                    self.name_version(agent_id, &reply.vv);
                }
                Err(err) => {
                    eprintln!("warning: a push did not go: {err}");
                    return;
                }
            }
        }
    }

    /// The unsent writes, behind their lock.
    fn unsent(&self) -> std::sync::MutexGuard<'_, HashMap<String, HashMap<Uuid, Vec<u8>>>> {
        self.unsent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn remember_unsent(&self, agent_id: &str, id: Uuid, update: &[u8]) {
        self.unsent()
            .entry(agent_id.to_string())
            .or_default()
            .insert(id, update.to_vec());
    }

    fn forget_unsent(&self, agent_id: &str, id: &Uuid) {
        if let Some(held) = self.unsent().get_mut(agent_id) {
            held.remove(id);
        }
    }

    /// Writes one frame over the agent's command socket, when it is there to
    /// take it: the socket may still be opening, and the caller retries.
    fn write_frame(&self, slot: &str, frame: &Frame) -> Result<(), ApiError> {
        Ok(self.session.write(slot, frame.text()?)?)
    }

    /// The messages waiting in the conversation, as a screen lists them,
    /// oldest first: what no daemon has taken in yet.
    ///
    /// Two lists hold one: the queue a client writes, which carries a message
    /// until the daemon has read it, and the inbox the daemon writes, which
    /// carries it from then until the take-in that removes it. A message is
    /// named by one id in both, so the moment it is in both shows it once.
    pub fn inbox_lines(&self, agent_id: &str) -> Vec<crate::view::InboxLine> {
        let replicas = self.lock();
        let Some(replica) = replicas.get(agent_id) else {
            return Vec::new();
        };
        let held = replica.view.inbox();
        let mut lines = Vec::new();
        for action in replica.view.queue() {
            if let ride_runtime::ActionRequest::Message { content } = action.action {
                lines.push(doc_inbox_line(&ride_runtime::InboxEntry {
                    id: action.id,
                    content,
                    sent_at: action.sent_at,
                    taken: None,
                }));
            }
        }
        lines.extend(held.iter().map(doc_inbox_line));
        lines
    }

    /// Puts `action` in the conversation's queue, where the daemon reads it:
    /// the one way anything a client asks for reaches the agent. Nothing is
    /// asked back — what became of it is a fact of the document, and a client
    /// reads that from the copy it holds once the document has moved.
    async fn enqueue(
        &self,
        agent_id: &str,
        action: ride_runtime::ActionRequest,
    ) -> Result<Uuid, ApiError> {
        self.ensure(agent_id).await?;
        let entry = ride_runtime::QueuedAction {
            id: Uuid::new_v4(),
            action,
            sent_at: chrono::Utc::now(),
        };
        let update = {
            let replicas = self.lock();
            let replica = replicas
                .get(agent_id)
                .ok_or_else(|| ApiError::Other("the conversation was not read".into()))?;
            replica.view.queue_append(&entry).map_err(settle)?
        };
        self.send_doc_update(agent_id, entry.id, update);
        Ok(entry.id)
    }

    /// Picks the model `agent_id` runs on from now on.
    pub async fn set_model(&self, agent_id: &str, model: &str) -> Result<(), ApiError> {
        self.enqueue(
            agent_id,
            ride_runtime::ActionRequest::SetModel {
                model: model.to_string(),
            },
        )
        .await?;
        Ok(())
    }

    /// Picks `agent_id`'s thinking effort; none is the model's own default.
    pub async fn set_effort(&self, agent_id: &str, effort: Option<&str>) -> Result<(), ApiError> {
        self.enqueue(
            agent_id,
            ride_runtime::ActionRequest::SetEffort {
                effort: effort.map(str::to_string),
            },
        )
        .await?;
        Ok(())
    }

    /// Runs the slash command `line` names.
    pub async fn slash(&self, agent_id: &str, line: &str) -> Result<(), ApiError> {
        self.enqueue(
            agent_id,
            ride_runtime::ActionRequest::Slash {
                line: line.to_string(),
            },
        )
        .await?;
        Ok(())
    }

    /// Stops the agent's run once it has closed. Whether a run was in flight
    /// is what the live state said, and says again.
    pub async fn interrupt(&self, agent_id: &str) -> Result<(), ApiError> {
        self.enqueue(agent_id, ride_runtime::ActionRequest::Interrupt)
            .await?;
        Ok(())
    }

    /// A control to the agent, put in the queue this client holds.
    pub async fn control(&self, agent_id: &str, action: ControlAction) -> Result<(), ApiError> {
        self.enqueue(agent_id, ride_runtime::ActionRequest::Control(action))
            .await?;
        Ok(())
    }

    /// Takes back the newest message the daemon has not read yet, answering
    /// what it took: none once there is nothing to take.
    ///
    /// The message waits in one of two lists of the document, and both are
    /// this client's to read: the queue, from the send that wrote it to the
    /// moment the daemon read it, and the inbox, from that moment until the
    /// take-in that gives it to the agent. The queue goes first, for what the
    /// daemon has not read is what it has not acted on. What was taken leaves
    /// the document by this client's own write, and the words are the entry's
    /// — nothing is asked of any side.
    pub async fn withdraw(&self, agent_id: &str) -> Result<Option<InboxItem>, ApiError> {
        self.ensure(agent_id).await?;
        let (content, update) = {
            let replicas = self.lock();
            let replica = replicas
                .get(agent_id)
                .ok_or_else(|| ApiError::Other("the conversation was not read".into()))?;
            match replica.view.queue_take().map_err(settle)? {
                Some((entry, update)) => {
                    let content = match entry.action {
                        ride_runtime::ActionRequest::Message { content } => content,
                        _ => Vec::new(),
                    };
                    (content, update)
                }
                None => {
                    // Nothing in the queue: what the daemon did read waits in
                    // the inbox until the take-in that removes it.
                    match replica.view.inbox_take().map_err(settle)? {
                        Some((entry, update)) => (entry.content, update),
                        None => return Ok(None),
                    }
                }
            }
        };
        // The removal travels the way the append came.
        self.send_doc_update(agent_id, Uuid::new_v4(), update);
        Ok(Some(InboxItem::Prompt(content)))
    }

    /// Answers the question `question_id` `agent_id` waits on; an empty list
    /// skips it.
    pub async fn answer(
        &self,
        agent_id: &str,
        question_id: &str,
        answers: &[AskAnswer],
    ) -> Result<(), ApiError> {
        self.enqueue(
            agent_id,
            ride_runtime::ActionRequest::Answer {
                question: question_id.to_string(),
                answers: answers.to_vec(),
            },
        )
        .await?;
        Ok(())
    }

    /// The agent's document and its live state, and what moves in either.
    /// Every opening declares the version of this client's copy, so the
    /// daemon answers what is missing and nothing else.
    pub fn events(&self, agent_id: &str) -> SseStream<Frame> {
        self.stream(agent_id, agent_id)
    }

    /// The same stream, over a socket of its own: what taking a conversation
    /// whole reads. The screen's socket is never taken for it, so an opening
    /// never ends the stream the screen watches.
    fn listen(&self, agent_id: &str) -> SseStream<Frame> {
        self.stream(agent_id, &whole_slot(agent_id))
    }

    /// The agent's stream at `slot`.
    fn stream(&self, agent_id: &str, slot: &str) -> SseStream<Frame> {
        let path = format!("/api/agents/{agent_id}/socket");
        let prompts = self.clone();
        let agent_id = agent_id.to_string();
        self.session
            .live_socket(slot, move || match prompts.told_version(&agent_id) {
                Some(vv) => {
                    let vv = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(vv.as_bytes());
                    format!("{path}?vv={vv}")
                }
                None => path.clone(),
            })
    }

    /// Works from the copy this client holds, opening what it kept on disk
    /// when none is held: a page read never asks the daemon for the
    /// conversation.
    async fn ensure(&self, agent_id: &str) -> Result<(), ApiError> {
        if self.held_rows(agent_id).is_some() {
            return Ok(());
        }
        self.load_cached(agent_id)
            .await
            .map(|_| ())
            .ok_or_else(|| ApiError::Other("the conversation has not been read yet".into()))
    }

    /// The sizes of the images the page's records name, if it names any.
    async fn assets(
        &self,
        agent_id: &str,
        records: &[prompts::Model],
    ) -> Result<HashMap<String, AssetStat>, ApiError> {
        if media_paths(records).is_empty() {
            return Ok(HashMap::new());
        }
        let ids: Vec<Uuid> = records.iter().map(|record| record.id).collect();
        let reply: AssetsReply = self
            .session
            .send(
                Method::POST,
                &format!("/api/agents/{agent_id}/assets"),
                &AssetsRequest { ids },
            )
            .await?;
        Ok(reply.assets)
    }
}

/// What a screen shows of one agent: the rows it holds, the live state
/// beside them, and the sizes of the images they name. The daemon's document
/// and its ephemeral store are the only inputs: a screen folds neither
/// events nor deltas.
#[derive(Debug, Default)]
pub struct History {
    /// Oldest first: the window of bodies the screen holds.
    records: Vec<prompts::Model>,
    /// Every row of the conversation, oldest first, but for the tool results.
    ids: Vec<Uuid>,
    /// What the agent is doing right now.
    live: LiveState,
    /// The conversation document's inbox, oldest first, as this client's
    /// copy holds it: what sends appended, and what a take-in has yet to
    /// take out. The document is the inbox's single carrier — one list, one
    /// truth — so what a screen lists is these lines, and nothing beside
    /// them.
    pending: Vec<crate::view::InboxLine>,
    /// The answer being written, as far as its open block goes.
    draft: Option<DraftText>,
    /// What the daemon said about each media path, from the pages read so far.
    assets: HashMap<String, AssetStat>,
    /// Records come before the first one held.
    has_older: bool,
    /// Older records were asked for and have not come.
    loading_older: bool,
    /// The newest page still has to be read.
    needs_latest: bool,
    /// Which snapshot the held state belongs to. A page read for an older
    /// one no longer joins.
    generation: u64,
}

impl History {
    /// Records asked for at once, at the end of the history or before it.
    pub const PAGE: u32 = 100;

    /// Oldest first. The last may be being written.
    pub fn records(&self) -> &[prompts::Model] {
        &self.records
    }

    /// Every row of the chain, oldest first, but for the tool results: a
    /// client shows those inside the card of their call.
    pub fn ids(&self) -> &[Uuid] {
        &self.ids
    }

    /// The rows a screen draws, oldest first: each held record that is a
    /// row, with its place among the conversation's rows and how many rows
    /// there are. A window whose chain has not arrived stands as its own
    /// chain.
    pub fn rows(&self) -> Vec<(&prompts::Model, usize, usize)> {
        let positions: std::collections::HashMap<Uuid, usize> = if self.ids.is_empty() {
            self.records
                .iter()
                .filter(|record| !is_tool_result(record))
                .enumerate()
                .map(|(index, record)| (record.id, index))
                .collect()
        } else {
            self.ids
                .iter()
                .enumerate()
                .map(|(index, id)| (*id, index))
                .collect()
        };
        let total = positions.len();
        self.records
            .iter()
            .filter_map(|record| {
                positions
                    .get(&record.id)
                    .map(|&index| (record, index, total))
            })
            .collect()
    }

    /// What the running tools print, by call id.
    pub fn streamed(&self) -> &BTreeMap<String, ToolOutput> {
        &self.live.tool_output
    }

    /// What the daemon said about each media path, from the pages read so far.
    pub fn assets(&self) -> &HashMap<String, AssetStat> {
        &self.assets
    }

    pub fn merge_assets(&mut self, assets: HashMap<String, AssetStat>) {
        self.assets.extend(assets);
    }

    /// The inbox as a view shows it: the document holds it, oldest first,
    /// each message one line from its append to the take-in that removes it.
    pub fn inbox(&self) -> Vec<crate::view::InboxLine> {
        self.pending.clone()
    }

    /// The messages the conversation document's inbox holds, as they read
    /// now: what a send appended, and what a take-in has yet to take out.
    pub fn set_pending(&mut self, pending: Vec<crate::view::InboxLine>) {
        self.pending = pending;
    }

    /// Which snapshot the held state belongs to.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The agent as a stream opening shows it: its rows and its live state.
    pub fn attach(&mut self, ids: Vec<Uuid>, live: LiveState) {
        self.has_older = !ids.is_empty();
        self.loading_older = false;
        self.needs_latest = true;
        self.generation = self.generation.wrapping_add(1);
        self.records.clear();
        self.draft = None;
        self.ids = ids;
        self.pending = Vec::new();
        self.live = live;
    }

    /// The rows the conversation now lists.
    pub fn set_ids(&mut self, ids: Vec<Uuid>) {
        self.ids = ids;
    }

    /// The live state the store now holds.
    pub fn set_live(&mut self, live: LiveState) {
        self.live = live;
    }

    /// The answer being written, as the document now has it; `None` once it
    /// is a record like any other.
    pub fn set_draft(&mut self, writing: Option<Writing>) {
        let ended = self.draft.is_some()
            && writing
                .as_ref()
                .is_none_or(|writing| writing.text.is_none());
        if let Some(row) = writing.as_ref().and_then(|writing| writing.row.as_ref()) {
            self.merge(vec![row.clone()]);
        }
        self.draft = writing.and_then(|writing| writing.text);
        if ended {
            // The answer as it ended is the record's, which no update
            // carries: the newest page is read for it.
            self.needs_latest = true;
        }
    }

    /// Holds `page`'s records and the sizes of their images: what a page
    /// read brings, older or newer.
    pub fn absorb(&mut self, page: Vec<prompts::Model>, assets: HashMap<String, AssetStat>) {
        self.merge_assets(assets);
        if page.is_empty() {
            self.needs_latest = false;
            self.has_older = false;
            return;
        }
        self.has_older = page.len() >= Self::PAGE as usize;
        self.merge(page);
        self.needs_latest = false;
    }

    /// Takes the rows the stream appended as bodies.
    pub fn append(&mut self, records: Vec<prompts::Model>) {
        self.merge(records);
    }

    /// The answer being written, as the document has it.
    pub fn draft(&self) -> Option<&DraftText> {
        self.draft.as_ref()
    }

    /// A cheap stamp of the live state: everything that would make
    /// [`Self::live_data`] differ, written small. Counting and joining what
    /// it holds keeps a streamed token — which moves no part of it — from
    /// building the state whole on every event.
    pub fn live_stamp(&self) -> String {
        use std::fmt::Write as _;
        let mut stamp = String::new();
        let _ = write!(
            stamp,
            "{}|{}|{}|{}|",
            self.inbox().len(),
            self.ids.len(),
            self.live.status.is_busy(),
            self.live.waiting.is_some()
        );
        let _ = write!(stamp, "{}|", self.live.commands.len());
        let _ = write!(
            stamp,
            "{}|",
            crate::view::calls_revision(
                &self.live.returned,
                &self.live.tool_started,
                &self.live.tool_output,
            )
        );
        let _ = write!(stamp, "{}|{}|", self.live.tasks.len(), self.inbox().len());
        stamp
    }

    /// What a row draws of the live state beside it, borrowed rather than
    /// built: a screen asks this once per row it draws, and building the state
    /// whole — cloning the inbox, every tool's output and every task — costs
    /// the whole screen's worth for each one of them.
    pub fn running(&self) -> crate::view::Running<'_> {
        crate::view::Running {
            started: &self.live.tool_started,
            output: &self.live.tool_output,
            waiting: self.live.waiting.is_some(),
        }
    }

    /// What the running tools already returned, before their turn is
    /// recorded: borrowed, for the same reason as [`Self::running`].
    pub fn returned_borrowed(&self) -> &BTreeMap<String, ToolResult> {
        &self.live.returned
    }

    /// Whether the run waits on a question now.
    pub fn waiting_now(&self) -> bool {
        self.live.waiting.is_some()
    }

    /// The live state beside the rows, as the ephemeral store has it.
    pub fn live_data(&self) -> LiveData {
        LiveData {
            inbox: self.inbox(),
            waiting: self.live.waiting.clone(),
            busy: self.live.status.is_busy(),
            started: !self.ids.is_empty(),
            menu: crate::commands::Menu::new(self.live.commands.clone()),
            calls_revision: crate::view::calls_revision(
                &self.live.returned,
                &self.live.tool_started,
                &self.live.tool_output,
            ),
            returned: self.live.returned.values().cloned().collect(),
            tool_started: self.live.tool_started.clone(),
            tool_output: self.live.tool_output.clone(),
            tasks: self.live.tasks.clone(),
        }
    }

    /// Whether the newest page still has to be read for the records to show:
    /// taken once, so one read is made.
    pub fn take_latest_request(&mut self) -> Option<u64> {
        if !std::mem::take(&mut self.needs_latest) {
            return None;
        }
        Some(self.generation)
    }

    /// The record older records are wanted before. Asked once until they
    /// come or are abandoned.
    pub fn take_older_request(&mut self) -> Option<Uuid> {
        if !self.has_older || self.loading_older {
            return None;
        }
        let first = self.records.first()?.id;
        self.loading_older = true;
        Some(first)
    }

    /// Records from before `before`. A page that no longer joins what is held
    /// is dropped.
    pub fn prepend_older(&mut self, before: Uuid, page: Vec<prompts::Model>) {
        self.loading_older = false;
        if self.records.first().map(|record| &record.id) != Some(&before) {
            return;
        }
        self.has_older = page.len() == Self::PAGE as usize;
        self.merge(page);
    }

    /// The older page could not be read; it may be asked for again.
    pub fn abandon_older(&mut self) {
        self.loading_older = false;
    }

    /// Records kept while the history is shown at its end. Older ones are
    /// asked for again when scrolled back to.
    pub fn keep_last(&mut self, n: usize) {
        if self.records.len() > n {
            self.records.drain(..self.records.len() - n);
            self.has_older = true;
        }
    }

    /// Each tool call's result held, by the call's id: the recorded ones, and
    /// those a running batch has returned but not yet recorded. A call and
    /// its result are two records; a client shows them as one.
    pub fn tool_results(&self) -> HashMap<&str, &ToolResult> {
        let mut results: HashMap<&str, &ToolResult> = self
            .records
            .iter()
            .filter_map(|record| match &record.prompt {
                Prompt::Provider(ride_ai::Prompt {
                    role: Role::ToolResult,
                    content,
                }) => Some(content),
                _ => None,
            })
            .flatten()
            .filter_map(|block| match block {
                ContentBlock::ToolResult(result) => Some((result.tool_use_id.as_str(), result)),
                _ => None,
            })
            .collect();
        for (call, result) in &self.live.returned {
            results.entry(call.as_str()).or_insert(result);
        }
        results
    }

    /// Merges `page` in by id: a record replaces the one of its id, and the
    /// window stays newest last.
    fn merge(&mut self, page: Vec<prompts::Model>) {
        if page.is_empty() {
            return;
        }
        let mut held: BTreeMap<Uuid, prompts::Model> = self
            .records
            .drain(..)
            .map(|record| (record.id, record))
            .collect();
        for record in page {
            held.insert(record.id, record);
        }
        let mut records: Vec<prompts::Model> = held.into_values().collect();
        records.sort_by_key(|record| (record.created_at, record.id));
        self.records = records;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::sse::{Event, Sse};
    use ride_agent::Status;
    use ride_ai::{ContentBlock, Role};
    use ride_runtime::Prompt;
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Records a client keeps while the conversation is shown at its end.
    const KEEP_WINDOW: usize = 300;

    /// An answer naming a question no run waits on can never land: kept, it
    /// would be tried on every pass and hold the queue behind it still. What
    /// can still happen waits for the next pass, as it always has.
    #[test]
    fn an_answer_to_a_question_nobody_waits_on_is_settled_by_being_dropped() {
        let unknowable = ServeError::Domain(RideError::UnknownQuestion {
            id: "gone".into(),
        });
        assert!(settles_nothing(&unknowable));
        // Every other refusal is one the next pass may get past.
        let closed = ServeError::Domain(RideError::Closed);
        assert!(!settles_nothing(&closed));
        let never = ServeError::InvalidRequest("a request no handler reads".into());
        assert!(!settles_nothing(&never));
    }

    /// A reader that stopped answering pings is a link that died without a
    /// word: the socket is still open, the writes still succeed, and nothing
    /// says the conversation stopped moving. It is given up once a whole
    /// window of beats has gone unanswered.
    #[test]
    fn a_reader_that_answers_no_ping_is_given_up_after_a_window() {
        use std::time::Duration;
        assert!(!reader_gone(Duration::from_secs(0)));
        assert!(!reader_gone(PING_EVERY), "one beat unanswered is alive");
        assert!(
            !reader_gone(QUIET_AFTER - Duration::from_secs(1)),
            "just inside the window is still alive"
        );
        assert!(reader_gone(QUIET_AFTER), "a whole window silent is gone");
        assert!(reader_gone(QUIET_AFTER * 3), "and it stays gone");
    }

    fn uid(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn record(n: u128, role: Role, body: &str) -> prompts::Model {
        prompts::Model {
            id: uid(n),
            parent_id: None,
            created_at: chrono::DateTime::<Utc>::from_timestamp_millis(n as i64).unwrap(),
            sender: None,
            prompt: Prompt::Provider(ride_ai::Prompt::new(
                role,
                vec![ContentBlock::Text { text: body.into() }],
            )),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: Default::default(),
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn draft(n: u128, kind: &str, text: &str) -> DraftText {
        DraftText {
            id: uid(n),
            kind: kind.to_string(),
            signature: None,
            text: text.to_string(),
        }
    }

    /// What a streamed token costs the copy.
    ///
    /// The window is kept whole and merged by id, so the record being written
    /// replaces its held self and the rest is moved, not copied — the cost is
    /// a map over the window, and the window is what bounds it. Measured so a
    /// change that made it per-record work would be caught here rather than
    /// felt as a slow frame.
    #[test]
    fn a_streamed_token_rewrites_the_whole_window() {
        use std::time::Instant;
        let mut history = History::default();
        let body = "a streamed answer, one line of it, about this long. ".repeat(4);
        let window: Vec<prompts::Model> = (0..KEEP_WINDOW as u128)
            .map(|n| record(n, Role::Assistant, &body))
            .collect();
        history.append(window);
        // The record being written: it is held, and every token replaces it.
        let writing = record(KEEP_WINDOW as u128, Role::Assistant, &body);
        history.append(vec![writing.clone()]);

        let tokens = 200;
        let start = Instant::now();
        for _ in 0..tokens {
            history.append(vec![writing.clone()]);
        }
        let elapsed = start.elapsed();
        let each = elapsed / tokens;
        eprintln!(
            "merge: {tokens} tokens over {} records took {:?} ({:?} each)",
            history.records().len(),
            elapsed,
            each
        );
        assert_eq!(
            history.records().len(),
            KEEP_WINDOW + 1,
            "the window is what it was"
        );
        // A frame is 16ms and a screen can spare a small part of it for this.
        assert!(
            each < std::time::Duration::from_micros(500),
            "a token costs {each:?} of the 16ms a frame has"
        );
    }

    fn answers(history: &History) -> Vec<u128> {
        history
            .records()
            .iter()
            .map(|record| record.id.as_u128())
            .collect()
    }

    #[test]
    fn the_live_stamp_moves_whenever_the_live_state_does() {
        // Every part of the screen beside the rows is in the stamp: a part
        // that moved without it moving would be a part the screen is never
        // told about.
        let mut history = History::default();
        let settled = history.live_stamp();
        assert_eq!(settled, history.live_stamp(), "an idle stamp is stable");

        // Rows arriving make the conversation started: the listing is what
        // says so, not the bodies.
        history.absorb(vec![record(1, Role::User, "one")], Default::default());
        history.set_ids(vec![uid(1)]);
        assert_ne!(history.live_stamp(), settled, "a row arrived");

        // A call that started, which the screen draws beside the rows.
        let with_row = history.live_stamp();
        history.live.tool_started.insert(
            "c1".into(),
            chrono::DateTime::<Utc>::from_timestamp_millis(1).unwrap(),
        );
        assert_ne!(history.live_stamp(), with_row, "a call started");

        // What that call printed.
        let with_call = history.live_stamp();
        history.live.tool_output.insert(
            "c1".into(),
            ToolOutput {
                stdout: "hi".into(),
                stderr: String::new(),
            },
        );
        assert_ne!(history.live_stamp(), with_call, "a call printed");

        // The answer being written does not move it: it is the row's own.
        let with_output = history.live_stamp();
        history.set_draft(Some(Writing {
            text: Some(draft(1, "text", "partial")),
            row: None,
        }));
        assert_eq!(
            history.live_stamp(),
            with_output,
            "a streamed token is not news for the live state"
        );
    }

    #[test]
    fn a_page_is_absorbed_newest_last_and_once_per_id() {
        let mut history = History::default();
        history.absorb(vec![record(1, Role::User, "one")], Default::default());
        history.absorb(
            vec![
                record(2, Role::Assistant, "two"),
                record(1, Role::User, "one"),
            ],
            Default::default(),
        );
        assert_eq!(answers(&history), [1, 2]);
    }

    #[test]
    fn an_attach_replaces_the_rows_and_the_live_state() {
        let mut history = History::default();
        history.absorb(vec![record(1, Role::User, "one")], Default::default());
        let live = LiveState {
            status: Status::Answering,
            ..Default::default()
        };
        history.attach(vec![uid(7)], live);
        assert_eq!(history.ids(), [uid(7)]);
        assert!(history.records().is_empty(), "the page comes next");
        assert!(history.live_data().busy);
    }

    #[test]
    fn the_inbox_is_what_the_document_holds_and_nothing_beside() {
        let mut history = History::default();
        assert!(history.inbox().is_empty());
        // The document is the inbox's single carrier: the lines a screen
        // lists are the ones the copy holds, from the append to the take-in
        // that removes the entry — there is no second list beside them.
        let waiting = vec![
            crate::view::InboxLine {
                kind: "prompt".into(),
                action: None,
                text: "hello".into(),
            },
            crate::view::InboxLine {
                kind: "prompt".into(),
                action: None,
                text: "still to send".into(),
            },
        ];
        history.set_pending(waiting.clone());
        assert_eq!(history.inbox(), waiting);
        assert_eq!(history.live_data().inbox, history.inbox());
    }

    #[test]
    fn the_answer_being_written_is_held_as_far_as_its_open_block() {
        let mut history = History::default();
        history.absorb(vec![record(1, Role::User, "one")], Default::default());
        history.set_draft(Some(Writing {
            text: Some(draft(2, "text", "half")),
            row: None,
        }));
        let held = history.draft().expect("still writing");
        assert_eq!(held.id, uid(2));
        assert_eq!(held.text, "half");
        assert_eq!(
            answers(&history),
            [1],
            "the row comes as the window is read, not as the draft moves"
        );

        history.set_draft(None);
        assert_eq!(history.draft(), None);
    }

    #[test]
    fn text_appended_to_the_block_read_is_told_from_a_row_that_moved() {
        let held = draft(1, "text", "hel");
        assert!(extends(&held, &draft(1, "text", "hello")));
        // An empty append is no move at all.
        assert!(extends(&held, &draft(1, "text", "hel")));
        // Another row, another block, another thought, or text that did not
        // grow, is the row whole.
        assert!(!extends(&held, &draft(2, "text", "hello")));
        assert!(!extends(&held, &draft(1, "thinking", "hello")));
        assert!(!extends(
            &draft(1, "text", "hello"),
            &draft(1, "text", "hel")
        ));
    }

    #[test]
    fn an_older_page_joins_only_where_it_ends() {
        let mut history = History::default();
        history.absorb(vec![record(5, Role::User, "five")], Default::default());
        history.prepend_older(
            uid(5),
            vec![
                record(3, Role::User, "three"),
                record(4, Role::User, "four"),
            ],
        );
        assert_eq!(answers(&history), [3, 4, 5]);
        history.prepend_older(uid(4), vec![record(9, Role::User, "nine")]);
        assert_eq!(
            answers(&history),
            [3, 4, 5],
            "a page that does not join is dropped"
        );
    }

    #[test]
    fn a_screen_carries_the_live_state_as_it_is() {
        let mut history = History::default();
        let mut live = LiveState {
            status: Status::Answering,
            waiting: Some("q1".into()),
            ..Default::default()
        };
        live.tool_started
            .insert("call-1".into(), chrono::Utc::now());
        live.returned.insert(
            "call-2".into(),
            ToolResult {
                tool_use_id: "call-2".into(),
                name: "bash".into(),
                content: vec![],
                is_error: false,
                ..Default::default()
            },
        );
        history.set_live(live);
        let live = history.live_data();
        assert_eq!(live.waiting.as_deref(), Some("q1"));
        assert_eq!(live.tool_started.len(), 1);
        assert_eq!(live.returned.len(), 1);
    }

    /// One reply, counted: a text increment and a finish, as an endpoint
    /// streams them.
    async fn completions(
        State(asked): State<Arc<std::sync::atomic::AtomicUsize>>,
    ) -> Sse<impl futures::Stream<Item = Result<Event, Infallible>>> {
        use std::sync::atomic::Ordering;
        asked.fetch_add(1, Ordering::SeqCst);
        let text = serde_json::json!({
            "choices": [{"index": 0, "delta": {"content": "hi"}}]
        })
        .to_string();
        let finish = serde_json::json!({
            "choices": [{"index": 0, "delta": serde_json::json!({}), "finish_reason": "stop"}]
        })
        .to_string();
        Sse::new(futures::stream::iter(vec![
            Ok(Event::default().data(text)),
            Ok(Event::default().data(finish)),
            Ok(Event::default().data("[DONE]")),
        ]))
    }

    /// The inbox moves without any stream open to carry it: a message that
    /// waits in the document is taken in by the pass the daemon keeps, not
    /// by a connection. 为什么：消费不欠任何连接 —— 这里没有任何客户端，
    /// 没有任何流，消息照样被取走、被回答、离开收件箱。
    #[tokio::test]
    async fn an_inbox_moves_without_any_stream_open() {
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let app = axum::Router::new().route(
            "/chat/completions",
            axum::routing::post(completions).with_state(asked.clone()),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let provider = ride_runtime::config::Provider {
            endpoint: ride_ai::ProviderConfig {
                api_type: ride_ai::ApiType::OpenAiChatComplete,
                base_url: format!("http://{addr}"),
                api_key: "stub".into(),
                auth_style: ride_ai::AuthStyle::XApiKey,
            },
            models: [(
                "stub-model".to_string(),
                ride_runtime::config::Model::default(),
            )]
            .into(),
        };
        let mut config = ride_runtime::config::RideConfig::default();
        config.providers.insert("stub".into(), provider);
        let dir = tempfile::tempdir().unwrap();
        let offered: ride_runtime::tools::Offered = Arc::new(|_, _| Vec::new());
        let workspace = ride_runtime::Ride::open(dir.path(), config, |_| offered)
            .await
            .unwrap();
        let made = workspace
            .create_agent("alice", Some("stub-model"), None, None)
            .await
            .unwrap();
        let alice = workspace.agent(&made.id).await.unwrap();

        // A client appends to its copy, and the update reaches the daemon's
        // document — as it does even when the stream that carried it is long
        // gone by the time the daemon reads it.
        let entry = ride_runtime::InboxEntry {
            id: Uuid::now_v7(),
            content: vec![ContentBlock::Text {
                text: "hello".into(),
            }],
            sent_at: Utc::now(),
            taken: None,
        };
        let view = ride_runtime::ConversationView::open(&alice.history().snapshot().await.unwrap())
            .unwrap();
        let update = view.inbox_append(&entry).unwrap();
        alice.history().apply_remote(&update).await.unwrap();
        assert_eq!(alice.history().inbox_entries().len(), 1);

        // Nothing opens a stream, nothing sends a command: the pass the
        // daemon keeps is all that is asked for.
        serve_inboxes(workspace.clone());

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while asked.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "no pass ever took the message in"
            );
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        // The take-in turns the message into a record and takes the entry
        // out: the inbox is empty again, waiting for nothing.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while !alice.history().inbox_entries().is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the entry stayed in the inbox"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}
