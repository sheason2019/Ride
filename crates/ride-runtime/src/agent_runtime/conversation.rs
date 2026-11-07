//! One agent's conversation as a single Loro document: the conversation's
//! only truth, kept in a file of its own under the agent's directory.
//!
//! The document holds the whole conversation: an ordered list of record ids
//! (`order`, oldest first, its tail is the conversation's end — there is no
//! separate head), the records themselves by id (`records`), and, beside the
//! snapshot, where each record left the document (`marks`), what a rewind
//! reverts to and a fork starts from. Compaction is a summary record in the
//! list; the context the model reads is the tail back to the last compaction.
//! Rewind is a Loro revert and fork a Loro fork; neither ever needs a head.
//!
//! `order` lists the rows of the conversation, and a tool result is not one:
//! a result is drawn under the call it answers, so it is listed by that
//! call's own map (`results`) instead. Reading the conversation is then
//! `order` with each row's results unfolded behind it — the very order a
//! result used to hold in `order` — which is what a reader of this document
//! is answered, and what a client no longer has to work out by reading every
//! record to learn which of them are results.
//!
//! While an answer is written, its row is the record appended when the run
//! opened it — `state: writing`, no blocks of its own — and what streams into
//! it goes into that record's map: the blocks it closed (`blocks`) and the
//! block it is writing, as one `LoroText` (`tail` says which kind it is),
//! with `writing.id` naming the record they belong to. A delta is then one
//! insert there, not a rewrite of the record: the document carries the
//! increment, and a client reads the row as far as it is. When the answer
//! ends, what it streamed is already what the record holds: only the fields
//! that moved — its counts, its state, the moments it thought — are written,
//! and the open block is closed into the ones it joined. A record's fields
//! are kept one key each, so a row that only gained its counts leaves two
//! ops, not a row written over the row it replaced.
//!
//! Where each message begins (`marks`) is a list of the conversation's own: a
//! mark a message, naming the record and the version before it. Rewinding to
//! a message reverts to that version, which takes the mark and the message in
//! one move; a fork is the same rewind on a copy. The mark comes before what
//! it names, so a revert never has to repair it.

use super::{Sender, SenderInfo, State};
use crate::error::RideError;
use crate::ride::logs::LogEntry;
use crate::store::model::{characters, prompts};
use base64::Engine;
use chrono::{DateTime, Utc};
use loro::{
    Container, ContainerTrait, ExportMode, LoroDoc, LoroList, LoroMap, LoroText, Subscription,
};
use ride_agent::Status;
use ride_ai::{ContentBlock, ImageSource, PromptDelta, Role, Thinking, ToolCall, ToolResult};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

const SNAPSHOT: &str = "snapshot.loro";
/// A log the snapshot once grew beside — the updates a former keeping
/// appended, one a line in base64. It is read into the document once, on the
/// first open that finds it, and folded away: the directory a conversation
/// keeps is a single file.
const UPDATES: &str = "updates.log";
/// The snapshot a conversation was read from before its tool results were
/// listed by their call: kept beside the new one, once, so a rewrite that
/// went wrong leaves the conversation a file away rather than lost.
const BACKUP_BEFORE_RESULTS: &str = "snapshot.loro.pre-results";
/// How long a change waits for the snapshot that carries it: changes inside
/// the window share one write — a stream writing a token at a time is one
/// write a window, not one a token — and the write that closes the window
/// takes every change inside it. A crash loses at most the window, and what
/// a client was already told is a change the same document takes back over
/// the next connection.
const SNAPSHOT_WINDOW: Duration = Duration::from_secs(1);
/// Where each record begins in the conversation's history: a mark a record,
/// oldest first, naming it and the version before it. Keeping a record stops
/// the revert at the mark of the one after it — and the marks of what goes
/// are taken with it, since they come before what they name.

/// The conversation, oldest first: the prompts it is made of, one record to
/// a place. A place *is* the record — its fields and its content sit together
/// in the map that holds them — so a screen asks for a place and gets the
/// record, and nothing is looked up by id.
/// How much of a conversation one update carries.
///
/// A conversation of hundreds of megabytes is sent in pieces, and a piece is
/// an update Loro merges on its own: a client applies each as it lands, so the
/// first rows are drawn long before the last has arrived.
const FRAME_BYTES: usize = 256 * 1024;

const PROMPTS: &str = "prompts";
/// The place a tool call keeps of its result, and the place that result keeps
/// of its call: the two are bound to each other by their places, which is what
/// lets a screen read one from the other at a place rather than by a search.
const CALL: &str = "call";
const RESULT: &str = "result";
/// The name an older sequence gave a record by, and the one an older document
/// is told apart by before it is migrated. Nothing reads it to find a record.
const ID: &str = "id";
/// The record the conversation was last appended with: the one a record
/// appended now follows. Kept beside the records instead of being read back
/// out of them — a result is listed by its call only when the call is the
/// record the conversation ended at before it, and working that out from
/// `order` and the calls' `results` would unfold the whole conversation on
/// every append.
/// The record being written, by id: what the provider sends from here on is
/// that record's content.
const WRITING: &str = "writing";
/// A record's fields, one key each, content left out: a row that only gained
/// its counts writes those keys, not a new row over the old one.
const META: &str = "meta";
/// The content blocks a record closed, in order.
const BLOCKS: &str = "blocks";
/// The block a record is writing: its kind (`text` or `thinking`), its text,
/// and a thought's signature.
const TAIL: &str = "tail";
const TEXT: &str = "text";
const SIGNATURE: &str = "signature";
/// What the requests that wrote the conversation were counted, added up: one
/// value for the whole conversation, kept as it grows. The document carries
/// its own history, so a rewind takes the total back with everything else —
/// nothing is counted again by walking the records.
const SPENT: &str = "spent";
/// A save's log entries, oldest first: what the tools wrote, and the choices
/// the playthrough recorded.
const LOGS: &str = "logs";
/// The messages waiting to be taken in, oldest first: what a client appended
/// and the agent has yet to read. Each entry is one JSON line by its id, so
/// the list only ever grows at its end and loses from the middle — a client
/// and the daemon never rewrite what the other wrote.
const INBOX: &str = "inbox";
/// A save's cast, by character id.
const CAST: &str = "cast";
/// An agent's self: the persona it wrote for itself, and the memory tree it
/// keeps. Both follow the conversation, so a rewind takes back what a
/// discarded answer wrote and a fork carries what it can reach.
const PERSONA_STATE: &str = "persona";
const MEMORY_TREE: &str = "memory";
/// What the agent is doing, and what a client wants it to do: one field both
/// sides say a state in. A draft — `Answering`, `Compacting` — is the
/// daemon's, written as the run moves; a client writes `Interrupted` for a
/// run it wants stopped. A draft found on a document this process just
/// opened is a run whose process is gone, and is read as interrupted.
const STATE: &str = "state";
/// What the agent runs on: the model it picks and how hard that model
/// thinks. The document is where both sides say it — a client that picks one
/// writes here, and the daemon reads it and makes the agent's `agent.json`
/// say so.
const CONFIG: &str = "config";

pub struct Conversation {
    doc: Arc<LoroDoc>,
    /// Where the document is kept, when it is: a copy read from a snapshot the
    /// daemon sent has none, and nothing on disk is its to write. One type for
    /// both, since what a copy does — read a place, walk the rows, take its
    /// inbox — is what the file-backed one does, and only the writing differs.
    dir: Option<PathBuf>,
    /// One persist at a time: a log append and a compaction must not interleave.
    /// A std lock because the document's own subscription callback takes it, on
    /// whichever thread committed the write.
    writing: Arc<Mutex<()>>,
    /// What the snapshot and log together cover, and the compaction schedule.
    persist_state: Arc<Mutex<Persist>>,
    /// The subscription that drives persistence: every commit wakes the task
    /// that logs its delta. Held for the conversation's life; dropped with it,
    /// the watching stops.
    persist_watch: Option<loro::Subscription>,
    /// How a caller waits for the watching task to catch up: a flush rides the
    /// same channel the commits wake. None for a copy with nothing to keep.
    persist_tx: Option<tokio::sync::mpsc::UnboundedSender<PersistMsg>>,
    /// The record being written and the block of it that is streaming: the
    /// containers themselves, held rather than looked for. A token goes into
    /// the text it opened, and nothing is found again to write it.
    open: Arc<Mutex<Option<Open>>>,
}

impl Clone for Conversation {
    fn clone(&self) -> Self {
        Self {
            doc: self.doc.clone(),
            dir: self.dir.clone(),
            writing: self.writing.clone(),
            persist_state: self.persist_state.clone(),
            // The watch belongs to the original: a clone shares the document
            // and its log, not the subscription that drives them.
            persist_watch: None,
            persist_tx: None,
            open: self.open.clone(),
        }
    }
}

impl std::fmt::Debug for Conversation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conversation")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

/// The record being written, and the block of it that is streaming: the
/// containers themselves. A token is written into `block` without looking
/// anything up; a change of `kind` opens the next one.
#[derive(Debug, Clone)]
struct Open {
    record: LoroMap,
    /// The block streaming, when one is; none between blocks.
    block: Option<LoroText>,
    /// What the open block is: `text` or `thinking`.
    kind: String,
    /// The tool call whose result the open record is, when it is one: a
    /// chunk of output is addressed to the call it names, and a chunk of any
    /// other call is not this record's to take.
    call: Option<String>,
}

/// A turn waiting in the conversation's inbox: what a client appended there
/// and the agent has yet to take in. Once the daemon has handed it over, the
/// entry is marked taken; once the agent takes it in, the entry leaves the
/// list and the turn is a record like any other.
///
/// What a client asks of the agent arrives here, and the role says what it
/// is: a user's words wait as a prompt, a host's control and a tool's answer
/// as the entries the agent already knows how to take in. One list, since all
/// of it is one thing — a turn the agent has not read yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxEntry {
    /// The id the entry is known by, along every side: the id the take-in
    /// names, and the one a take-back removes.
    pub id: Uuid,
    /// What the entry is to the agent, and what it carries. The role is the
    /// whole of the distinction: a control is not a second shape of entry,
    /// it is a user prompt the host wrote.
    pub role: Role,
    /// The blocks it carries.
    pub content: Vec<ContentBlock>,
    /// The control it names, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<ride_agent::ControlAction>,
    /// When it left its sender.
    pub sent_at: DateTime<Utc>,
    /// When the daemon handed the turn to the agent, if it has: an entry
    /// taken waits only for the take-in that turns it into a record, and a
    /// take-back no longer removes it. A rewind that undoes the mark brings
    /// the turn back to be sent.
    #[serde(default)]
    pub taken: Option<DateTime<Utc>>,
}

/// The tool result an entry carries, when it is an answer.
impl InboxEntry {
    /// The result this entry is, when the agent is handed an answer rather
    /// than something said: the run settles the question its call names.
    pub fn answered(&self) -> Option<ToolResult> {
        self.content.iter().find_map(|block| match block {
            ContentBlock::ToolResult(result) => Some(result.clone()),
            _ => None,
        })
    }
}

/// Logs the ops the document moved past what the log already covers: one
/// complete base64 line per commit, appended on the committing thread. The
/// version is read before the export so an op landing mid-export is owed to the
/// next commit, never skipped — a gap the replay would read as missing deps.
fn log_delta(
    doc: &LoroDoc,
    dir: &Path,
    state: &Mutex<Persist>,
    lock: &Mutex<()>,
) -> Result<(), RideError> {
    let _guard = lock.lock().unwrap_or_else(|err| err.into_inner());
    let now = doc.oplog_vv();
    let from = state.lock().expect("persist lock poisoned").vv.clone();
    let delta = doc
        .export(ExportMode::updates(&from))
        .map_err(|err| RideError::Corrupt(format!("conversation export: {err}")))?;
    if !delta.is_empty() {
        append_update_sync(dir, &delta)?;
    }
    state.lock().expect("persist lock poisoned").vv = now;
    Ok(())
}

/// Appends one update to the log as a complete base64 line: a crash leaves a
/// torn tail the reader stops at, never half a record read as whole. Each line
/// stands on its own, so the log is always a sequence of complete writes.
fn append_update_sync(dir: &Path, update: &[u8]) -> Result<(), RideError> {
    use base64::Engine;
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let mut line = base64::engine::general_purpose::STANDARD
        .encode(update)
        .into_bytes();
    line.push(b'\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(UPDATES))?;
    file.write_all(&line)?;
    file.flush()?;
    Ok(())
}

/// Schedules a compaction when one is due, off the committing thread: the log
/// already holds every write whole, so compaction only keeps it short and
/// recovery fast. Due only once a compaction has happened and the window since
/// it has passed — the first fold is an open's or a save's, never a race with
/// the write that just landed. Fire-and-forget; the task exits when it is done.
fn schedule_compact(doc: &LoroDoc, dir: &Path, state: &Arc<Mutex<Persist>>, lock: &Arc<Mutex<()>>) {
    let due = state
        .lock()
        .expect("persist lock poisoned")
        .compacted
        .map_or(false, |at| at.elapsed() >= SNAPSHOT_WINDOW);
    if !due {
        return;
    }
    let doc = doc.clone();
    let dir = dir.to_path_buf();
    let state = state.clone();
    let lock = lock.clone();
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(move || {
            let _ = compact_doc(&doc, &dir, &state, &lock);
        });
    }
}

/// Folds the log into the snapshot and clears it: the document as it stands,
/// atomically renamed over the old snapshot — a crash leaves either the old
/// snapshot or the new one, and the log replays whatever the snapshot lacks.
fn compact_doc(
    doc: &LoroDoc,
    dir: &Path,
    state: &Mutex<Persist>,
    lock: &Mutex<()>,
) -> Result<(), RideError> {
    let _guard = lock.lock().unwrap_or_else(|err| err.into_inner());
    doc.compact_change_store();
    let bytes = doc
        .export(ExportMode::Snapshot)
        .map_err(|err| RideError::Corrupt(format!("conversation export: {err}")))?;
    std::fs::create_dir_all(dir)?;
    let staging = dir.join(format!("{SNAPSHOT}.staging"));
    std::fs::write(&staging, &bytes)?;
    std::fs::rename(&staging, dir.join(SNAPSHOT))?;
    let _ = std::fs::remove_file(dir.join(UPDATES));
    let mut state = state.lock().expect("persist lock poisoned");
    state.vv = doc.oplog_vv();
    state.compacted = Some(Instant::now());
    Ok(())
}

/// What the snapshot and log together cover, and the compaction schedule.
#[derive(Default)]
struct Persist {
    /// The version the snapshot and log together hold: a persist appends only
    /// the ops past it.
    vv: loro::VersionVector,
    /// When the last compaction left. None is a conversation never compacted.
    compacted: Option<Instant>,
}

/// What the persistence task is asked to do: a commit woke it, or a caller
/// waits for it to catch up.
enum PersistMsg {
    Write,
    Flush(tokio::sync::oneshot::Sender<()>),
}

impl Conversation {
    /// Opens the conversation kept under `dir`, or a new one if there is none.
    /// The conversation `snapshot` holds, whole: a copy read from bytes
    /// rather than from a file, with none of the writing a kept one has. It is
    /// the same type, because what a copy does — read a place, walk the rows,
    /// take its inbox — is what the kept one does; only the writing differs,
    /// and a copy has no directory to write to.
    pub fn open_snapshot(snapshot: &[u8]) -> Result<Self, RideError> {
        let doc = LoroDoc::new();
        doc.import(snapshot).map_err(corrupt)?;
        // A copy is read by the shape this version writes: what an older build
        // kept is taken in here, in memory. Nothing on disk is touched — the
        // file it was read from is not this copy's to write.
        migrate_sequence(&doc, None)?;
        Ok(Self {
            doc: Arc::new(doc),
            dir: None,
            writing: Arc::default(),
            persist_state: Arc::default(),
            persist_watch: None,
            persist_tx: None,
            open: Arc::default(),
        })
    }

    pub(crate) async fn open(dir: impl AsRef<Path>) -> Result<Self, RideError> {
        let dir = dir.as_ref().to_path_buf();
        // Reading the snapshot back and applying it is one stretch of
        // document work a large conversation makes heavy: it happens off the
        // async pool, so opening an agent does not hold a runtime worker
        // while the document is rebuilt. A document kept in a shape this
        // version no longer writes is rewritten in the same stretch, its
        // backup taken first: what is read here is the shape every reader
        // below goes on from.
        let (doc, logged, migrated) = tokio::task::spawn_blocking({
            let dir = dir.clone();
            move || {
                let (doc, logged) = read_doc(&dir)?;
                let migrated = migrate_sequence(&doc, Some(&dir))?;
                let dropped = drop_marks(&doc, Some(&dir))?;
                Ok::<_, RideError>((doc, logged, migrated || dropped))
            }
        })
        .await
        .map_err(|err| RideError::Io(std::io::Error::other(err.to_string())))??;
        let mut conversation = Self {
            doc: Arc::new(doc),
            dir: Some(dir),
            writing: Arc::default(),
            persist_state: Arc::default(),
            persist_watch: None,
            persist_tx: None,
            open: Arc::default(),
        };
        // The snapshot and log together hold the document now; a persist
        // appends only what lands after this.
        conversation
            .persist_state
            .lock()
            .expect("persist lock poisoned")
            .vv = conversation.doc.oplog_vv();
        // A former log or a migration folds into a fresh snapshot, so the next
        // open reads one file rather than replaying what this one folded away.
        if logged || migrated {
            conversation.compact().await?;
        }
        // Persistence wires to the document itself: every commit from here logs
        // its own delta, the stop_draft below included.
        conversation.start_persisting();
        // What a process that stopped mid-answer was writing is the record it
        // was writing into: the document keeps what it holds, and no longer
        // says a write is open — this process holds no handle on it, and the
        // next answer opens one of its own.
        if conversation.doc.get_map(WRITING).len() > 0 {
            conversation.stop_draft()?;
        }
        Ok(conversation)
    }

    /// Appends `record` to the conversation's end. An answer or a summary
    /// joins as it starts being written: the rows that stream into it from
    /// here on are its content.
    pub(crate) async fn append(&self, record: &prompts::Model) -> Result<(), RideError> {
        let (at, entry) = self.list(record)?;
        self.bind_result(record, &entry)?;
        self.count_spent(record)?;
        // The record just appended is the one a settle would write over: it
        // is the end of the conversation until something else joins it.
        self.hold_open(at, entry)?;
        if record.state == super::State::Writing {
            self.mark_writing()?;
        }
        self.doc.commit();
        Ok(())
    }

    /// Lists `record` at the end of the conversation: the list holds the
    /// record itself, its fields and its content together, so the place it
    /// lands at is the place it is read from.
    fn list(&self, record: &prompts::Model) -> Result<(usize, LoroMap), RideError> {
        let prompts = self.doc.get_list(PROMPTS);
        let at = prompts.len();
        let entry = prompts.push_container(LoroMap::new()).map_err(corrupt)?;
        self.write_record(&entry, record)?;
        // The record written is the last the list holds: a reader wanting the
        // end reads the last place, not a second copy of its id.
        Ok((at, entry))
    }

    /// Binds the tool results of `record` — one round's worth, written as the
    /// last record — to the calls they answer, by place. A call names the
    /// place of its result and the result names the place of its call, so
    /// either is found from the other without a search.
    ///
    /// A round's calls are looked for among the records just before, and no
    /// further back than the previous tool result: what a result answers is
    /// the round it belongs to.
    fn bind_result(
        &self,
        record: &prompts::Model,
        result_entry: &LoroMap,
    ) -> Result<(), RideError> {
        let super::Prompt::Provider(prompt) = &record.prompt else {
            return Ok(());
        };
        if prompt.role != ride_ai::Role::ToolResult {
            return Ok(());
        }
        let answering: Vec<String> = prompt
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::ToolResult(result) => Some(result.tool_use_id.clone()),
                _ => None,
            })
            .collect();
        let prompts = self.doc.get_list(PROMPTS);
        let at = prompts.len() - 1;
        let mut call_at = None;
        for back in (0..at).rev() {
            let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = prompts.get(back)
            else {
                continue;
            };
            if !row_at(&entry) {
                // The previous tool result: the round starts after it.
                break;
            }
            let Some(calls) = tool_calls_of(&entry) else {
                continue;
            };
            if calls.iter().any(|id| answering.contains(id)) {
                call_at = Some(back);
                break;
            }
        }
        let Some(call) = call_at else {
            return Ok(());
        };
        if let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = prompts.get(call) {
            entry.insert(CALL, at as i64).map_err(corrupt)?;
        }
        result_entry.insert(RESULT, call as i64).map_err(corrupt)?;
        Ok(())
    }

    /// Writes `record` over the one of its id: the answer being written, as
    /// it ended. Its place in the conversation does not change, and nothing
    /// is being written any more. What streamed into its record is settled by
    /// its fields; what did not is written whole.
    pub(crate) async fn rewrite(&self, record: &prompts::Model) -> Result<(), RideError> {
        self.settle(record)?;
        Ok(())
    }

    /// Writes `record` over the record being written, and names what it
    /// wrote. Kept apart from the writes to disk so that no container it
    /// holds outlives the call.
    ///
    /// A record is settled only where it was appended: the end of the
    /// conversation. The place is the one the draft opened at, and the record
    /// the document holds there is the one being written — nothing is looked
    /// up, because there is nothing to look up.
    fn settle(&self, record: &prompts::Model) -> Result<(), RideError> {
        // The record being written, by the handle the draft opened it by: a
        // settle is the last stroke of the same stream, not a second way of
        // finding the record it streams into.
        let Some(map) = self.open_map() else {
            return Ok(());
        };
        let mut record = record.clone();
        // The place the record holds in the conversation is its own.
        record.parent_id = match field_data(&map, "parent_id") {
            Some(held) => serde_json::from_value(held).unwrap_or_default(),
            None => record.parent_id,
        };
        // What streamed into the record is already in the document; what the
        // settle adds is the fields it ended with. Writing the whole record
        // over its own content is one write, and the content is the same.
        self.write_record(&map, &record)?;
        self.draft_end()?;
        self.count_spent(&record)?;
        self.doc.commit();
        Ok(())
    }

    /// Writes `snapshot` as the whole conversation kept under `dir`: a save
    /// imported whole.
    pub(crate) async fn write_snapshot(
        dir: impl AsRef<Path>,
        snapshot: &[u8],
    ) -> Result<(), RideError> {
        let dir = dir.as_ref().to_path_buf();
        let doc = LoroDoc::new();
        doc.import(snapshot).map_err(corrupt)?;
        // A save imported from an older keeping is in the old shape: it is
        // rewritten here, as an open rewrites one, so the file this leaves is
        // the shape this version writes.
        migrate_sequence(&doc, Some(&dir))?;
        drop_marks(&doc, Some(&dir))?;
        let conversation = Self {
            doc: Arc::new(doc),
            dir: Some(dir),
            writing: Arc::default(),
            persist_state: Arc::default(),
            persist_watch: None,
            persist_tx: None,
            open: Arc::default(),
        };
        conversation.compact().await
    }

    /// The whole conversation, oldest first.
    pub fn entries(&self) -> Vec<prompts::Model> {
        entries_of(&self.doc)
    }

    /// Writes `state` as the agent's persona, a field each.
    pub(crate) async fn set_persona(
        &self,
        state: &crate::ride::self_state::PersonaState,
    ) -> Result<(), RideError> {
        self.put_root(PERSONA_STATE, &serde_json::to_value(state)?)?;
        self.doc.commit();
        Ok(())
    }

    /// The persona the document holds.
    pub fn persona(&self) -> Option<crate::ride::self_state::PersonaState> {
        persona_of(&self.doc)
    }

    /// Writes `node` over the memory node of its id, a field each.
    pub(crate) async fn put_memory(
        &self,
        node: &crate::ride::self_state::MemoryNode,
    ) -> Result<(), RideError> {
        self.put_child(MEMORY_TREE, &node.id, &serde_json::to_value(node)?)?;
        self.doc.commit();
        Ok(())
    }

    /// Forgets the memory node `id`.
    pub(crate) async fn remove_memory(&self, id: &str) -> Result<(), RideError> {
        self.doc.get_map(MEMORY_TREE).delete(id).map_err(corrupt)?;
        self.doc.commit();
        Ok(())
    }

    /// The memory tree the document holds, by name.
    pub fn memory(&self) -> Vec<crate::ride::self_state::MemoryNode> {
        memory_of(&self.doc)
    }

    /// Adds one log entry, oldest last.
    pub(crate) async fn append_log(&self, entry: &LogEntry) -> Result<(), RideError> {
        push_data(&self.doc.get_list(LOGS), &serde_json::to_value(entry)?)?;
        self.doc.commit();
        Ok(())
    }

    /// The log entries the document holds, oldest first.
    pub fn logs(&self) -> Vec<LogEntry> {
        logs_of(&self.doc)
    }

    /// Writes `card` over the one of its id, a field each: the cast is a map,
    /// so a card that changes takes only the fields that moved.
    pub(crate) async fn put_character(&self, card: &characters::Model) -> Result<(), RideError> {
        self.put_child(CAST, &card.id, &serde_json::to_value(card)?)?;
        self.doc.commit();
        Ok(())
    }

    /// Retires the card `id`; what it logged stays.
    pub(crate) async fn remove_character(&self, id: &str) -> Result<(), RideError> {
        self.doc.get_map(CAST).delete(id).map_err(corrupt)?;
        self.doc.commit();
        Ok(())
    }

    /// The cast the document holds, in its order.
    pub fn characters(&self) -> Vec<characters::Model> {
        characters_of(&self.doc)
    }

    /// Writes `value` as the data of the root map `key` names.
    fn put_root(&self, key: &str, value: &serde_json::Value) -> Result<(), RideError> {
        match value {
            serde_json::Value::Object(fields) => put_fields(&self.doc.get_map(key), fields),
            _ => Ok(()),
        }
    }

    /// Writes `value` as the data of the entry `id` in the root map `key`
    /// names, a field each.
    fn put_child(&self, key: &str, id: &str, value: &serde_json::Value) -> Result<(), RideError> {
        let map = self
            .doc
            .get_map(key)
            .ensure_mergeable_map(id)
            .map_err(corrupt)?;
        match value {
            serde_json::Value::Object(fields) => put_fields(&map, fields),
            _ => Ok(()),
        }
    }

    /// Opens the draft of record `id`, the row appended as being written:
    /// what the provider sends from here on is that record's content.
    /// Holds the record just appended: what a settle writes over, and where a
    /// stream writes when one is open.
    fn hold_open(&self, at: usize, entry: LoroMap) -> Result<(), RideError> {
        // The place, not the id: the document says which record is being
        // written by where it stands, and a place is one read.
        self.doc
            .get_map(WRITING)
            .insert("at", at as i64)
            .map_err(corrupt)?;
        // A tool result is opened the way an answer is, and one thing more:
        // what the call prints streams into the result block the record
        // carries, so the text container and the call it belongs to are taken
        // here, once, and no chunk looks either up.
        let mut block = None;
        let mut kind = String::new();
        let mut call = None;
        // Only a result that is still being written streams anything into it:
        // one that is done is the answer it came to.
        if let Some(super::Prompt::Provider(prompt)) = prompt_of(&entry)
            && state_at(&entry) == super::State::Writing
            && let Some(ContentBlock::ToolResult(result)) = prompt.content.first()
        {
            let held = entry.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
            if let Some(loro::ValueOrContainer::Container(Container::Map(inner))) = held.get(0) {
                let blocks = inner.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
                let block_entry = blocks.push_container(LoroMap::new()).map_err(corrupt)?;
                block_entry.insert("type", "text").map_err(corrupt)?;
                block = Some(block_entry.ensure_mergeable_text(TEXT).map_err(corrupt)?);
                kind = "text".to_string();
                call = Some(result.tool_use_id.clone());
            }
        }
        *self.open.lock().unwrap_or_else(|err| err.into_inner()) = Some(Open {
            record: entry,
            block,
            kind,
            call,
        });
        Ok(())
    }

    /// Writes what the tool call `tool_use_id` printed, appended to the
    /// record that call's result is. Answers whether it was written: a call
    /// whose record is not the one open has nothing of this record's.
    pub(crate) fn draft_output(&self, tool_use_id: &str, more: &str) -> Result<bool, RideError> {
        if more.is_empty() {
            return Ok(false);
        }
        {
            let held = self.open.lock().unwrap_or_else(|err| err.into_inner());
            match held.as_ref().and_then(|open| open.call.as_deref()) {
                Some(call) if call == tool_use_id => {}
                _ => return Ok(false),
            }
        }
        self.stream("text", more, None)?;
        self.doc.commit();
        Ok(true)
    }

    /// Says the record just appended is being written: what a reader of the
    /// document looks for, and what a stream writes into.
    fn mark_writing(&self) -> Result<(), RideError> {
        self.doc
            .get_map(WRITING)
            .insert("writing", true)
            .map_err(corrupt)
    }

    /// Writes one increment of the answer being written: text and thoughts
    /// extend the block before them, a tool call enters whole at its stop.
    /// Answers whether it was written.
    pub(crate) fn draft_apply(&self, delta: &PromptDelta) -> Result<bool, RideError> {
        if self.open_map().is_none() {
            return Ok(false);
        }
        match delta {
            PromptDelta::Text(more) => self.stream("text", more, None)?,
            PromptDelta::Thinking(more) => {
                self.stream("thinking", &more.text, more.signature.as_deref())?
            }
            PromptDelta::ToolCallStop(call) => {
                // The block the tokens went into ends here, and the call joins
                // the content whole.
                self.close_block()?;
                let Some(map) = self.open_map() else {
                    return Ok(false);
                };
                self.push_block(&map, &ContentBlock::ToolCall(call.clone()))?;
            }
            PromptDelta::ToolCallStart(_)
            | PromptDelta::ToolCallArgument(_)
            | PromptDelta::Usage(_)
            | PromptDelta::Finish(_) => return Ok(false),
        }
        self.doc.commit();
        Ok(true)
    }

    /// Writes `more` into the block being streamed, opening one when the kind
    /// changes. The text container is held from the moment the block opens: a
    /// token goes into it without finding anything again.
    fn stream(&self, kind: &str, more: &str, signature: Option<&str>) -> Result<(), RideError> {
        let mut held = self.open.lock().unwrap_or_else(|err| err.into_inner());
        let Some(open) = held.as_mut() else {
            return Ok(());
        };
        append_text(open, kind, more, signature)
    }

    /// Ends the block being streamed, so what follows opens a new one.
    fn close_block(&self) -> Result<(), RideError> {
        let mut held = self.open.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(open) = held.as_mut() {
            open.block = None;
            open.kind.clear();
        }
        Ok(())
    }

    /// When the answer began thinking and when it gave way to what follows,
    /// as the agent timed them, on the record it is writing.
    pub(crate) fn draft_thinking(
        &self,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    ) -> Result<bool, RideError> {
        let Some(map) = self.open_map() else {
            return Ok(false);
        };
        let mut written = false;
        for (key, at) in [
            ("thinking_started_at", started_at),
            ("thinking_ended_at", ended_at),
        ] {
            let Some(at) = at else {
                continue;
            };
            // The field belongs to the record itself: a moment is one value,
            // and a reader takes it without walking anything.
            let held = string_at(&map, key);
            let now = at.to_rfc3339();
            if held.as_deref() == Some(now.as_str()) {
                continue;
            }
            map.insert(key, now.as_str()).map_err(corrupt)?;
            written = true;
        }
        if !written {
            return Ok(false);
        }
        self.doc.commit();
        Ok(true)
    }

    /// Ends the draft: the block that was streaming is closed where it
    /// stands, and the record is no longer being written.
    pub(crate) fn draft_end(&self) -> Result<bool, RideError> {
        if self.open_map().is_none() {
            return Ok(false);
        }
        self.close_block()?;
        self.stop_draft()?;
        Ok(true)
    }

    /// No record is being written any more: what its draft held is of no use
    /// where the record was written whole.
    fn stop_draft(&self) -> Result<(), RideError> {
        self.doc.get_map(WRITING).clear().map_err(corrupt)?;
        self.doc.commit();
        Ok(())
    }

    /// The whole conversation as a document, history and all: what a client
    /// that holds none reads.
    pub fn snapshot(&self) -> Result<Vec<u8>, RideError> {
        self.doc
            .export(ExportMode::Snapshot)
            .map_err(|err| RideError::Corrupt(format!("conversation export: {err}")))
    }

    /// Tells `wake` whenever the document changes, however it was written.
    /// Dropping the subscription stops it.
    pub(crate) fn subscribe(&self, wake: impl Fn() + Send + Sync + 'static) -> Subscription {
        self.doc.subscribe_root(Arc::new(move |_| wake()))
    }

    /// Tells `wake` only when this side wrote: not when an import landed.
    ///
    /// A stream sends what this document wrote. What arrived from the other
    /// end is already on both sides, and sending it back is an echo that can
    /// orbit. `triggered_by` is the whole of the test — no sequence number,
    /// no record of what was sent, nothing to keep in step.
    pub(crate) fn subscribe_local(&self, wake: impl Fn() + Send + Sync + 'static) -> Subscription {
        self.doc.subscribe_root(Arc::new(move |event| {
            if event.triggered_by == loro::EventTriggerKind::Local {
                wake();
            }
        }))
    }

    /// The version this conversation stands at, as its document has it.
    pub fn version_now(&self) -> loro::VersionVector {
        self.doc.oplog_vv()
    }

    /// Whether this conversation ever stood where `vv` says it did.
    ///
    /// A version naming ops this document never held is one it cannot answer a
    /// difference from: Loro would hand back the whole history, which is not a
    /// difference and not what the caller asked for.
    pub(crate) fn holds(&self, vv: &loro::VersionVector) -> bool {
        // A version past this document's own names ops it never held. The
        // diff's left side is what this document has and `vv` lacks; its
        // right side is what `vv` has and this document does not — which, for
        // a version this document stood at, is nothing.
        let full = self.doc.oplog_vv();
        full.diff(vv).get_id_spans_right().next().is_none()
    }

    /// The ops this conversation has past `vv`, in pieces, each an update of
    /// its own and in order.
    pub(crate) fn updates_since(&self, vv: &loro::VersionVector) -> Vec<Vec<u8>> {
        let full = self.doc.oplog_vv();
        let mut pieces = Vec::new();
        for span in full.diff(vv).get_id_spans_left() {
            self.export_span(span, &mut pieces);
        }
        pieces
    }

    /// Exports one span's ops, halving the counter range until each piece fits
    /// a frame. A span is one peer's run of ops, and a long answer is one span
    /// of very many counters — a piece per span alone is no ceiling on a frame.
    /// The range is what cuts it: `updates` exports everything *past* a version,
    /// so a version extended by a span answers the span's complement, not the
    /// span. A single op larger than a frame is kept whole — an op is what an
    /// update is made of, and half of one is not an update.
    fn export_span(&self, span: loro::IdSpan, pieces: &mut Vec<Vec<u8>>) {
        let Ok(piece) = self
            .doc
            .export(loro::ExportMode::updates_in_range(std::slice::from_ref(
                &span,
            )))
        else {
            return;
        };
        if piece.is_empty() {
            return;
        }
        let counters = span.counter.end - span.counter.start;
        if piece.len() <= FRAME_BYTES || counters <= 1 {
            pieces.push(piece);
            return;
        }
        let mid = span.counter.start + counters / 2;
        self.export_span(
            loro::IdSpan::new(span.peer, span.counter.start, mid),
            pieces,
        );
        self.export_span(loro::IdSpan::new(span.peer, mid, span.counter.end), pieces);
    }

    /// The document itself, shared: a stream exports what moved from it,
    /// and the copy it clones is the same document.
    pub(crate) fn document(&self) -> Arc<LoroDoc> {
        self.doc.clone()
    }

    /// Whether two handles read the same document: a copy cloned shares its
    /// document, so a screen holding one reads what the other writes without
    /// being handed a new handle.
    pub fn shares_document(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.doc, &other.doc)
    }

    /// The messages waiting in the conversation's inbox, oldest first.
    pub(crate) fn inbox_entries(&self) -> Vec<InboxEntry> {
        inbox_of(&self.doc)
    }

    /// Takes the message `id` out of the conversation's inbox, and keeps what
    /// the document took: nothing left when there was no such message. What
    /// the removal wrote reaches every side as the document moved.
    pub(crate) async fn inbox_remove(&self, id: &str) -> Result<bool, RideError> {
        let Some(at) = self.inbox_position(id) else {
            return Ok(false);
        };
        self.doc.get_list(INBOX).delete(at, 1).map_err(corrupt)?;
        self.doc.commit();
        Ok(true)
    }

    /// Appends `entry` to the conversation's inbox: the message waits for
    /// its take-in from here on, and what the append wrote reaches every
    /// side as the document moved.
    pub fn inbox_append(&self, entry: &InboxEntry) -> Result<Vec<u8>, RideError> {
        let before = self.doc.state_vv();
        let map = self
            .doc
            .get_list(INBOX)
            .push_container(LoroMap::new())
            .map_err(corrupt)?;
        write_inbox(&map, entry)?;
        self.doc.commit();
        self.doc
            .export(ExportMode::updates(&before))
            .map_err(|err| RideError::Corrupt(format!("inbox update: {err}")))
    }

    /// Takes every entry out of the conversation's inbox: what a rewind
    /// leaves behind — the waiting the revert put back, the taken no take-in
    /// will ever remove — so no pass re-sends a message the editor now holds.
    pub(crate) async fn inbox_clear(&self) -> Result<(), RideError> {
        let len = self.doc.get_list(INBOX).len();
        if len > 0 {
            self.doc.get_list(INBOX).delete(0, len).map_err(corrupt)?;
        }
        self.doc.commit();
        Ok(())
    }

    /// Marks the message `id` taken by the agent, at `at`: the entry stays
    /// where it stands, waiting only for the take-in that turns it into a
    /// record — which is the write that takes it out. Nothing marked when
    /// there was no such entry, or the mark a rewind undid: the message is
    /// then waiting to be sent again.
    pub(crate) async fn inbox_mark_taken(
        &self,
        id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, RideError> {
        let Some(position) = self.inbox_position(id) else {
            return Ok(false);
        };
        let list = self.doc.get_list(INBOX);
        let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = list.get(position)
        else {
            return Ok(false);
        };
        if inbox_at(&entry).is_none_or(|entry| entry.taken.is_some()) {
            return Ok(false);
        }
        // The mark is one field of the entry, written where the entry stands:
        // nothing is replaced, so a reader keeps seeing the message it saw.
        entry.insert("taken", at.to_rfc3339()).map_err(corrupt)?;
        self.doc.commit();
        Ok(true)
    }

    /// Takes the message `id` out of the conversation's inbox, without
    /// waiting: what the take-in of it brings, written on the same document
    /// the record it joins lands in. The write reaches the log the way a
    /// streaming increment does — kept at once, carried out within its window
    /// — for the take-in cannot wait on a disk write. Nothing taken out when
    /// there was no such entry.
    pub(crate) fn inbox_take_out(&self, id: &str) -> Result<bool, RideError> {
        let Some(at) = self.inbox_position(id) else {
            return Ok(false);
        };
        self.doc.get_list(INBOX).delete(at, 1).map_err(corrupt)?;
        self.doc.commit();
        Ok(true)
    }

    /// Puts every taken entry back to be sent: what a rewind and a fork ask
    /// for. The run that was to answer each one is gone with the records the
    /// rewind took, yet the mark a take-back cannot undo sits older than the
    /// records, so the undo brings the entry back with it still on. The
    /// take-ins that removed their entries left nothing to release; the rest
    /// go back to the next pass.
    pub(crate) async fn inbox_release_taken(&self) -> Result<(), RideError> {
        let list = self.doc.get_list(INBOX);
        let mut released = false;
        for at in 0..list.len() {
            let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = list.get(at)
            else {
                continue;
            };
            if time_at(&entry, "taken").is_none() {
                continue;
            }
            // The mark is one field: dropping it leaves the entry where it
            // stands, so nothing is replaced and no reader loses the message.
            entry.delete("taken").map_err(corrupt)?;
            released = true;
        }
        if !released {
            return Ok(());
        }
        self.doc.commit();
        Ok(())
    }

    /// Applies an update another process wrote into the conversation, and
    /// keeps it: a client's append to the inbox does, and the message it
    /// carries is read here once the import has landed.
    ///
    pub(crate) async fn apply_remote(&self, update: &[u8]) -> Result<(), RideError> {
        self.doc.import(update).map_err(corrupt)?;
        Ok(())
    }

    /// Wires persistence to the document itself: every commit wakes the task
    /// that logs the delta it moved, so no write method persists by hand. The
    /// callback only wakes — Loro notifies inside the commit, where the document
    /// cannot be read again — and the task exports once the commit has landed.
    /// Held for the conversation's life: dropped with it, the senders close and
    /// the task ends.
    fn start_persisting(&mut self) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let waking = tx.clone();
        let watch = self.doc.subscribe_root(Arc::new(move |_| {
            let _ = waking.send(PersistMsg::Write);
        }));
        self.persist_watch = Some(watch);
        self.persist_tx = Some(tx);
        let doc = self.doc.clone();
        let state = self.persist_state.clone();
        let lock = self.writing.clone();
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                let flush = match msg {
                    PersistMsg::Write => None,
                    PersistMsg::Flush(done) => Some(done),
                };
                let (d, di, s, l) = (doc.clone(), dir.clone(), state.clone(), lock.clone());
                if let Err(err) =
                    tokio::task::spawn_blocking(move || log_delta(&d, &di, &s, &l)).await
                {
                    eprintln!("warning: a conversation write was not kept: {err}");
                }
                schedule_compact(&doc, &dir, &state, &lock);
                if let Some(done) = flush {
                    let _ = done.send(());
                }
            }
        });
    }

    /// Waits until the watching task has logged every commit so far: what a
    /// caller that reads the conversation back from disk (a reopen, a test)
    /// asks before it does. The writes themselves never wait.
    pub(crate) async fn persisted(&self) {
        let Some(tx) = &self.persist_tx else {
            return;
        };
        let (done, wait) = tokio::sync::oneshot::channel();
        if tx.send(PersistMsg::Flush(done)).is_ok() {
            let _ = wait.await;
        }
    }

    /// Folds the log into the snapshot, off the runtime: the export of a large
    /// conversation is heavy, and a worker held here carries no stream frame
    /// until it returns. What an open or a save waits on. Pending writes log
    /// themselves first, so the fold clears a log that already holds them.
    async fn compact(&self) -> Result<(), RideError> {
        let Some(dir) = self.dir.clone() else {
            return Ok(());
        };
        self.persisted().await;
        let doc = self.doc.clone();
        let state = self.persist_state.clone();
        let lock = self.writing.clone();
        tokio::task::spawn_blocking(move || compact_doc(&doc, &dir, &state, &lock))
            .await
            .map_err(|err| RideError::Io(std::io::Error::other(err.to_string())))?
    }

    /// The map the record being written is, while one is.
    fn open_map(&self) -> Option<LoroMap> {
        self.open
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .map(|open| open.record.clone())
    }

    /// Writes `record` into the element that holds it: its fields and its
    /// content, in the one map, with nothing left open.
    fn write_record(&self, entry: &LoroMap, record: &prompts::Model) -> Result<(), RideError> {
        put_fields(entry, &row_of(record)?)?;
        put_blocks(entry, content_of(record))
    }

    /// Pushes `block` as the last the record holds.
    fn push_block(&self, map: &LoroMap, block: &ContentBlock) -> Result<(), RideError> {
        let blocks = map.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
        let entry = blocks.push_container(LoroMap::new()).map_err(corrupt)?;
        write_block(&entry, block)
    }

    /// What the requests that wrote the conversation were counted, added up.
    ///
    /// One value, kept beside the conversation and moved as each request is
    /// counted. The document carries its own history, so a rewind takes the
    /// total back with the records it counted — nothing is walked to work it
    /// out, and a listing of agents asking for it costs one map read.
    pub(crate) fn spent(&self) -> super::Spent {
        let map = self.doc.get_map(SPENT);
        let count = |key: &str| match map.get(key) {
            Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(n))) => u64::try_from(n).ok(),
            _ => None,
        };
        super::Spent {
            input_tokens: count("input_tokens"),
            output_tokens: count("output_tokens"),
            cache_read_tokens: count("cache_read_tokens"),
            cache_write_tokens: count("cache_write_tokens"),
        }
    }

    /// Adds what a record was counted to the conversation's total: once, and
    /// never for a record still being written — its numbers are the
    /// provider's report of a request that has not finished.
    fn count_spent(&self, record: &prompts::Model) -> Result<(), RideError> {
        if record.state == super::State::Writing {
            return Ok(());
        }
        match record.usage() {
            Some(usage) => self.add_spent(usage),
            None => Ok(()),
        }
    }

    /// Adds `usage` to the conversation's total, once the request that
    /// reported it is a record.
    fn add_spent(&self, usage: ride_ai::Usage) -> Result<(), RideError> {
        let map = self.doc.get_map(SPENT);
        fn add(map: &LoroMap, key: &str, count: Option<u32>) -> Result<(), RideError> {
            let Some(count) = count else {
                return Ok(());
            };
            let held = match map.get(key) {
                Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(n))) => n,
                _ => 0,
            };
            map.insert(key, held + i64::from(count)).map_err(corrupt)
        }
        add(&map, "input_tokens", usage.input_tokens)?;
        add(&map, "output_tokens", usage.output_tokens)?;
        add(&map, "cache_read_tokens", usage.cache_read_tokens)?;
        add(&map, "cache_write_tokens", usage.cache_write_tokens)?;
        Ok(())
    }

    /// What the document says the agent runs on: the model, and how hard it
    /// thinks. None is a document that names neither.
    pub fn config(&self) -> (Option<String>, Option<String>) {
        let held = self.doc.get_map(CONFIG);
        (string_at(&held, "model"), string_at(&held, "effort"))
    }

    /// Writes what the agent runs on, keeping it: a pick is a fact of the
    /// conversation, and a client that connects reads it here.
    pub async fn set_config(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), RideError> {
        let held = self.doc.get_map(CONFIG);
        if string_at(&held, "model").as_deref() == model
            && string_at(&held, "effort").as_deref() == effort
        {
            return Ok(());
        }
        match model {
            Some(model) => held.insert("model", model).map_err(corrupt)?,
            None => held.delete("model").map_err(corrupt)?,
        };
        match effort {
            Some(effort) => held.insert("effort", effort).map_err(corrupt)?,
            None => held.delete("effort").map_err(corrupt)?,
        };
        self.doc.commit();
        Ok(())
    }

    /// What the document says the agent is doing.
    pub fn state(&self) -> Option<Status> {
        let held = string_at(&self.doc.get_map(STATE), "run")?;
        Some(match held.as_str() {
            "idle" => Status::Idle,
            "answering" => Status::Answering,
            "compacting" => Status::Compacting,
            "interrupted" => Status::Interrupted,
            _ => return None,
        })
    }

    /// Writes what the agent is doing, keeping it: a state is a fact of the
    /// conversation, and a process that stops mid-run leaves the last one it
    /// reached for the next process to read.
    pub async fn set_state(&self, status: &Status) -> Result<(), RideError> {
        let name = match status {
            Status::Idle => "idle",
            Status::Answering => "answering",
            Status::Compacting => "compacting",
            Status::Interrupted => "interrupted",
            // A failure names a reason, which is a record's to carry: what the
            // state says is that the run is not going on.
            Status::Failed(_) => "interrupted",
        };
        let held = self.doc.get_map(STATE);
        if string_at(&held, "run").as_deref() == Some(name) {
            return Ok(());
        }
        held.insert("run", name).map_err(corrupt)?;
        self.doc.commit();
        Ok(())
    }

    /// Where the message `id` stands in the inbox, when it is there.
    fn inbox_position(&self, id: &str) -> Option<usize> {
        inbox_position_of(&self.doc, id)
    }

    /// The conversation `snapshot` holds, migrated to the shape this version
    /// writes: what a document read from an older build needs before it can be
    /// drawn. Answers the bytes as they now stand.
    pub fn migrate(snapshot: &[u8], dir: impl AsRef<Path>) -> Result<Vec<u8>, RideError> {
        let doc = LoroDoc::new();
        doc.import(snapshot)
            .map_err(|err| RideError::Corrupt(format!("conversation snapshot: {err}")))?;
        migrate_sequence(&doc, Some(dir.as_ref()))?;
        doc.export(ExportMode::Snapshot)
            .map_err(|err| RideError::Corrupt(format!("conversation export: {err}")))
    }
    /// Applies the history the daemon sent since what is held, answering the
    /// version it landed at: what the sender holds, so a push can aim past it.
    pub fn apply(&self, update: &[u8]) -> Result<loro::VersionVector, RideError> {
        let landed = self.doc.import(update).map_err(corrupt)?;
        let mut vv = loro::VersionVector::new();
        for (peer, (_start, end)) in landed.success.iter() {
            vv.insert(*peer, *end);
        }
        Ok(vv)
    }
    /// The ops past `vv` as one update: what a peer holding `vv` still lacks.
    pub fn update_since(&self, vv: &loro::VersionVector) -> Option<Vec<u8>> {
        self.doc.export(loro::ExportMode::updates(vv)).ok()
    }
    /// The messages waiting in the conversation's inbox, oldest first: what
    /// this copy holds, the daemon's take-ins included as far as they came.
    pub fn inbox(&self) -> Vec<InboxEntry> {
        inbox_of(&self.doc)
    }
    /// How many entries the inbox holds: one read of the list's length, where
    /// reading them all would build the entries to count them.
    pub fn inbox_count(&self) -> usize {
        self.doc.get_list(INBOX).len()
    }
    /// Whether the message `id` still waits in this copy's inbox.
    pub fn inbox_holds(&self, id: &str) -> bool {
        inbox_position_of(&self.doc, id).is_some()
    }
    /// Takes the newest entry not yet taken out of the inbox, naming the
    /// entry and the history the removal wrote: none when every entry waits
    /// only for its take-in, or the inbox holds nothing. An entry taken is
    /// the agent's to answer, not this one's.
    pub fn inbox_take(&self) -> Result<Option<(InboxEntry, Vec<u8>)>, RideError> {
        let list = self.doc.get_list(INBOX);
        let mut entry = None;
        for at in (0..list.len()).rev() {
            let read = match list.get(at) {
                Some(loro::ValueOrContainer::Container(Container::Map(map))) => inbox_at(&map),
                _ => None,
            };
            if let Some(waiting) = read.filter(|entry| entry.taken.is_none()) {
                entry = Some((at, waiting));
                break;
            }
        }
        let Some((last, entry)) = entry else {
            return Ok(None);
        };
        let before = self.doc.state_vv();
        list.delete(last, 1).map_err(corrupt)?;
        self.doc.commit();
        let update = self
            .doc
            .export(ExportMode::updates(&before))
            .map_err(|err| RideError::Corrupt(format!("inbox update: {err}")))?;
        Ok(Some((entry, update)))
    }
    /// The tool results the record standing at `at` asked for, read by the
    /// places its calls name: the call and its result point at each other in
    /// the document, so a row's results cost the calls it made and nothing
    /// else — no walk of the conversation, and no index beside it.
    pub fn results_of(&self, at: usize) -> Vec<prompts::Model> {
        let Some(entry) = self.record_map_at(at) else {
            return Vec::new();
        };
        let Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(result_at))) = entry.get(CALL)
        else {
            return Vec::new();
        };
        usize::try_from(result_at)
            .ok()
            .and_then(|result_at| self.record_at(result_at))
            .into_iter()
            .collect()
    }

    /// The record standing at `at`, whole.
    pub fn record_at(&self, at: usize) -> Option<prompts::Model> {
        record_of(&self.record_map_at(at)?)
    }
    /// How many places the conversation holds, tool results among them: what
    /// a screen walks, and skips the ones it does not draw. One read of the
    /// list's length — the document already knows it.
    pub fn row_count(&self) -> usize {
        self.doc.get_list(PROMPTS).len()
    }
    /// The record whose body is being written, when one is: the place the
    /// writing map names, read as the record standing there. A screen told a
    /// token moved redraws that row alone, not the frame around it.
    pub fn writing(&self) -> Option<Uuid> {
        let map = self.doc.get_map(WRITING);
        if !matches!(
            map.get("writing"),
            Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
        ) {
            return None;
        }
        let at = match map.get("at") {
            Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(at))) => {
                usize::try_from(at).ok()?
            }
            _ => return None,
        };
        uuid_at(&self.record_map_at(at)?, ID)
    }
    /// The map the record standing at `at` is, or none when nothing does.
    fn record_map_at(&self, at: usize) -> Option<LoroMap> {
        match self.doc.get_list(PROMPTS).get(at)? {
            loro::ValueOrContainer::Container(Container::Map(entry)) => Some(entry),
            _ => None,
        }
    }
    /// Tells `wake` when record `id` changes, and when nothing else does.
    ///
    /// Subscribed to the record's own map, not the document: a screen with
    /// thirty rows open is thirty subscriptions that wake one row each, where
    /// one subscription on the document wakes all thirty to find out that
    /// none of them moved. A record the conversation does not hold is not
    /// watched, and the `None` says so.
    pub fn watch_record(
        &self,
        at: usize,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<loro::Subscription> {
        let map = self.record_map_at(at)?;
        Some(self.doc.subscribe(&map.id(), Arc::new(move |_| wake())))
    }
}

/// Appends `more` into the block a record is streaming, opening the next one
/// when the kind changes. The text container is held, not looked for: a token
/// goes into the thing it opened, and a token is most of what arrives.
fn append_text(
    open: &mut Open,
    kind: &str,
    more: &str,
    signature: Option<&str>,
) -> Result<(), RideError> {
    if open.kind != kind || open.block.is_none() {
        let blocks = open.record.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
        let entry = blocks.push_container(LoroMap::new()).map_err(corrupt)?;
        entry.insert("type", kind).map_err(corrupt)?;
        if let Some(signature) = signature {
            entry.insert(SIGNATURE, signature).map_err(corrupt)?;
        }
        open.block = Some(entry.ensure_mergeable_text(TEXT).map_err(corrupt)?);
        open.kind = kind.to_string();
    }
    let block = open.block.as_ref().expect("just opened");
    let at = block.len_unicode();
    block.insert(at, more).map_err(corrupt)
}

/// Writes `text` as the block's whole content, in the container that lets a
/// later write append to it rather than replace it.
fn put_text(entry: &LoroMap, text: &str) -> Result<(), RideError> {
    let held = entry.ensure_mergeable_text(TEXT).map_err(corrupt)?;
    let len = held.len_unicode();
    if len > 0 {
        held.delete(0, len).map_err(corrupt)?;
    }
    held.insert(0, text).map_err(corrupt)
}

/// One block, written into the map that holds it: its tag and what that
/// kind keeps. Nothing becomes JSON on the way — each field is the value
/// it is, so a field that moves is one op.
fn write_block(entry: &LoroMap, block: &ContentBlock) -> Result<(), RideError> {
    match block {
        ContentBlock::Text { text } => {
            entry.insert("type", "text").map_err(corrupt)?;
            put_text(entry, text)?;
        }
        ContentBlock::Thinking(Thinking { text, signature }) => {
            entry.insert("type", "thinking").map_err(corrupt)?;
            put_text(entry, text)?;
            match signature {
                Some(signature) => entry.insert("signature", signature.as_str()),
                None => entry.delete("signature"),
            }
            .map_err(corrupt)?;
        }
        ContentBlock::Image { source } => {
            entry.insert("type", "image").map_err(corrupt)?;
            let held = entry.ensure_mergeable_map("source").map_err(corrupt)?;
            match source {
                ImageSource::Url { url } => {
                    held.insert("type", "url").map_err(corrupt)?;
                    held.insert("url", url.as_str()).map_err(corrupt)?;
                }
                ImageSource::Base64 { media_type, data } => {
                    held.insert("type", "base64").map_err(corrupt)?;
                    held.insert("media_type", media_type.as_str())
                        .map_err(corrupt)?;
                    held.insert("data", data.as_str()).map_err(corrupt)?;
                }
            }
        }
        ContentBlock::ToolCall(ToolCall { id, name, input }) => {
            entry.insert("type", "tool_call").map_err(corrupt)?;
            entry.insert("id", id.as_str()).map_err(corrupt)?;
            entry.insert("name", name.as_str()).map_err(corrupt)?;
            put_data(entry, "input", input)?;
        }
        ContentBlock::ToolResult(result) => {
            entry.insert("type", "tool_result").map_err(corrupt)?;
            entry
                .insert("tool_use_id", result.tool_use_id.as_str())
                .map_err(corrupt)?;
            entry
                .insert("name", result.name.as_str())
                .map_err(corrupt)?;
            entry.insert("is_error", result.is_error).map_err(corrupt)?;
            put_blocks(entry, &result.content)?;
            for (key, at) in [
                ("started_at", result.started_at),
                ("ended_at", result.ended_at),
            ] {
                match at {
                    Some(at) => entry.insert(key, at.to_rfc3339()).map_err(corrupt)?,
                    None => entry.delete(key).map_err(corrupt)?,
                }
            }
        }
    }
    Ok(())
}

/// Writes `blocks` over the content a record's map holds: each a map of its
/// own, written where it stands, so a list that only gained an entry is the
/// entry it gained. Free of [`Conversation`] so a document being migrated can
/// be written before there is one.
fn put_blocks(map: &LoroMap, blocks: &[ContentBlock]) -> Result<(), RideError> {
    let kept: Vec<ContentBlock> = blocks.iter().filter_map(inline_image_dropped).collect();
    let content = map.ensure_mergeable_list(BLOCKS).map_err(corrupt)?;
    for (at, block) in kept.iter().enumerate() {
        match content.get(at) {
            Some(loro::ValueOrContainer::Container(Container::Map(held))) => {
                write_block(&held, block)?
            }
            _ => {
                let entry = content.push_container(LoroMap::new()).map_err(corrupt)?;
                write_block(&entry, block)?;
            }
        }
    }
    let held = content.len();
    if held > kept.len() {
        content
            .delete(kept.len(), held - kept.len())
            .map_err(corrupt)?;
    }
    Ok(())
}

/// Reads the conversation kept under `dir` into a fresh document: its
/// snapshot whole, then its log, a line each. This blocks — it is the work
/// [`Conversation::open`] keeps off the async pool — and returns the
/// document, and what it reached, which is where `kept` starts.
fn read_doc(dir: &Path) -> Result<(LoroDoc, bool), RideError> {
    let doc = LoroDoc::new();
    match std::fs::read(dir.join(SNAPSHOT)) {
        Ok(bytes) => {
            doc.import(&bytes)
                .map_err(|err| RideError::Corrupt(format!("conversation snapshot: {err}")))?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    // A log a former keeping left beside the snapshot is read in, and named
    // for the caller to fold away.
    let logged = std::fs::read(dir.join(UPDATES)).is_ok();
    if logged {
        import_log(&doc, &dir.join(UPDATES))?;
    }
    Ok((doc, logged))
}

/// Applies every line of `path` to `doc`: a line cut short is the one the
/// process died in, and what follows it. A line that will not decode or
/// import is said aloud — ops were dropped from the conversation — but the
/// reading still stops there, as a torn tail cannot be read past.
fn import_log(doc: &LoroDoc, path: &Path) -> Result<(), RideError> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    let mut number = 0usize;
    for line in raw.split(|byte| *byte == b'\n') {
        number += 1;
        if line.is_empty() {
            continue;
        }
        let Ok(update) = base64::engine::general_purpose::STANDARD.decode(line) else {
            eprintln!(
                "warning: {}: line {number} is not an update; the rest of the log is unread",
                path.display(),
            );
            break;
        };
        if let Err(err) = doc.import(&update) {
            eprintln!(
                "warning: {}: line {number} does not apply: {err}; the rest of the log is unread",
                path.display(),
            );
            break;
        }
    }
    Ok(())
}

/// Where the conversation was kept before a tool result was listed by its
/// call: the document holds its results in `order` still. Rewrites it in
/// place, and answers whether it did.
///
/// A result is a record like any other, so `order` holding one is the whole
/// of what tells the two keepings apart; nothing else in the document says
/// which it is. The rewrite is one write of the document's shape, done before
/// anything is read from it as one and nothing left half way: `order` becomes
/// the rows, and each call lists the results it answered.
///
/// The snapshot as it stood is kept beside the new one first — a migration
/// that went wrong is then a file away, not a conversation lost — and only
/// when no backup is there already, so a second open rewrites nothing.
/// Takes the marks a rewind left out of the document: nothing reads them.
///
/// A mark recorded where each message began, so a rewind could go back to it.
/// Rewind is gone — from the client, from the protocol, from the runtime — and
/// a mark is now a write per append that nothing reads, on a document every
/// side syncs. What a conversation keeps is what it is read by; this is not
/// Rewrites the conversation's sequence into the one shape this version
/// reads: every record an entry of one list, marked with whether it is a row.
///
/// Two shapes came before. The oldest listed every record in `order`, results
/// among the rows; the next listed rows alone and kept each call's results in
/// the call's own map, so reading the conversation back put them together with
/// a map lookup per record. Both become one list here, and the per-record
/// `results` go: nothing reads them any more.
///
/// The snapshot as it stood is kept beside the new one first, and only when no
/// Takes the marks a rewind left out of the document: nothing reads them.
fn drop_marks(doc: &LoroDoc, dir: Option<&Path>) -> Result<bool, RideError> {
    let marks = doc.get_list("marks");
    let len = marks.len();
    if len == 0 {
        return Ok(false);
    }
    backup_before_results(doc, dir)?;
    marks.delete(0, len).map_err(corrupt)?;
    doc.commit();
    Ok(true)
}

/// backup is there already, so a second open rewrites nothing.
fn migrate_sequence(doc: &LoroDoc, dir: Option<&Path>) -> Result<bool, RideError> {
    // A document of the shape this version writes has records of its own, and
    // nothing to migrate. An older one names them in `order`, in one of three
    // shapes, and that is what is read here.
    let prompts = doc.get_list(PROMPTS);
    let order = if prompts.len() > 0 {
        prompts.clone()
    } else {
        doc.get_list("order")
    };
    let shape = match order.get(0) {
        Some(loro::ValueOrContainer::Container(Container::Map(entry))) => {
            if entry.get("prompt").is_some() {
                // This entry carries the record's fields. Whether its content
                // is here or still in the map an older build kept it in says
                // which shape this is.
                if content_is_kept_apart(&entry, doc) {
                    Shape::Indexed
                } else {
                    return migrate_text(doc, dir);
                }
            } else if entry.get(META).is_some() {
                // A record whose fields sit under `meta` and content beside.
                Shape::Nested
            } else if entry.get(ID).is_some() {
                // A name and a row mark, with the record kept apart.
                Shape::Indexed
            } else {
                return Ok(false);
            }
        }
        Some(loro::ValueOrContainer::Value(loro::LoroValue::String(_))) => Shape::Ids,
        None => return Ok(false),
        _ => return Ok(false),
    };
    let ids = raw_order_ids(doc);
    if ids.is_empty() {
        return Ok(false);
    }
    backup_before_results(doc, dir)?;

    // Every record, in the order the conversation holds them: read the one
    // way a record is read, whether it was written flat or under `meta`.
    let held: Vec<prompts::Model> = ids
        .iter()
        .filter_map(|id| record_map_of(doc, id))
        .filter_map(|map| record_of(&map))
        .collect();

    let _ = shape;
    // The sequence an older document named its records in, the map it kept
    // them in, and its marks: none of it has a place in this shape, where a
    // record is where it stands and nothing names it from outside.
    for list in ["order", "prompts", "marks"] {
        let old = doc.get_list(list);
        let len = old.len();
        if len > 0 {
            old.delete(0, len).map_err(corrupt)?;
        }
    }
    doc.get_map("records").clear().map_err(corrupt)?;

    // The records as they stood, each written where it now stands.
    let prompts = doc.get_list(PROMPTS);
    for record in &held {
        let entry = prompts.push_container(LoroMap::new()).map_err(corrupt)?;
        put_fields(&entry, &row_of(record)?)?;
        put_blocks(&entry, content_of(record))?;
    }

    doc.commit();
    Ok(true)
}

/// Whether a record's content is still in the map an older build kept it in:
/// the entry names the record and holds none of its content.
fn content_is_kept_apart(entry: &LoroMap, doc: &LoroDoc) -> bool {
    let empty = match entry.get(BLOCKS) {
        None => true,
        Some(loro::ValueOrContainer::Container(Container::List(list))) => list.len() == 0,
        _ => false,
    };
    empty && doc.get_map("records").len() > 0
}

/// Gives every block's text the container a stream appends into: an older
/// write kept it as a plain field, and a reader that draws the answer reads
/// the container. Answers whether anything moved.
fn migrate_text(doc: &LoroDoc, dir: Option<&Path>) -> Result<bool, RideError> {
    let prompts = doc.get_list(PROMPTS);
    let mut moved = false;
    for at in 0..prompts.len() {
        let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = prompts.get(at) else {
            continue;
        };
        let Some(loro::ValueOrContainer::Container(Container::List(blocks))) = entry.get(BLOCKS)
        else {
            continue;
        };
        for index in 0..blocks.len() {
            let Some(loro::ValueOrContainer::Container(Container::Map(block))) = blocks.get(index)
            else {
                continue;
            };
            let Some(loro::ValueOrContainer::Value(loro::LoroValue::String(text))) =
                block.get(TEXT)
            else {
                continue;
            };
            if !moved {
                backup_before_results(doc, dir)?;
            }
            block.delete(TEXT).map_err(corrupt)?;
            let held = block.ensure_mergeable_text(TEXT).map_err(corrupt)?;
            held.insert(0, text.as_str()).map_err(corrupt)?;
            moved = true;
        }
    }
    if moved {
        doc.commit();
    }
    Ok(moved)
}

/// Which shape a document's sequence is in, before it is migrated.
#[allow(dead_code)]
enum Shape {
    /// A bare id per entry: the oldest shape.
    Ids,
    /// A name and a row mark, with the record kept under [`RECORDS`].
    Indexed,
    /// A record whose fields sit under [`META`], with its content beside.
    Nested,
}

/// Keeps the snapshot `doc` was read from beside it, before a rewrite: a
/// migration that went wrong is a file away, not a conversation lost. A
/// backup already there is left as it stands — an earlier migration's, and
/// the version that document was read from.
fn backup_before_results(doc: &LoroDoc, dir: Option<&Path>) -> Result<(), RideError> {
    // A copy read in memory has no file of its own to keep a backup beside.
    let Some(dir) = dir else {
        return Ok(());
    };
    let backup = dir.join(BACKUP_BEFORE_RESULTS);
    if backup.exists() {
        return Ok(());
    }
    // What the document was read from, when it is still on disk: the very
    // bytes the migration starts from. Exported from the document itself
    // otherwise — an older keeping's log folded in, and the files beside it
    // about to go.
    match std::fs::read(dir.join(SNAPSHOT)) {
        Ok(bytes) => {
            std::fs::write(&backup, bytes)?;
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let bytes = doc
                .export(ExportMode::Snapshot)
                .map_err(|err| RideError::Corrupt(format!("conversation export: {err}")))?;
            std::fs::write(&backup, bytes)?;
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
fn is_tool_result(record: &prompts::Model) -> bool {
    matches!(
        &record.prompt,
        super::Prompt::Provider(prompt) if prompt.role == ride_ai::Role::ToolResult
    )
}

/// The ids of the tool calls a record's content makes, when it makes any.
fn tool_calls_of(entry: &LoroMap) -> Option<Vec<String>> {
    let blocks = list_at(entry, BLOCKS)?;
    let mut calls = Vec::new();
    for at in 0..blocks.len() {
        let Some(loro::ValueOrContainer::Container(Container::Map(block))) = blocks.get(at) else {
            continue;
        };
        if string_at(&block, "type").as_deref() != Some("tool_call") {
            continue;
        }
        if let Some(id) = string_at(&block, "id") {
            calls.push(id);
        }
    }
    Some(calls)
}

/// Whether the record an element holds is one a screen draws. Its role says
/// it: a tool result is drawn inside the card of the call it answers.
fn row_at(entry: &LoroMap) -> bool {
    // The prompt sits on the record, or under `meta` in a document written
    // before that shape. Its role is what says whether a screen draws it.
    let prompt = map_at(entry, "prompt").or_else(|| {
        let meta = map_at(entry, META)?;
        map_at(&meta, "prompt")
    });
    match prompt {
        Some(prompt) => string_at(&prompt, "role").as_deref() != Some("tool_result"),
        None => true,
    }
}

/// The ids a document's sequence holds, in either shape: an entry that is a
/// map names its id, and one that is a bare string is an id. A document read
/// before it is migrated still has the older shape, and the migration itself
/// reads it with this.
fn raw_order_ids(doc: &LoroDoc) -> Vec<String> {
    // The sequence an older document keeps its records in. A document of the
    // shape this version writes has no such list, and its ids are read from
    // the records themselves.
    let order = doc.get_list("order");
    let mut ids = Vec::with_capacity(order.len());
    for at in 0..order.len() {
        match order.get(at) {
            Some(loro::ValueOrContainer::Value(loro::LoroValue::String(id))) => {
                ids.push(id.to_string())
            }
            Some(loro::ValueOrContainer::Container(Container::Map(entry))) => {
                if let Some(loro::ValueOrContainer::Value(loro::LoroValue::String(id))) =
                    entry.get(ID)
                {
                    ids.push(id.to_string());
                }
            }
            _ => {}
        }
    }
    ids
}

fn record_map_of(doc: &LoroDoc, id: &str) -> Option<LoroMap> {
    match doc.get_map("records").get(id)? {
        loro::ValueOrContainer::Container(Container::Map(map)) => Some(map),
        _ => None,
    }
}

// ---- reading the document as what it holds ----
//
// The document keeps a record's fields where they are: a string as a string, a
// number as a number, a nested object as a map, a list as a list. Writing one
// already puts it there that way.
//
// Reading one went through `serde_json::Value`: the document flattened into a
// generic tree, then the tree parsed back into the struct it came from. Both
// sides of that trip are types this crate owns, so the tree carried nothing
// the structure did not — it was a copy of the record, made and unmade on
// every read. A row is read once per frame on the screen's own thread while an
// answer streams, so that copy was the cost of a frame.

/// The text `key` holds, when it holds text.
fn string_at(map: &LoroMap, key: &str) -> Option<String> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::String(text)) => Some(text.to_string()),
        loro::ValueOrContainer::Container(Container::Text(text)) => Some(text.to_string()),
        _ => None,
    }
}

/// The number `key` holds, when it holds one.
fn u32_at(map: &LoroMap, key: &str) -> Option<u32> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::I64(n)) => u32::try_from(n).ok(),
        loro::ValueOrContainer::Value(loro::LoroValue::Double(n)) => {
            (n >= 0.0 && n <= u32::MAX as f64).then_some(n as u32)
        }
        _ => None,
    }
}

/// The uuid `key` holds, when it holds one.
fn uuid_at(map: &LoroMap, key: &str) -> Option<Uuid> {
    Uuid::parse_str(&string_at(map, key)?).ok()
}

/// The instant `key` holds, when it holds one this crate wrote.
fn time_at(map: &LoroMap, key: &str) -> Option<DateTime<Utc>> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::String(text)) => {
            DateTime::parse_from_rfc3339(&text)
                .ok()
                .map(|at| at.with_timezone(&Utc))
        }
        // A `chrono` time may also be kept as the parts it is made of.
        loro::ValueOrContainer::Container(Container::Map(parts)) => {
            let seconds = u32_at(&parts, "secs")? as i64;
            let nanos = u32_at(&parts, "nanos").unwrap_or(0);
            DateTime::<Utc>::from_timestamp(seconds, nanos)
        }
        _ => None,
    }
}

/// The map `key` holds, when it holds a map.
fn map_at(map: &LoroMap, key: &str) -> Option<LoroMap> {
    match map.get(key)? {
        loro::ValueOrContainer::Container(Container::Map(inner)) => Some(inner),
        _ => None,
    }
}

/// The list `key` holds, when it holds a list.
fn list_at(map: &LoroMap, key: &str) -> Option<LoroList> {
    match map.get(key)? {
        loro::ValueOrContainer::Container(Container::List(list)) => Some(list),
        _ => None,
    }
}

/// What the sender of a record was, from the map that holds it.
fn sender_of(meta: &LoroMap) -> Option<SenderInfo> {
    let sender = map_at(meta, "sender")?;
    // The sender is `from` — a map carrying its own tag — beside when it was
    // sent: the shape the record's own serialisation has.
    let from = map_at(&sender, "from")?;
    Some(SenderInfo {
        from: sender_from(&from)?,
        sent_at: time_at(&sender, "sent_at")?,
    })
}

/// The sender a map names, by the tag it carries.
fn sender_from(sender: &LoroMap) -> Option<Sender> {
    Some(match string_at(sender, "kind")?.as_str() {
        "client" => Sender::Client {
            connect_id: string_at(sender, "connect_id")?,
        },
        "agent" => Sender::Agent {
            name: string_at(sender, "name")?,
        },
        "report" => Sender::Report {
            name: string_at(sender, "name")?,
        },
        "anonymous" => Sender::Anonymous,
        "channel" => Sender::Channel {
            channel: string_at(sender, "channel")?,
            conversation: string_at(sender, "conversation")?,
            from: string_at(sender, "from")?,
            display: string_at(sender, "display"),
            tips: string_at(sender, "tips"),
        },
        _ => return None,
    })
}

/// The state a record is in, from the tag it carries; done when it carries
/// none, which is what a record written before the field means.
fn state_at(meta: &LoroMap) -> State {
    match string_at(meta, "state").as_deref() {
        Some("writing") => State::Writing,
        Some("cut") => State::Cut,
        _ => State::Done,
    }
}

/// A record as its own map holds it: its fields, then its content. A control
/// or a notice carries its content in its fields and has none of its own.
fn record_of(map: &LoroMap) -> Option<prompts::Model> {
    // A record is one map: its fields and its content sit together. A document
    // written before that shape keeps its fields under `meta` and its content
    // beside them, on the record — so the fields are read from where they are
    // and the content from where it is, and neither is looked for twice.
    let fields = map_at(map, META).unwrap_or_else(|| map.clone());
    let mut model = prompts::Model {
        id: uuid_at(&fields, "id")?,
        parent_id: uuid_at(&fields, "parent_id"),
        created_at: time_at(&fields, "created_at")?,
        sender: sender_of(&fields),
        prompt: prompt_of(&fields)?,
        input_tokens: u32_at(&fields, "input_tokens"),
        output_tokens: u32_at(&fields, "output_tokens"),
        cache_read_tokens: u32_at(&fields, "cache_read_tokens"),
        cache_write_tokens: u32_at(&fields, "cache_write_tokens"),
        state: state_at(&fields),
        thinking_started_at: time_at(&fields, "thinking_started_at"),
        thinking_ended_at: time_at(&fields, "thinking_ended_at"),
    };
    if let Some(content) = content_mut(&mut model.prompt) {
        // The blocks are the record's own, whether the fields sat under `meta`
        // or on the record itself.
        *content = blocks_of(map);
    }
    Some(model)
}

/// The prompt a record holds: which kind it is, from the tag its meta carries,
/// and what that kind keeps.
fn prompt_of(map: &LoroMap) -> Option<super::Prompt> {
    let prompt = map_at(map, "prompt")?;
    let kind = string_at(&prompt, "kind")?;
    Some(match kind.as_str() {
        "provider" => super::Prompt::Provider(ride_ai::Prompt {
            role: role_at(&prompt)?,
            content: blocks_of(map),
        }),
        "compaction" => super::Prompt::Compaction(super::Compaction {
            content: blocks_of(map),
        }),
        "notice" => super::Prompt::Notice(notice_of(&prompt)?),
        "control" => super::Prompt::Control(super::Control {
            action: control_action(&prompt)?,
            content: blocks_of(map),
        }),
        _ => return None,
    })
}

/// The notice a record carries: which it is, and what it says.
fn notice_of(prompt: &LoroMap) -> Option<super::Notice> {
    Some(match string_at(prompt, "notice")?.as_str() {
        "interrupted" => super::Notice::Interrupted,
        "failed" => super::Notice::Failed {
            message: string_at(prompt, "message").unwrap_or_default(),
        },
        _ => return None,
    })
}

/// What a control asked the agent to do.
fn control_action(prompt: &LoroMap) -> Option<super::ControlAction> {
    Some(match string_at(prompt, "action")?.as_str() {
        "story_start" => super::ControlAction::StoryStart,
        "story_continue" => super::ControlAction::StoryContinue,
        "story_advance" => super::ControlAction::StoryAdvance,
        "script_updated" => super::ControlAction::ScriptUpdated,
        _ => return None,
    })
}

/// The role a provider prompt was sent with.
fn role_at(prompt: &LoroMap) -> Option<ride_ai::Role> {
    Some(match string_at(prompt, "role")?.as_str() {
        "user" => ride_ai::Role::User,
        "assistant" => ride_ai::Role::Assistant,
        "tool" | "tool_result" => ride_ai::Role::ToolResult,
        "system" => ride_ai::Role::System,
        _ => return None,
    })
}

/// The field `key` the record `map` holds, when it holds one.
fn field_data(map: &LoroMap, key: &str) -> Option<serde_json::Value> {
    match map.get(META)? {
        loro::ValueOrContainer::Container(Container::Map(meta)) => meta.get(key).map(read_data),
        _ => None,
    }
}

/// A record's fields as one JSON object, its content left out for the blocks
/// it keeps of its own.
fn row_of(
    record: &prompts::Model,
) -> Result<serde_json::Map<String, serde_json::Value>, RideError> {
    let mut meta = record.clone();
    if let Some(content) = content_mut(&mut meta.prompt) {
        content.clear();
    }
    match serde_json::to_value(meta)? {
        serde_json::Value::Object(fields) => Ok(fields),
        _ => Ok(serde_json::Map::new()),
    }
}

/// Writes `fields` into `map`, a key each, skipping the ones it holds already
/// and dropping the ones the data no longer has.
fn put_fields(
    map: &LoroMap,
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), RideError> {
    let mut held = Vec::new();
    map.for_each(|key, _| held.push(key.to_string()));
    for (key, value) in fields {
        put_data(map, key, value)?;
    }
    for key in held {
        if !fields.contains_key(&key) {
            map.delete(&key).map_err(corrupt)?;
        }
    }
    Ok(())
}

/// Writes `value` where `map` keeps `key`: an object a map of its own, an
/// array a list, anything else the value it is. Nothing is kept as JSON text,
/// so a field that moves is one op and a reader takes only what it needs.
fn put_data(map: &LoroMap, key: &str, value: &serde_json::Value) -> Result<(), RideError> {
    match value {
        serde_json::Value::Object(fields) => {
            let child = map.ensure_mergeable_map(key).map_err(corrupt)?;
            put_fields(&child, fields)
        }
        serde_json::Value::Array(items) => {
            let child = map.ensure_mergeable_list(key).map_err(corrupt)?;
            put_list(&child, items)
        }
        _ => {
            let value = loro::LoroValue::from(value.clone());
            if !matches!(map.get(key), Some(loro::ValueOrContainer::Value(held)) if held == value) {
                map.insert(key, value).map_err(corrupt)?;
            }
            Ok(())
        }
    }
}

/// Pushes `item` onto `list`: an object a map of its own, anything else the
/// value it is.
fn push_data(list: &LoroList, item: &serde_json::Value) -> Result<(), RideError> {
    match item {
        serde_json::Value::Object(fields) => {
            let child = list.push_container(LoroMap::new()).map_err(corrupt)?;
            put_fields(&child, fields)
        }
        serde_json::Value::Array(items) => {
            let child = list.push_container(LoroList::new()).map_err(corrupt)?;
            put_list(&child, items)
        }
        _ => list
            .push(loro::LoroValue::from(item.clone()))
            .map_err(corrupt),
    }
}

/// Writes `items` over what `list` holds, entry by entry: an entry both have
/// is merged where it stands, and only what differs is inserted or dropped.
/// A list is never replaced whole, so a client reads the entry that moved.
fn put_list(list: &LoroList, items: &[serde_json::Value]) -> Result<(), RideError> {
    for (at, item) in items.iter().enumerate() {
        match (list.get(at), item) {
            (
                Some(loro::ValueOrContainer::Container(Container::Map(child))),
                serde_json::Value::Object(fields),
            ) => put_fields(&child, fields)?,
            (Some(loro::ValueOrContainer::Value(held)), item)
                if held == loro::LoroValue::from(item.clone()) => {}
            (Some(_), item) => {
                list.delete(at, 1).map_err(corrupt)?;
                insert_data(list, at, item)?;
            }
            (None, item) => push_data(list, item)?,
        }
    }
    let held = list.len();
    if held > items.len() {
        list.delete(items.len(), held - items.len())
            .map_err(corrupt)?;
    }
    Ok(())
}

/// Puts `item` at `at`: an object a map of its own, anything else the value
/// it is.
fn insert_data(list: &LoroList, at: usize, item: &serde_json::Value) -> Result<(), RideError> {
    match item {
        serde_json::Value::Object(fields) => {
            let child = list.insert_container(at, LoroMap::new()).map_err(corrupt)?;
            put_fields(&child, fields)
        }
        serde_json::Value::Array(items) => {
            let child = list
                .insert_container(at, LoroList::new())
                .map_err(corrupt)?;
            put_list(&child, items)
        }
        _ => list
            .insert(at, loro::LoroValue::from(item.clone()))
            .map_err(corrupt),
    }
}

/// The data `map` holds, as the structure it was written from.
fn data_of(map: &LoroMap) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    map.for_each(|key, value| {
        object.insert(key.to_string(), read_data(value));
    });
    serde_json::Value::Object(object)
}

/// The data a container or a value holds, as far as it goes.
fn read_data(value: loro::ValueOrContainer) -> serde_json::Value {
    match value {
        loro::ValueOrContainer::Value(value) => serde_json::Value::from(value),
        loro::ValueOrContainer::Container(Container::Map(map)) => data_of(&map),
        loro::ValueOrContainer::Container(Container::List(list)) => serde_json::Value::Array(
            (0..list.len())
                .filter_map(|at| list.get(at))
                .map(read_data)
                .collect(),
        ),
        loro::ValueOrContainer::Container(Container::Text(text)) => {
            serde_json::Value::String(text.to_string())
        }
        loro::ValueOrContainer::Container(_) => serde_json::Value::Null,
    }
}

/// `block` as it may be written: unchanged unless it carries an inline image,
/// which the document never keeps.
fn inline_image_dropped(block: &ContentBlock) -> Option<ContentBlock> {
    match block {
        ContentBlock::Image {
            source: ImageSource::Base64 { .. },
        } => None,
        ContentBlock::ToolResult(result) => {
            let content: Vec<ContentBlock> = result
                .content
                .iter()
                .filter_map(inline_image_dropped)
                .collect();
            Some(ContentBlock::ToolResult(ToolResult {
                content,
                ..result.clone()
            }))
        }
        other => Some(other.clone()),
    }
}

/// The blocks a record's content holds; a control or a notice keeps its
/// content in its fields and has none of its own.
fn content_of(record: &prompts::Model) -> &[ContentBlock] {
    match &record.prompt {
        super::Prompt::Provider(prompt) => &prompt.content,
        super::Prompt::Compaction(compaction) => &compaction.content,
        super::Prompt::Control(_) | super::Prompt::Notice(_) => &[],
    }
}

/// The content a record holds: the blocks it closed, and the block it is
/// writing when one is open.
/// One block of a record's content, from the map it is kept in.
fn block_of(value: loro::ValueOrContainer) -> Option<ContentBlock> {
    let loro::ValueOrContainer::Container(Container::Map(block)) = value else {
        return None;
    };
    Some(match string_at(&block, "type")?.as_str() {
        "text" => ContentBlock::Text {
            text: block_text(&block),
        },
        "image" => ContentBlock::Image {
            source: image_source(&block)?,
        },
        "thinking" => ContentBlock::Thinking(Thinking {
            text: block_text(&block),
            signature: string_at(&block, "signature"),
        }),
        "tool_call" | "tool_use" => ContentBlock::ToolCall(ToolCall {
            id: string_at(&block, "id")?,
            name: string_at(&block, "name")?,
            input: json_at(&block, "input").unwrap_or(serde_json::Value::Null),
        }),
        "tool_result" => ContentBlock::ToolResult(tool_result_of(&block)?),
        _ => return None,
    })
}

/// Where an image block's pixels are: a reference, or the bytes themselves.
fn image_source(block: &LoroMap) -> Option<ImageSource> {
    let source = map_at(block, "source")?;
    Some(match string_at(&source, "type")?.as_str() {
        "url" => ImageSource::Url {
            url: string_at(&source, "url")?,
        },
        "base64" => ImageSource::Base64 {
            media_type: string_at(&source, "media_type")?,
            data: string_at(&source, "data")?,
        },
        _ => return None,
    })
}

/// What a call answered, with the blocks it answered in.
fn tool_result_of(block: &LoroMap) -> Option<ToolResult> {
    Some(ToolResult {
        tool_use_id: string_at(block, "tool_use_id")?,
        name: string_at(block, "name")?,
        // A result's blocks are kept where every record keeps its content:
        // written by the same walk, read by the same key.
        content: blocks_of(block),
        is_error: matches!(
            block.get("is_error"),
            Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
        ),
        started_at: time_at(block, "started_at"),
        ended_at: time_at(block, "ended_at"),
    })
}

/// The JSON value `key` holds, made from the values the document keeps.
///
/// One field is JSON and stays JSON: a tool call's arguments are whatever the
/// model wrote, a shape this crate does not know. It is still read from the
/// document's own map rather than from a copy of the whole record.
fn json_at(map: &LoroMap, key: &str) -> Option<serde_json::Value> {
    map.get(key).map(read_data)
}

fn blocks_of(map: &LoroMap) -> Vec<ContentBlock> {
    // Each block is a map the document holds: what it is, from its tag, and
    // what that kind keeps. Read here rather than through a generic tree, for
    // the same reason the record is.
    let mut content: Vec<ContentBlock> = list_at(map, BLOCKS)
        .map(|list| {
            (0..list.len())
                .filter_map(|at| list.get(at))
                .filter_map(block_of)
                .collect()
        })
        .unwrap_or_default();
    match text_of(map, TAIL).as_deref() {
        Some("text") => content.push(ContentBlock::Text {
            text: text_container(map)
                .map(|text| text.to_string())
                .unwrap_or_default(),
        }),
        Some("thinking") => content.push(ContentBlock::Thinking(Thinking {
            text: text_container(map)
                .map(|text| text.to_string())
                .unwrap_or_default(),
            signature: text_of(map, SIGNATURE).filter(|held| !held.is_empty()),
        })),
        _ => {}
    }
    content
}

/// The text a record is writing, when it has one.

/// What a block says: the container a stream appends into, or the plain field
/// an older write kept it as. A migration reads the second and writes the
/// first, so neither shape is read twice.
fn block_text(map: &LoroMap) -> String {
    match map.get(TEXT) {
        Some(loro::ValueOrContainer::Container(Container::Text(text))) => text.to_string(),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::String(text))) => text.to_string(),
        _ => String::new(),
    }
}

fn text_container(map: &LoroMap) -> Option<LoroText> {
    match map.get(TEXT)? {
        loro::ValueOrContainer::Container(Container::Text(text)) => Some(text),
        _ => None,
    }
}

/// The whole conversation, oldest first: each row with the tool results its
/// call returned behind it, as `order` and the rows' `results` put it
/// together.
fn entries_of(doc: &LoroDoc) -> Vec<prompts::Model> {
    let prompts = doc.get_list(PROMPTS);
    (0..prompts.len())
        .filter_map(|at| match prompts.get(at)? {
            loro::ValueOrContainer::Container(Container::Map(entry)) => record_of(&entry),
            _ => None,
        })
        .collect()
}

fn logs_of(doc: &LoroDoc) -> Vec<LogEntry> {
    let serde_json::Value::Array(items) =
        serde_json::Value::from(doc.get_list(LOGS).get_deep_value())
    else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| serde_json::from_value(item).ok())
        .collect()
}

/// The persona the document holds.
fn persona_of(doc: &LoroDoc) -> Option<crate::ride::self_state::PersonaState> {
    let map = doc.get_map(PERSONA_STATE);
    if map.len() == 0 {
        return None;
    }
    serde_json::from_value(serde_json::Value::from(map.get_deep_value())).ok()
}

/// The memory nodes the document holds, by name.
fn memory_of(doc: &LoroDoc) -> Vec<crate::ride::self_state::MemoryNode> {
    let serde_json::Value::Object(map) =
        serde_json::Value::from(doc.get_map(MEMORY_TREE).get_deep_value())
    else {
        return Vec::new();
    };
    let mut nodes: Vec<crate::ride::self_state::MemoryNode> = map
        .values()
        .filter_map(|value| serde_json::from_value(value.clone()).ok())
        .collect();
    nodes.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    nodes
}

/// The cast the document holds, in its order.
fn characters_of(doc: &LoroDoc) -> Vec<characters::Model> {
    let serde_json::Value::Object(map) =
        serde_json::Value::from(doc.get_map(CAST).get_deep_value())
    else {
        return Vec::new();
    };
    let mut cards: Vec<characters::Model> = map
        .values()
        .filter_map(|value| serde_json::from_value(value.clone()).ok())
        .collect();
    cards.sort_by(|left, right| {
        (left.position, left.created_at).cmp(&(right.position, right.created_at))
    });
    cards
}

/// The content a prompt carries, for the row being written into; a control
/// or a notice never is.
fn content_mut(prompt: &mut super::Prompt) -> Option<&mut Vec<ContentBlock>> {
    match prompt {
        super::Prompt::Provider(prompt) => Some(&mut prompt.content),
        super::Prompt::Compaction(compaction) => Some(&mut compaction.content),
        super::Prompt::Control(_) | super::Prompt::Notice(_) => None,
    }
}

/// The string `map` holds under `key`, when it holds one.
fn text_of(map: &loro::LoroMap, key: &str) -> Option<String> {
    match map.get(key)? {
        loro::ValueOrContainer::Value(loro::LoroValue::String(held)) => Some(held.to_string()),
        _ => None,
    }
}

/// One inbox entry written into `map`, a field each: the content is the
/// blocks it carries, written by the same walk that writes a record's.
fn write_inbox(map: &LoroMap, entry: &InboxEntry) -> Result<(), RideError> {
    map.insert("id", entry.id.to_string().as_str())
        .map_err(corrupt)?;
    map.insert("role", role_name(entry.role)).map_err(corrupt)?;
    map.insert("sent_at", entry.sent_at.to_rfc3339())
        .map_err(corrupt)?;
    match entry.control {
        Some(action) => map.insert("control", action.name()).map_err(corrupt)?,
        None => map.delete("control").map_err(corrupt)?,
    };
    match entry.taken {
        Some(at) => map.insert("taken", at.to_rfc3339()).map_err(corrupt)?,
        None => {
            map.delete("taken").map_err(corrupt)?;
        }
    };
    put_blocks(map, &entry.content)
}

/// The name a role travels under, in a record and in an inbox entry alike.
fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::ToolResult => "tool_result",
    }
}

/// The role a name stands for; an entry written before roles were kept is a
/// user's message, which is what the inbox held then.
fn role_of(map: &LoroMap) -> Option<Role> {
    match string_at(map, "role")?.as_str() {
        "user" => Some(Role::User),
        "tool_result" => Some(Role::ToolResult),
        "assistant" => Some(Role::Assistant),
        "system" => Some(Role::System),
        _ => None,
    }
}

/// One inbox entry read from the map that holds it, a field each.
fn inbox_at(map: &LoroMap) -> Option<InboxEntry> {
    Some(InboxEntry {
        id: uuid_at(map, "id")?,
        // An entry written before the field was kept is a user's message.
        role: role_of(map).unwrap_or(Role::User),
        control: string_at(map, "control").and_then(|name| control_named(&name)),
        content: blocks_of(map),
        sent_at: time_at(map, "sent_at")?,
        taken: time_at(map, "taken"),
    })
}

/// The control a name stands for.
fn control_named(name: &str) -> Option<ride_agent::ControlAction> {
    Some(match name {
        "story_start" => ride_agent::ControlAction::StoryStart,
        "story_continue" => ride_agent::ControlAction::StoryContinue,
        "story_advance" => ride_agent::ControlAction::StoryAdvance,
        "script_updated" => ride_agent::ControlAction::ScriptUpdated,
        _ => return None,
    })
}

/// The inbox `doc` holds, oldest first.
fn inbox_of(doc: &LoroDoc) -> Vec<InboxEntry> {
    let list = doc.get_list(INBOX);
    (0..list.len())
        .filter_map(|at| match list.get(at) {
            Some(loro::ValueOrContainer::Container(Container::Map(map))) => inbox_at(&map),
            _ => None,
        })
        .collect()
}

/// Where the message `id` stands in `doc`'s inbox, when it is there.
fn inbox_position_of(doc: &LoroDoc, id: &str) -> Option<usize> {
    let list = doc.get_list(INBOX);
    (0..list.len()).position(|at| {
        matches!(
            list.get(at),
            Some(loro::ValueOrContainer::Container(Container::Map(map)))
                if inbox_at(&map).is_some_and(|entry| entry.id.to_string() == id)
        )
    })
}

fn corrupt(err: loro::LoroError) -> RideError {
    RideError::Corrupt(format!("conversation: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_runtime::{Prompt, State};
    use ride_ai::{ContentBlock, Role};

    /// A diff past one frame, owed by two peers, crosses as pieces that lose
    /// nothing and repeat nothing: a copy standing at the base reaches the
    /// whole of what this side holds by applying them in order.
    #[test]
    fn a_large_multi_peer_diff_crosses_whole_in_pieces() {
        let empty = LoroDoc::new();
        let server = Conversation::open_snapshot(&empty.export(ExportMode::Snapshot).unwrap())
            .expect("a conversation");
        let doc = server.document();
        doc.set_peer_id(1).unwrap();
        let text = doc.get_text("answer");
        text.insert(0, &"b".repeat(1024)).unwrap();
        doc.commit();
        let base = doc.oplog_vv();
        let base_snapshot = doc.export(ExportMode::Snapshot).unwrap();

        // Each peer writes a long answer of its own, a token-sized op at a
        // time, the way a streamed answer lands.
        for _ in 0..300 {
            text.insert(0, &"s".repeat(2048)).unwrap();
            doc.commit();
        }
        let client = LoroDoc::new();
        client.import(&base_snapshot).unwrap();
        client.set_peer_id(2).unwrap();
        let theirs = client.get_text("answer");
        for _ in 0..300 {
            theirs.insert(0, &"c".repeat(2048)).unwrap();
            client.commit();
        }
        doc.import(&client.export(ExportMode::updates(&base)).unwrap())
            .unwrap();

        let pieces = server.updates_since(&base);
        assert!(
            pieces.len() > 1,
            "a diff past a frame is more than one piece"
        );
        let whole = doc.export(ExportMode::updates(&base)).unwrap();
        assert!(whole.len() > FRAME_BYTES);
        let sent: usize = pieces.iter().map(Vec::len).sum();
        assert!(sent < whole.len() * 2, "pieces do not repeat the diff");
        for piece in &pieces {
            assert!(piece.len() <= FRAME_BYTES, "each piece fits a frame");
        }

        let copy = LoroDoc::new();
        copy.import(&base_snapshot).unwrap();
        for piece in &pieces {
            copy.import(piece).unwrap();
        }
        assert_eq!(copy.oplog_vv(), doc.oplog_vv(), "no op is left behind");
        assert_eq!(
            copy.get_text("answer").to_string(),
            doc.get_text("answer").to_string(),
        );
    }

    /// The rows `doc` lists, by the tag each record carries: a tool result is
    /// drawn inside its call's card and is not one.
    fn rows_of(doc: &LoroDoc) -> Vec<u128> {
        let order = doc.get_list(PROMPTS);
        (0..order.len())
            .filter_map(|at| match order.get(at)? {
                loro::ValueOrContainer::Container(Container::Map(entry)) if row_at(&entry) => {
                    uuid_at(&entry, "id").map(|id| id.as_u128())
                }
                _ => None,
            })
            .collect()
    }

    /// Every record id `doc` lists, oldest first.
    fn ids_of(doc: &LoroDoc) -> Vec<u128> {
        let order = doc.get_list(PROMPTS);
        (0..order.len())
            .filter_map(|at| match order.get(at)? {
                loro::ValueOrContainer::Container(Container::Map(entry)) => {
                    uuid_at(&entry, "id").map(|id| id.as_u128())
                }
                _ => None,
            })
            .collect()
    }

    fn record(n: u128) -> prompts::Model {
        prompts::Model {
            id: Uuid::from_u128(n),
            parent_id: None,
            created_at: DateTime::<Utc>::from_timestamp_millis(n as i64).unwrap(),
            sender: None,
            prompt: Prompt::Provider(ride_ai::Prompt::new(
                Role::User,
                vec![ContentBlock::Text {
                    text: format!("record {n}"),
                }],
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

    /// The same record, counted as a provider reported it.
    fn counted(n: u128, input: u32, output: u32, state: State) -> prompts::Model {
        prompts::Model {
            input_tokens: Some(input),
            output_tokens: Some(output),
            state,
            ..record(n)
        }
    }

    /// The same record, its prompt a tool result under `parent`.
    /// An answer that asks for the tool `call`: one tool call in its content.
    fn a_call(n: u128, call: &str) -> prompts::Model {
        prompts::Model {
            id: Uuid::from_u128(n),
            prompt: Prompt::Provider(ride_ai::Prompt::new(
                Role::Assistant,
                vec![ContentBlock::ToolCall(ToolCall {
                    id: call.into(),
                    name: "bash".into(),
                    input: serde_json::json!({ "command": "echo hi" }),
                })],
            )),
            ..record(n)
        }
    }

    /// What `call` answered: the result that names it.
    fn an_answer(n: u128, call: &str) -> prompts::Model {
        prompts::Model {
            id: Uuid::from_u128(n),
            prompt: Prompt::Provider(ride_ai::Prompt::new(
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: call.into(),
                    name: "bash".into(),
                    content: vec![ContentBlock::Text {
                        text: "output".into(),
                    }],
                    is_error: false,
                    started_at: None,
                    ended_at: None,
                })],
            )),
            ..record(n)
        }
    }

    /// The result of the call `tool_use_id`, as the run appends it while the
    /// call is still going.
    fn writing_result(
        tool_use_id: &str,
        name: &str,
        at: chrono::DateTime<chrono::Utc>,
    ) -> prompts::Model {
        let mut record = record(3);
        record.prompt = Prompt::Provider(ride_ai::Prompt::new(
            Role::ToolResult,
            vec![ContentBlock::ToolResult(ride_ai::ToolResult {
                tool_use_id: tool_use_id.into(),
                name: name.into(),
                content: Vec::new(),
                is_error: false,
                started_at: Some(at),
                ended_at: None,
            })],
        ));
        record.state = State::Writing;
        record
    }

    fn tool_result(n: u128, parent: u128) -> prompts::Model {
        prompts::Model {
            id: Uuid::from_u128(n),
            parent_id: Some(Uuid::from_u128(parent)),
            prompt: Prompt::Provider(ride_ai::Prompt::new(
                Role::ToolResult,
                vec![ContentBlock::Text {
                    text: format!("result {n}"),
                }],
            )),
            ..record(n)
        }
    }

    /// A tool call's result is a record of its own, at its own place, from
    /// the moment the call starts: what it prints is written there as it
    /// comes, so a screen draws the call that has not answered yet from the
    /// conversation itself.
    #[tokio::test]
    async fn a_running_call_keeps_what_it_prints_where_its_result_stands() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        conversation.append(&record(1)).await.unwrap();
        let mut answer = record(2);
        answer.prompt = Prompt::Provider(ride_ai::Prompt::new(
            Role::Assistant,
            vec![ContentBlock::ToolCall(ride_ai::ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                input: serde_json::json!({}),
            })],
        ));
        conversation.append(&answer).await.unwrap();
        let at = chrono::Utc::now();
        conversation
            .append(&writing_result("c1", "bash", at))
            .await
            .unwrap();
        assert!(
            conversation.draft_output("c1", "one ").unwrap(),
            "the open record takes what its call printed"
        );
        assert!(
            !conversation.draft_output("c2", "not mine").unwrap(),
            "a chunk of another call is not this record's"
        );
        conversation.draft_output("c1", "two").unwrap();

        // The place the call names holds the result, and it already carries
        // what the call printed while it runs.
        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        let results = view.results_of(1);
        assert_eq!(results.len(), 1, "the call names the result it is getting");
        let Prompt::Provider(prompt) = &results[0].prompt else {
            panic!("a result is a provider prompt");
        };
        let [ContentBlock::ToolResult(result)] = &prompt.content[..] else {
            panic!("what it holds is the result: {:?}", prompt.content);
        };
        assert_eq!(
            result.content,
            vec![ContentBlock::Text {
                text: "one two".into()
            }],
            "what the call printed is what its record says, as it comes"
        );
        assert_eq!(results[0].state, State::Writing, "the call is still going");
    }

    /// A tool result's blocks are written by the same walk that writes a
    /// record's, and read back by the same key: the answer a call gave is
    /// what its result holds, once the document is read again.
    #[tokio::test]
    async fn a_result_keeps_what_it_answered() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        conversation.append(&record(1)).await.unwrap();
        let mut answer = record(2);
        answer.prompt = Prompt::Provider(ride_ai::Prompt::new(
            Role::Assistant,
            vec![ContentBlock::ToolCall(ride_ai::ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                input: serde_json::json!({}),
            })],
        ));
        conversation.append(&answer).await.unwrap();
        let mut result = tool_result(3, 2);
        result.prompt = Prompt::Provider(ride_ai::Prompt::new(
            Role::ToolResult,
            vec![ContentBlock::ToolResult(ride_ai::ToolResult {
                tool_use_id: "c1".into(),
                name: "bash".into(),
                content: vec![ContentBlock::Text {
                    text: "the output".into(),
                }],
                is_error: false,
                started_at: None,
                ended_at: None,
            })],
        ));
        conversation.append(&result).await.unwrap();

        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        let held = view.record_at(2).expect("the result record");
        let Prompt::Provider(prompt) = &held.prompt else {
            panic!("a result is a provider prompt");
        };
        let [ContentBlock::ToolResult(result)] = &prompt.content[..] else {
            panic!("what the record holds is the result: {:?}", prompt.content);
        };
        assert_eq!(
            result.content,
            vec![ContentBlock::Text {
                text: "the output".into()
            }],
            "a result read back carries what it answered"
        );
    }

    #[tokio::test]
    async fn a_spend_is_summed_without_reading_the_records_whole() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        conversation
            .append(&counted(1, 100, 10, State::Done))
            .await
            .unwrap();
        conversation
            .append(&counted(2, 200, 20, State::Done))
            .await
            .unwrap();
        // An answer still being written is not spent yet.
        conversation
            .append(&counted(3, 400, 40, State::Writing))
            .await
            .unwrap();

        let spent = conversation.spent();
        assert_eq!(spent.input_tokens, Some(300));
        assert_eq!(spent.output_tokens, Some(30));
    }
    #[tokio::test]
    async fn what_was_written_since_the_snapshot_is_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        conversation.append(&record(1)).await.unwrap();
        conversation.append(&record(2)).await.unwrap();
        // The writes log themselves; wait for the task to catch up, then a
        // reopen replays the log.
        conversation.persisted().await;
        let reopened = Conversation::open(dir.path()).await.unwrap();
        let ids: Vec<Uuid> = reopened.entries().iter().map(|r| r.id).collect();
        assert_eq!(ids, [Uuid::from_u128(1), Uuid::from_u128(2)]);
        assert!(reopened.row_count() > 0);
    }

    #[tokio::test]
    async fn a_draft_a_stopped_process_left_is_folded_into_its_record() {
        use ride_ai::PromptDelta;

        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        // An answer joins empty: what it says is what streams into it.
        let mut answer = record(1);
        answer.state = State::Writing;
        if let Prompt::Provider(prompt) = &mut answer.prompt {
            prompt.content.clear();
        }
        conversation.append(&answer).await.unwrap();
        assert!(
            conversation
                .draft_apply(&PromptDelta::Text("half".into()))
                .unwrap()
        );

        // The next process reads the answer as far as the document had it.
        conversation.persisted().await;
        let reopened = Conversation::open(dir.path()).await.unwrap();
        let last = reopened.row_count().checked_sub(1).expect("a place");
        let held = reopened.record_at(last).expect("the record is there");
        assert_eq!(held.state, State::Writing);
        assert_eq!(
            held.state,
            State::Writing,
            "the answer is still what was being written"
        );
        let Prompt::Provider(prompt) = held.prompt else {
            panic!("an answer is a provider prompt");
        };
        assert!(matches!(&prompt.content[..], [ContentBlock::Text { text }] if text == "half"));
    }

    #[tokio::test]
    async fn a_crash_replays_the_log_past_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        conversation.append(&record(1)).await.unwrap();
        // Fold record 1 into a snapshot, then write record 2 past it: record 2
        // lives in the log alone, as a write between compactions does.
        conversation.compact().await.unwrap();
        conversation.append(&record(2)).await.unwrap();
        conversation.persisted().await;
        assert!(dir.path().join(UPDATES).exists());

        // A crash leaves the snapshot and the log; a reopen replays the log
        // past the snapshot, no flush having run.
        let reopened = Conversation::open(dir.path()).await.unwrap();
        let ids: Vec<Uuid> = reopened.entries().iter().map(|r| r.id).collect();
        assert_eq!(ids, [Uuid::from_u128(1), Uuid::from_u128(2)]);
    }

    #[tokio::test]
    async fn a_subscriber_is_told_when_the_document_changes() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        let (told, mut heard) = tokio::sync::mpsc::unbounded_channel::<()>();
        let _subscription = conversation.subscribe(move || {
            let _ = told.send(());
        });
        assert!(heard.try_recv().is_err());
        conversation.append(&record(1)).await.unwrap();
        assert!(heard.try_recv().is_ok());
    }

    /// An inline image never reaches the document, whatever path brought it.
    ///
    /// The document is what every side syncs and keeps. Bytes left in it are
    /// bytes every client copies, every open re-reads and every frame that
    /// touches the record carries — and there is no way to take them back out.
    /// The check is on the document itself, not on the path that wrote it:
    /// every way in goes through the same write.
    #[tokio::test]
    async fn an_inline_image_never_reaches_the_document() {
        use crate::agent_runtime::{Prompt as RuntimePrompt, Sender, SenderInfo};
        use ride_ai::{ContentBlock, ImageSource, Role};

        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        conversation
            .append(&prompts::Model {
                id: Uuid::from_u128(1),
                parent_id: None,
                created_at: Utc::now(),
                sender: Some(SenderInfo {
                    from: Sender::Anonymous,
                    sent_at: Utc::now(),
                }),
                prompt: RuntimePrompt::Provider(ride_ai::Prompt::new(
                    Role::User,
                    vec![
                        ContentBlock::Text {
                            text: "look at this".into(),
                        },
                        ContentBlock::Image {
                            source: ImageSource::Base64 {
                                media_type: "image/png".into(),
                                data: "aGk=".into(),
                            },
                        },
                    ],
                )),
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
                state: Default::default(),
                thinking_started_at: None,
                thinking_ended_at: None,
            })
            .await
            .unwrap();

        let back = conversation.record_at(0).expect("read back");
        let content = match &back.prompt {
            RuntimePrompt::Provider(prompt) => &prompt.content,
            _ => panic!("a provider prompt"),
        };
        assert!(
            !content.iter().any(|block| matches!(
                block,
                ContentBlock::Image {
                    source: ImageSource::Base64 { .. }
                }
            )),
            "the document kept the bytes: {content:?}"
        );
        // What is left is the words: a picture that could not be kept is a
        // picture that is missing, and the conversation still reads.
        assert!(
            content.iter().any(|block| matches!(
                block,
                ContentBlock::Text { text } if text == "look at this"
            )),
            "the words went with the picture"
        );
    }

    /// A conversation whose results are listed by their call reads exactly as
    /// it did when they were rows of `order`: the same records, in the same
    /// order, each still naming the record it answers.
    #[tokio::test]
    async fn a_call_and_its_result_answer_each_other_by_place() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        // A round: an answer that asks for a tool, then the result it got.
        conversation.append(&record(1)).await.unwrap();
        conversation.append(&a_call(2, "c1")).await.unwrap();
        conversation.append(&an_answer(3, "c1")).await.unwrap();
        conversation.append(&record(4)).await.unwrap();

        // Every record is in the one list, in the order it was appended.
        assert_eq!(conversation.entries().len(), 4);
        let ids: Vec<u128> = conversation
            .entries()
            .iter()
            .map(|record| record.id.as_u128())
            .collect();
        assert_eq!(ids, [1, 2, 3, 4]);

        // The call names the place of its result, and a row reads it there
        // without a search: the second place holds the call, the third the
        // result it answered.
        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        let results = view.results_of(1);
        assert_eq!(results.len(), 1, "the call names the result it got");
        assert_eq!(
            results[0].id,
            Uuid::from_u128(3),
            "the place it names is the result's own"
        );

        // A result is drawn inside its call's card, so it is not a row.
        let rows = rows_of(&conversation.doc);
        assert_eq!(rows, [1, 2, 4], "a result is not a row of its own");

        // And it reads the same once the file is read back.
        conversation.persisted().await;
        let reopened = Conversation::open(dir.path()).await.unwrap();
        let ids: Vec<u128> = reopened.entries().iter().map(|r| r.id.as_u128()).collect();
        assert_eq!(ids, [1, 2, 3, 4]);
    }

    /// What an append reads to place a record is the record the conversation
    /// ends at — one field of the root map — and never the conversation
    /// unfolded: a conversation of thousands records is appended to as often
    /// as a message is sent, and unfolding it per append would cost the whole
    /// of it every time.
    /// The end the document keeps is the last place the list holds.
    #[tokio::test]
    async fn an_append_places_a_record_from_the_end_alone() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        conversation.append(&record(1)).await.unwrap();
        conversation.append(&record(2)).await.unwrap();
        conversation.append(&tool_result(3, 2)).await.unwrap();
        conversation.append(&tool_result(4, 3)).await.unwrap();
        for n in 5..200u128 {
            conversation.append(&record(n)).await.unwrap();
        }

        // The end is the last place the list holds, read as one place.
        assert_eq!(
            conversation.doc.get_list(PROMPTS).len(),
            199,
            "every append is one place"
        );
        // Every record is in the one sequence, a result beside the call it
        // answers — which is where the append put it.
        let entries = conversation.entries();
        assert_eq!(entries.len(), 199);
        assert_eq!(entries[2].id, Uuid::from_u128(3));
        assert_eq!(entries[3].id, Uuid::from_u128(4));
        // A result is not a row: the screen's list leaves it out.
        let rows = rows_of(&conversation.doc);
        assert!(
            !rows.contains(&3),
            "a result is drawn under its call, not as a row"
        );
        assert!(rows.contains(&2));
        // A result appended after the whole of it still follows its call.
        conversation.append(&tool_result(200, 199)).await.unwrap();
        assert_eq!(conversation.entries().len(), 200);
    }

    /// The record the document ends at is kept in step with the conversation
    /// by every write that moves its end: an append, an import, and a rewind
    /// that takes the end away.

    /// A lookup over a window that holds results answers what it answered when
    /// the results were rows: the same records, in the same order, unknown ids
    /// still skipped.
    #[tokio::test]
    async fn a_lookup_reads_through_the_results_of_a_row() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        conversation.append(&record(1)).await.unwrap();
        conversation.append(&record(2)).await.unwrap();
        conversation.append(&tool_result(3, 2)).await.unwrap();
        conversation.append(&tool_result(4, 3)).await.unwrap();
        conversation.append(&record(5)).await.unwrap();
        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();

        // What a screen lists from a copy is the same as well.
        assert_eq!(
            (0..view.row_count())
                .filter_map(|at| view.record_at(at))
                .map(|record| record.id.as_u128())
                .collect::<Vec<_>>(),
            [1, 2, 3, 4, 5]
        );
        assert_eq!(view.row_count(), 5);
        assert_eq!(
            (3..view.row_count())
                .filter_map(|at| view.record_at(at))
                .map(|record| record.id.as_u128())
                .collect::<Vec<_>>(),
            [4, 5]
        );
    }

    // ---- what a frame asks of a long conversation ----
    //
    // The shape of the thing that was slow is what this holds: a conversation
    // of thousands of records, and the two questions a streamed frame asks of
    // its listing. They were answered by unfolding every id — a map read per
    // record — and a screen paid it once a frame, which on the conversation
    // this machine keeps was a fifth of a second each.
    //
    // The document here is built rather than read from disk: what is measured
    // is the shape, not the bytes, and a fixture that has to be shipped is one
    // that will not be run.

    #[tokio::test]
    async fn a_frame_does_not_walk_every_record_to_read_the_listing() {
        use std::time::Instant;
        // The document written once rather than appended a record at a time:
        // what is measured is what a frame asks, and an append persists.
        let held: Vec<prompts::Model> = (1..=2_000u128).map(record).collect();
        let view = Conversation::open_snapshot(&sequence_document(&held)).unwrap();
        let records = view.row_count();
        assert_eq!(records, 2_000);

        // The two questions a streamed frame asks, at once.
        let cold = Instant::now();
        std::hint::black_box(view.row_count());
        std::hint::black_box(view.record_at(records - 1));
        let first = cold.elapsed();

        let turns = 100;
        let warm = Instant::now();
        for _ in 0..turns {
            std::hint::black_box(view.row_count());
            std::hint::black_box(view.record_at(records - 1));
        }
        let each = warm.elapsed() / turns;

        eprintln!(
            "bench frame queries: first {first:?}, then {each:?} each \
             over {records} records"
        );
        // A frame has 16.7ms. These used to cost a map read per record, which
        // on this conversation is tens of milliseconds — and a frame cannot
        // spare that.
        assert!(
            each < std::time::Duration::from_millis(1),
            "a frame's two questions cost {each:?} over {records} records: \
             the listing is being unfolded again"
        );
    }

    /// The marks a rewind left are taken out of the document when it opens.
    ///
    /// Nothing reads them: rewind is gone from every side. What stayed was a
    /// list on a document every client syncs and every open reads, written
    /// once per append by a runtime that no longer has a use for it.
    #[tokio::test]
    async fn the_marks_a_rewind_left_are_taken_out() {
        let dir = tempfile::tempdir().unwrap();
        // A document of the shape before this change: records, order, and a
        // mark for every message.
        let doc = LoroDoc::new();
        let marks = doc.get_list("marks");
        for at in 0..3 {
            let entry = marks.push_container(LoroMap::new()).unwrap();
            entry.insert("record", format!("r{at}")).unwrap();
        }
        doc.commit();
        std::fs::write(
            dir.path().join(SNAPSHOT),
            doc.export(ExportMode::Snapshot).unwrap(),
        )
        .unwrap();

        let conversation = Conversation::open(dir.path()).await.unwrap();
        assert_eq!(
            conversation.doc.get_list("marks").len(),
            0,
            "the marks are still there: nothing reads them and every append \
             wrote one"
        );
    }

    /// A document written before results were listed by their call is
    /// rewritten on the first open, its old snapshot kept beside it, and it is
    /// not rewritten a second time.
    #[tokio::test]
    async fn a_document_of_the_old_shape_is_rewritten_once() {
        let dir = tempfile::tempdir().unwrap();
        let old = old_shape_document(&[
            record(1),
            record(2),
            tool_result(3, 2),
            tool_result(4, 3),
            record(5),
        ]);
        std::fs::write(dir.path().join(SNAPSHOT), old).unwrap();

        let conversation = Conversation::open(dir.path()).await.unwrap();
        // Read as it always read: the result still sits behind its call, and
        // still names it.
        let ids: Vec<u128> = conversation
            .entries()
            .iter()
            .map(|record| record.id.as_u128())
            .collect();
        assert_eq!(ids, [1, 2, 3, 4, 5]);
        assert_eq!(
            conversation.record_at(2).unwrap().parent_id,
            Some(Uuid::from_u128(2))
        );
        // The old shape is gone from the document: one sequence holds every
        // record, and says which of them are rows.
        assert_eq!(ids_of(&conversation.doc), [1, 2, 3, 4, 5]);
        let rows = rows_of(&conversation.doc);
        assert_eq!(
            rows,
            [1, 2, 5],
            "a result is drawn under its call and is not a row"
        );
        let backup = dir.path().join(BACKUP_BEFORE_RESULTS);
        assert!(backup.exists(), "the snapshot it was read from is kept");

        let reopened = Conversation::open(dir.path()).await.unwrap();
        assert_eq!(ids_of(&reopened.doc), [1, 2, 3, 4, 5]);
        let ids: Vec<u128> = reopened.entries().iter().map(|r| r.id.as_u128()).collect();
        assert_eq!(ids, [1, 2, 3, 4, 5], "a second open rewrites nothing");
        // The backup is the one the first migration took: the old shape, read
        // from the bytes themselves rather than through a copy that would take
        // them in on the way.
        let raw = LoroDoc::new();
        raw.import(&std::fs::read(backup).unwrap()).unwrap();
        assert_eq!(
            raw_order_ids(&raw),
            [1, 2, 3, 4, 5].map(|n: u128| Uuid::from_u128(n).to_string()),
            "the backup still holds the shape the migration found"
        );
    }

    /// A rewind to a result keeps that result and drops what came after it,
    /// as it did when the result was a row of `order`.
    /// A document of the real size: the shape a client is handed, migrated
    /// once, and read the way a screen reads it after.
    /// The state a run reaches is the document's, and a document that says a
    /// run was going on when its process stopped says so to the next reader.
    #[tokio::test]
    async fn the_state_a_run_reaches_is_the_documents() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        assert_eq!(conversation.state(), None, "a document says nothing yet");
        conversation.set_state(&Status::Answering).await.unwrap();
        assert_eq!(conversation.state(), Some(Status::Answering));

        // Read back from the file: the state a process left is what the next
        // one opens on, which is the whole reason it is kept.
        conversation.persisted().await;
        let reopened = Conversation::open(dir.path()).await.unwrap();
        assert_eq!(reopened.state(), Some(Status::Answering));

        // A run that ended leaves the state it ended in.
        reopened.set_state(&Status::Idle).await.unwrap();
        reopened.persisted().await;
        let reopened = Conversation::open(dir.path()).await.unwrap();
        assert_eq!(reopened.state(), Some(Status::Idle));
    }

    #[tokio::test]
    async fn a_long_conversation_migrates_once_and_reads_as_it_did() {
        let dir = tempfile::tempdir().unwrap();
        // Two hundred rows, every other one answering the one before it: a
        // chain of calls and results, which is the shape the document really
        // holds.
        let mut records = Vec::new();
        for n in 1..=200u128 {
            if n % 3 == 0 {
                records.push(tool_result(n, n - 1));
            } else {
                records.push(record(n));
            }
        }
        let old = old_shape_document(&records);
        std::fs::write(dir.path().join(SNAPSHOT), old).unwrap();

        let conversation = Conversation::open(dir.path()).await.unwrap();
        let read: Vec<u128> = conversation
            .entries()
            .iter()
            .map(|r| r.id.as_u128())
            .collect();
        assert_eq!(
            read,
            (1..=200).collect::<Vec<u128>>(),
            "every record, in order"
        );

        // The document is the new shape: every record is in the sequence, and
        // none of the results is a row.
        let rows = rows_of(&conversation.doc);
        assert!(rows.iter().all(|id| id % 3 != 0), "no tool result is a row");
        assert_eq!(
            rows.len(),
            134,
            "the rows are the ones that are not results"
        );

        // Reading the listing costs the list, not the records: the reason a
        // result stopped being a row.
        assert_eq!(conversation.entries().len(), 200);
        let reopened = Conversation::open(dir.path()).await.unwrap();
        assert_eq!(
            ids_of(&reopened.doc),
            (1..=200u128).collect::<Vec<_>>(),
            "a second open rewrites nothing: the sequence is every record"
        );
        assert_eq!(
            rows_of(&reopened.doc),
            rows,
            "and the rows are the same ones"
        );
    }

    /// A record joining the conversation leaves every place it had alone.
    ///
    /// A screen keys its rows by place: the handle it holds for a row, the
    /// widget that draws it, the fold the reader opened on it. All of that
    /// stands on one thing — that the record at a place stays there — and this
    /// is that thing, held against the way the conversation is written.
    #[tokio::test]
    async fn a_record_joining_leaves_every_place_it_had_alone() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        for at in 1..=6 {
            conversation.append(&record(at)).await.unwrap();
        }
        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        let before: Vec<u128> = (0..view.row_count())
            .filter_map(|at| view.record_at(at))
            .map(|record| record.id.as_u128())
            .collect();

        // More records, with results among them, the way a run appends.
        conversation.append(&record(7)).await.unwrap();
        conversation.append(&tool_result(8, 7)).await.unwrap();
        conversation.append(&record(9)).await.unwrap();

        let after = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        let now: Vec<u128> = (0..after.row_count())
            .filter_map(|at| after.record_at(at))
            .map(|record| record.id.as_u128())
            .collect();
        assert_eq!(
            &now[..before.len()],
            before.as_slice(),
            "every place the screen drew still holds the record it held"
        );
        assert!(now.len() > before.len(), "and the conversation grew");
        // Read a place at a time — the way a screen asks — and the same holds.
        for (at, id) in before.iter().enumerate() {
            assert_eq!(after.record_at(at).map(|held| held.id.as_u128()), Some(*id));
        }
    }

    /// The conversation kept in the old shape, as one write of it: every
    /// record a row of `order`, results among them, and none of the calls
    /// listing anything.
    /// A document of the shape the conversation keeps now: one sequence, each
    /// entry naming its record and whether that record is a row.
    fn sequence_document(records: &[prompts::Model]) -> Vec<u8> {
        let doc = LoroDoc::new();
        let order = doc.get_list(PROMPTS);
        let maps = doc.get_map("records");
        for record in records {
            let id = record.id.to_string();
            let map = maps.ensure_mergeable_map(&id).expect("a record of its own");
            put_fields(
                &map.ensure_mergeable_map(META).unwrap(),
                &row_of(record).unwrap(),
            )
            .unwrap();
            put_list(
                &map.ensure_mergeable_list(BLOCKS).unwrap(),
                &content_of(record)
                    .iter()
                    .map(|block| serde_json::to_value(block).unwrap())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let entry = order.push_container(LoroMap::new()).unwrap();
            entry.insert(ID, id).unwrap();
            entry.insert("row", !is_tool_result(record)).unwrap();
        }
        doc.commit();
        doc.export(ExportMode::Snapshot).unwrap()
    }

    fn old_shape_document(records: &[prompts::Model]) -> Vec<u8> {
        let doc = LoroDoc::new();
        let order = doc.get_list("order");
        let maps = doc.get_map("records");
        for record in records {
            let id = record.id.to_string();
            let map = maps.ensure_mergeable_map(&id).expect("a record of its own");
            put_fields(
                &map.ensure_mergeable_map(META).unwrap(),
                &row_of(record).unwrap(),
            )
            .unwrap();
            put_list(
                &map.ensure_mergeable_list(BLOCKS).unwrap(),
                &content_of(record)
                    .iter()
                    .map(|block| serde_json::to_value(block).unwrap())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            order.push(id).unwrap();
        }
        doc.commit();
        doc.export(ExportMode::Snapshot).unwrap()
    }

    /// The message a client appended waits here, and leaves once it is taken
    /// in: what each side reads of the one document, across a restart.
    #[tokio::test]
    async fn an_appended_message_waits_in_the_inbox_until_it_is_taken_in() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        let entry = InboxEntry {
            id: Uuid::from_u128(7),
            role: Role::User,
            control: None,
            content: vec![ContentBlock::Text {
                text: "hello".into(),
            }],
            sent_at: Utc::now(),
            taken: None,
        };
        // What the client's copy appended, as the daemon receives it.
        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        let update = view.inbox_append(&entry).unwrap();
        conversation.apply_remote(&update).await.unwrap();
        assert_eq!(conversation.inbox_entries(), [entry.clone()]);

        conversation
            .inbox_remove(&entry.id.to_string())
            .await
            .unwrap();
        assert!(conversation.inbox_entries().is_empty());

        // The removal is a write of its own: a copy opening now reads the
        // message as gone, on disk as much as in memory.
        let reopened = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        assert!(reopened.inbox().is_empty());
        assert!(!reopened.inbox_holds(&entry.id.to_string()));

        let reopened = Conversation::open(dir.path()).await.unwrap();
        assert!(reopened.inbox_entries().is_empty());
    }

    #[tokio::test]
    async fn an_append_the_daemon_has_not_heard_of_travels_as_one_update() {
        let dir = tempfile::tempdir().unwrap();
        let base = Conversation::open(dir.path()).await.unwrap();
        let view = Conversation::open_snapshot(&base.snapshot().unwrap()).unwrap();
        let entry = InboxEntry {
            id: Uuid::now_v7(),
            role: Role::User,
            control: None,
            content: vec![ContentBlock::Text {
                text: "off it goes".into(),
            }],
            sent_at: Utc::now(),
            taken: None,
        };
        let update = view.inbox_append(&entry).unwrap();
        assert!(!update.is_empty());
        assert_eq!(view.inbox(), [entry.clone()]);

        // The daemon's take-in is what the copy follows: taking the newest
        // entry names the history the removal wrote.
        let other = Conversation::open_snapshot(&view.snapshot().unwrap()).unwrap();
        let (taken, removal) = other.inbox_take().unwrap().unwrap();
        assert_eq!(taken.id, entry.id);
        assert!(!removal.is_empty());
        assert!(view.apply(&removal).is_ok());
        assert!(view.inbox().is_empty());
    }

    /// The taken mark keeps the entry where it stands: a take-back no longer
    /// reaches it, and the take-in is the write that removes it.
    #[tokio::test]
    async fn a_taken_entry_stands_until_its_take_in() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        let entry = InboxEntry {
            id: Uuid::from_u128(7),
            role: Role::User,
            control: None,
            content: vec![ContentBlock::Text {
                text: "hello".into(),
            }],
            sent_at: Utc::now(),
            taken: None,
        };
        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        let update = view.inbox_append(&entry).unwrap();
        conversation.apply_remote(&update).await.unwrap();

        // The daemon handed the turn over: the entry stays, and the mark is
        // the document's — a copy that opens now reads it.
        let at = Utc::now();
        assert!(
            conversation
                .inbox_mark_taken(&entry.id.to_string(), at)
                .await
                .unwrap()
        );
        let held = conversation.inbox_entries();
        assert_eq!(held.len(), 1, "the mark does not take the entry out");
        assert_eq!(held[0].taken, Some(at));

        conversation.persisted().await;
        let reopened = Conversation::open(dir.path()).await.unwrap();
        assert_eq!(reopened.inbox_entries()[0].taken, Some(at));

        // A take-back takes no marked entry: the agent's take-in is its to
        // undo, not a removal of the document's.
        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        assert!(view.inbox_take().unwrap().is_none());

        // The take-in takes it out, and the write is kept as its own.
        assert!(conversation.inbox_take_out(&entry.id.to_string()).unwrap());
        assert!(conversation.inbox_entries().is_empty());
        let reopened = Conversation::open(dir.path()).await.unwrap();
        assert!(reopened.inbox_entries().is_empty());
    }

    /// The newest entry not yet taken is the one a take-back takes; one taken
    /// already waits for its take-in behind it.
    #[tokio::test]
    async fn a_take_back_takes_the_newest_entry_not_yet_taken() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        let first = InboxEntry {
            id: Uuid::from_u128(7),
            role: Role::User,
            control: None,
            content: vec![ContentBlock::Text {
                text: "first".into(),
            }],
            sent_at: Utc::now(),
            taken: None,
        };
        let second = InboxEntry {
            id: Uuid::from_u128(8),
            role: Role::User,
            control: None,
            content: vec![ContentBlock::Text {
                text: "second".into(),
            }],
            sent_at: Utc::now(),
            taken: None,
        };
        conversation
            .apply_remote(&view.inbox_append(&first).unwrap())
            .await
            .unwrap();
        conversation
            .apply_remote(&view.inbox_append(&second).unwrap())
            .await
            .unwrap();
        conversation
            .inbox_mark_taken(&first.id.to_string(), Utc::now())
            .await
            .unwrap();

        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        let (taken, update) = view.inbox_take().unwrap().unwrap();
        assert_eq!(taken.id, second.id, "the newest still waiting");
        let other = Conversation::open_snapshot(&view.snapshot().unwrap()).unwrap();
        assert!(other.apply(&update).is_ok());
        assert!(other.inbox_take().unwrap().is_none(), "the marked stays");
    }

    /// A rewind puts every taken entry back to be sent: the run that was to
    /// answer each one went with the records, so a mark left on would wait
    /// for a take-in that is never coming.
    #[tokio::test]
    async fn a_release_takes_every_mark_back() {
        let dir = tempfile::tempdir().unwrap();
        let conversation = Conversation::open(dir.path()).await.unwrap();
        conversation.append(&record(1)).await.unwrap();
        let view = Conversation::open_snapshot(&conversation.snapshot().unwrap()).unwrap();
        let first = InboxEntry {
            id: Uuid::from_u128(7),
            role: Role::User,
            control: None,
            content: vec![ContentBlock::Text {
                text: "first".into(),
            }],
            sent_at: Utc::now(),
            taken: None,
        };
        let second = InboxEntry {
            id: Uuid::from_u128(8),
            role: Role::User,
            control: None,
            content: vec![ContentBlock::Text {
                text: "second".into(),
            }],
            sent_at: Utc::now(),
            taken: None,
        };
        for entry in [&first, &second] {
            conversation
                .apply_remote(&view.inbox_append(entry).unwrap())
                .await
                .unwrap();
            conversation
                .inbox_mark_taken(&entry.id.to_string(), Utc::now())
                .await
                .unwrap();
        }

        conversation.inbox_release_taken().await.unwrap();
        let held = conversation.inbox_entries();
        assert_eq!(held.len(), 2, "neither entry left the inbox");
        assert!(
            held.iter().all(|entry| entry.taken.is_none()),
            "both wait to be sent: {held:?}"
        );
    }
}
