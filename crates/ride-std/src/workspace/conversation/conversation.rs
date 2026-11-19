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
use crate::ai::{ContentBlock, ImageSource, PromptDelta, Role, Thinking, ToolCall, ToolResult};
use crate::workspace::engine::Status;
use crate::workspace::error::RideError;
use crate::workspace::store::model::prompts;
use chrono::{DateTime, Utc};
use loro::{
    Container, ContainerTrait, ExportMode, LoroDoc, LoroList, LoroMap, LoroText, Subscription,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

const SNAPSHOT: &str = "snapshot.loro";
/// How long a change waits for the snapshot that carries it: changes inside
/// the window share one write — a stream writing a token at a time is one
/// write a window, not one a token — and the write that closes the window
/// takes every change inside it. A crash loses at most the window, and what
/// a client was already told is a change the same document takes back over
/// the next connection.
const SNAPSHOT_WINDOW: Duration = Duration::from_secs(1);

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
const ID: &str = "id";
/// The record being written, by place: what the provider sends from here on is
/// that record's content.
const WRITING: &str = "writing";
/// The content blocks a record closed, in order.
const BLOCKS: &str = "blocks";
const TEXT: &str = "text";
const SIGNATURE: &str = "signature";
/// What the requests that wrote the conversation were counted, added up: one
/// value for the whole conversation, kept as it grows. The document carries
/// its own history, so a rewind takes the total back with everything else —
/// nothing is counted again by walking the records.
const SPENT: &str = "spent";
/// The messages waiting to be taken in, oldest first: what a client appended
/// and the agent has yet to read. Each entry is one JSON line by its id, so
/// the list only ever grows at its end and loses from the middle — a client
/// and the daemon never rewrite what the other wrote.
const INBOX: &str = "inbox";
/// An agent's self: the persona it wrote for itself. It follows the
/// conversation, so a rewind takes back what a discarded answer wrote and a
/// fork carries what it can reach.
const PERSONA_STATE: &str = "persona";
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
    /// The subscription that drives persistence: every commit wakes the task
    /// that rewrites the snapshot. Held for the conversation's life; dropped
    /// with it, the watching stops.
    persist_watch: Option<loro::Subscription>,
    persist_tx: Option<tokio::sync::mpsc::UnboundedSender<PersistMsg>>,
    open: Arc<Mutex<Option<Open>>>,
}

impl Clone for Conversation {
    fn clone(&self) -> Self {
        Self {
            doc: self.doc.clone(),
            dir: self.dir.clone(),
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
/// is: a user's words wait as a prompt, a tool's answer as the entry the
/// agent already knows how to take in. One list, since all of it is one
/// thing — a turn the agent has not read yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxEntry {
    /// The id the entry is known by, along every side: the id the take-in
    /// names, and the one a take-back removes.
    pub id: Uuid,
    /// What the entry is to the agent, and what it carries.
    pub role: Role,
    /// The blocks it carries.
    pub content: Vec<ContentBlock>,
    /// When it left its sender.
    pub sent_at: DateTime<Utc>,
    /// Who wrote it, as the record it becomes will say: a client names the
    /// machine it sits at, so a later reader — the agent, mostly — knows
    /// where the words came from. `None` is an entry no sender was kept for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<super::SenderInfo>,
    /// When the daemon handed the turn to the agent, if it has: an entry
    /// taken waits only for the take-in that turns it into a record, and a
    /// take-back no longer removes it. A rewind that undoes the mark brings
    /// the turn back to be sent.
    #[serde(default)]
    pub taken: Option<DateTime<Utc>>,
    /// A notice about work done elsewhere — a sub-agent's task ending — not
    /// words addressed to the agent: it waits for the next turn instead of
    /// waking an agent the user stopped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notification: bool,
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

/// Writes the document whole to its snapshot file: compressed on the way out,
/// staged beside the file it replaces, and renamed over it once complete — a
/// crash leaves either the old snapshot or the new one, never half of one.
fn write_snapshot_sync(doc: &LoroDoc, dir: &Path) -> Result<(), RideError> {
    doc.compact_change_store();
    let bytes = doc
        .export(ExportMode::Snapshot)
        .map_err(|err| RideError::Corrupt(format!("conversation export: {err}")))?;
    let staging = dir.join(format!("{SNAPSHOT}.staging"));
    std::fs::write(&staging, &bytes)?;
    std::fs::rename(&staging, dir.join(SNAPSHOT))?;
    Ok(())
}

enum PersistMsg {
    Immediate,
    Windowed,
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
        Ok(Self {
            doc: Arc::new(doc),
            dir: None,
            persist_watch: None,
            persist_tx: None,
            open: Arc::default(),
        })
    }

    /// An in-memory conversation holding `records`, with no directory to persist to.
    pub fn from_records(records: &[prompts::Model]) -> Result<Self, RideError> {
        let conversation = Self {
            doc: Arc::new(LoroDoc::new()),
            dir: None,
            persist_watch: None,
            persist_tx: None,
            open: Arc::default(),
        };
        for record in records {
            let (at, entry) = conversation.list(record)?;
            conversation.bind_result(record, &entry)?;
            conversation.count_spent(record)?;
            conversation.hold_open(at, entry)?;
            if record.state == super::State::Writing {
                conversation.mark_writing()?;
            }
        }
        conversation.doc.commit();
        Ok(conversation)
    }

    pub(crate) async fn open(dir: impl AsRef<Path>) -> Result<Self, RideError> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let doc = read_doc(&dir)?;
        let mut conversation = Self {
            doc: Arc::new(doc),
            dir: Some(dir),
            persist_watch: None,
            persist_tx: None,
            open: Arc::default(),
        };
        // Persistence wires to the document itself: every commit from here
        // schedules a snapshot rewrite, the stop_draft below included.
        conversation.start_persisting();
        // What a process that stopped mid-answer was writing is the record it
        // was writing into: the document keeps what it holds, and no longer
        // says a write is open — this process holds no handle on it, and the
        // next answer opens one of its own.
        if !conversation.doc.get_map(WRITING).is_empty() {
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
    /// A round's calls are looked for just before, past the sibling results
    /// of the same round, but no further back than the last visible row.
    fn bind_result(
        &self,
        record: &prompts::Model,
        result_entry: &LoroMap,
    ) -> Result<(), RideError> {
        let super::Prompt::Provider(prompt) = &record.prompt else {
            return Ok(());
        };
        if prompt.role != crate::ai::Role::ToolResult {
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
                // A sibling result: what this answers sits behind it.
                continue;
            }
            // The first visible row back is the round's whole ask.
            if tool_calls_of(&entry)
                .is_some_and(|calls| calls.iter().any(|id| answering.contains(id)))
            {
                call_at = Some(back);
            }
            break;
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
        record.parent_id = uuid_at(&map, "parent_id").or(record.parent_id);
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
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)?;
        let doc = LoroDoc::new();
        doc.import(snapshot).map_err(corrupt)?;
        write_snapshot_sync(&doc, dir)
    }

    /// The whole conversation, oldest first.
    pub fn entries(&self) -> Vec<prompts::Model> {
        entries_of(&self.doc)
    }

    /// Writes `state` as the agent's persona, a field each.
    pub(crate) async fn set_persona(
        &self,
        state: &crate::workspace::ride::self_state::PersonaState,
    ) -> Result<(), RideError> {
        self.put_root(PERSONA_STATE, &serde_json::to_value(state)?)?;
        self.doc.commit();
        Ok(())
    }

    /// The persona the document holds.
    pub fn persona(&self) -> Option<crate::workspace::ride::self_state::PersonaState> {
        persona_of(&self.doc)
    }

    /// Writes `value` as the data of the root map `key` names.
    fn put_root(&self, key: &str, value: &serde_json::Value) -> Result<(), RideError> {
        match value {
            serde_json::Value::Object(fields) => put_fields(&self.doc.get_map(key), fields),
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

    /// The whole conversation as a document, history and all: what a client
    /// that holds none reads.
    pub fn subscribe(&self, wake: impl Fn() + Send + Sync + 'static) -> Subscription {
        self.doc.subscribe_root(Arc::new(move |_| wake()))
    }

    /// Wakes when the state map alone moves. A wish about the run is a state
    /// a client writes; what wakes on it is the state's own change, not the
    /// document's — a message appended or a token streamed while a wish
    /// waits to be read is not the wish asking again.
    pub fn subscribe_state(&self, wake: impl Fn() + Send + Sync + 'static) -> Subscription {
        let state = self.doc.get_map(STATE);
        self.doc.subscribe(&state.id(), Arc::new(move |_| wake()))
    }

    /// The version this conversation stands at, as its document has it.
    pub fn version_now(&self) -> loro::VersionVector {
        self.doc.oplog_vv()
    }

    /// The ops this conversation has past `vv`, in pieces, each an update of
    /// its own and in order.
    pub fn updates_since(&self, vv: &loro::VersionVector) -> Vec<Vec<u8>> {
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
    pub fn document(&self) -> Arc<LoroDoc> {
        self.doc.clone()
    }

    /// Whether two handles read the same document: a copy cloned shares its
    /// document, so a screen holding one reads what the other writes without
    /// being handed a new handle.
    pub fn shares_document(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.doc, &other.doc)
    }

    pub fn doc_id(&self) -> u64 {
        Arc::as_ptr(&self.doc) as usize as u64
    }

    /// The messages waiting in the conversation's inbox, oldest first.
    pub fn inbox_entries(&self) -> Vec<InboxEntry> {
        inbox_of(&self.doc)
    }

    /// Takes the message `id` out of the conversation's inbox, and keeps what
    /// the document took: nothing left when there was no such message. What
    /// the removal wrote reaches every side as the document moved.
    pub async fn inbox_remove(&self, id: &str) -> Result<bool, RideError> {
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

    /// Marks the message `id` taken by the agent, at `at`: the entry stays
    /// where it stands, waiting only for the take-in that turns it into a
    /// record — which is the write that takes it out. Nothing marked when
    /// there was no such entry, or the mark a rewind undid: the message is
    /// then waiting to be sent again.
    pub async fn inbox_mark_taken(&self, id: &str, at: DateTime<Utc>) -> Result<bool, RideError> {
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
    pub async fn inbox_release_taken(&self) -> Result<(), RideError> {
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
    pub async fn apply_remote(&self, update: &[u8]) -> Result<(), RideError> {
        self.doc.import(update).map_err(corrupt)?;
        Ok(())
    }

    /// Wires persistence to the document itself: every commit wakes the task
    /// that rewrites the snapshot in the background, coalescing bursts —
    /// streamed tokens within [`SNAPSHOT_WINDOW`], structural moves within a
    /// quarter-second beat — so no write method persists by hand and a burst
    /// costs one snapshot write. The callback only wakes — Loro notifies
    /// inside the commit, where the document cannot be read again — and the
    /// task exports off the committing thread. Held for the conversation's
    /// life: dropped with it, the senders close and the task ends.
    fn start_persisting(&mut self) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let waking = tx.clone();
        let watch = self.doc.subscribe_root(Arc::new(move |event| {
            let streaming = event
                .events
                .iter()
                .all(|diff| matches!(diff.diff, loro::event::Diff::Text(_)));
            let _ = waking.send(if streaming {
                PersistMsg::Windowed
            } else {
                PersistMsg::Immediate
            });
        }));
        self.persist_watch = Some(watch);
        self.persist_tx = Some(tx);
        let doc = self.doc.clone();
        crate::platform::rt::spawn(async move {
            let mut dirty = false;
            let mut written: Option<Instant> = None;
            let mut immediate: Option<Instant> = None;
            let mut flushes: Vec<tokio::sync::oneshot::Sender<()>> = Vec::new();
            loop {
                let due = (dirty && flushes.is_empty()).then(|| {
                    let windowed = written.map_or_else(Instant::now, |at| at + SNAPSHOT_WINDOW);
                    immediate.map_or(windowed, |at| (at + SNAPSHOT_WINDOW / 4).min(windowed))
                });
                let write_now = tokio::select! {
                    msg = rx.recv() => match msg {
                        Some(first) => {
                            for m in std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok())) {
                                match m {
                                    PersistMsg::Immediate => {
                                        dirty = true;
                                        immediate.get_or_insert(Instant::now());
                                    }
                                    PersistMsg::Windowed => dirty = true,
                                    PersistMsg::Flush(done) => flushes.push(done),
                                }
                            }
                            !flushes.is_empty()
                        }
                        None => break,
                    },
                    _ = async {
                        let wait = due
                            .unwrap_or_else(Instant::now)
                            .saturating_duration_since(Instant::now());
                        crate::platform::rt::sleep(wait).await;
                    }, if due.is_some() => true,
                };
                if !write_now {
                    continue;
                }
                if dirty {
                    dirty = false;
                    match write_snapshot_sync(&doc, &dir) {
                        Ok(()) => written = Some(Instant::now()),
                        Err(RideError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                            break;
                        }
                        Err(err) => {
                            eprintln!("warning: a conversation snapshot write failed: {err}");
                            dirty = true;
                        }
                    }
                    immediate = None;
                }
                for done in flushes.drain(..) {
                    let _ = done.send(());
                }
            }
        });
    }

    pub(crate) async fn persisted(&self) {
        let Some(tx) = &self.persist_tx else {
            return;
        };
        let (done, wait) = tokio::sync::oneshot::channel();
        if tx.send(PersistMsg::Flush(done)).is_ok() {
            let _ = wait.await;
        }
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
    fn add_spent(&self, usage: crate::ai::Usage) -> Result<(), RideError> {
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
        if model.is_some()
            && string_at(&held, "model").as_deref() == model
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
    pub fn set_state(&self, status: &Status) -> Result<(), RideError> {
        let name = match status {
            Status::Idle => "idle",
            Status::Answering => "answering",
            Status::Compacting => "compacting",
            // A failure names a reason, which is a record's to carry: what the
            // state says is that the run is not going on.
            Status::Interrupted | Status::Failed(_) => "interrupted",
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
    /// Takes the newest entry still in the inbox out of it, naming the entry
    /// and the history the removal wrote: none when the inbox holds nothing.
    /// An entry marked taken still stands here until its take-in turns it
    /// into a record — while it does, it is the sender's to take back, for
    /// the document, not the mark, is what says a message waits.
    pub fn inbox_take(&self) -> Result<Option<(InboxEntry, Vec<u8>)>, RideError> {
        let list = self.doc.get_list(INBOX);
        let mut entry = None;
        for at in (0..list.len()).rev() {
            let read = match list.get(at) {
                Some(loro::ValueOrContainer::Container(Container::Map(map))) => inbox_at(&map),
                _ => None,
            };
            if let Some(waiting) = read {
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
    /// The tool results the record standing at `at` asked for: the results
    /// in the places right behind it, each still this record's to answer.
    pub fn results_of(&self, at: usize) -> Vec<prompts::Model> {
        let prompts = self.doc.get_list(PROMPTS);
        let mut results = Vec::new();
        for place in at + 1..prompts.len() {
            let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = prompts.get(place)
            else {
                break;
            };
            if row_at(&entry) || !asked_by(&entry, at) {
                break;
            }
            if let Some(record) = record_of(&entry) {
                results.push(record);
            }
        }
        results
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

/// Reads the conversation kept under `dir` into a fresh document.
fn read_doc(dir: &Path) -> Result<LoroDoc, RideError> {
    let doc = LoroDoc::new();
    match std::fs::read(dir.join(SNAPSHOT)) {
        Ok(bytes) => {
            doc.import(&bytes)
                .map_err(|err| RideError::Corrupt(format!("conversation snapshot: {err}")))?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(doc)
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
    match map_at(entry, "prompt") {
        Some(prompt) => string_at(&prompt, "role").as_deref() != Some("tool_result"),
        None => true,
    }
}

/// The result `entry` stands for was asked by the record standing at `at` —
/// unless it names another row.
fn asked_by(entry: &LoroMap, at: usize) -> bool {
    !matches!(
        entry.get(RESULT),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(named)))
            if usize::try_from(named).ok() != Some(at)
    )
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

/// The sender a map holds in the shape a record's serialisation writes:
/// `from` — a map carrying its own tag — beside when it was sent.
fn sender_info_at(sender: &LoroMap) -> Option<SenderInfo> {
    let from = map_at(sender, "from")?;
    Some(SenderInfo {
        from: sender_from(&from)?,
        sent_at: time_at(sender, "sent_at")?,
    })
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
            machine: string_at(sender, "machine")?,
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

/// A record as its own map holds it: its fields, then its content. A notice
/// carries its content in its fields and has none of its own.
fn record_of(map: &LoroMap) -> Option<prompts::Model> {
    let mut model = prompts::Model {
        id: uuid_at(map, "id")?,
        parent_id: uuid_at(map, "parent_id"),
        created_at: time_at(map, "created_at")?,
        sender: sender_of(map),
        prompt: prompt_of(map)?,
        input_tokens: u32_at(map, "input_tokens"),
        output_tokens: u32_at(map, "output_tokens"),
        cache_read_tokens: u32_at(map, "cache_read_tokens"),
        cache_write_tokens: u32_at(map, "cache_write_tokens"),
        state: state_at(map),
        thinking_started_at: time_at(map, "thinking_started_at"),
        thinking_ended_at: time_at(map, "thinking_ended_at"),
    };
    if let Some(content) = content_mut(&mut model.prompt) {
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
        "provider" => super::Prompt::Provider(crate::ai::Prompt {
            role: role_at(&prompt)?,
            content: blocks_of(map),
        }),
        "compaction" => super::Prompt::Compaction(super::Compaction {
            content: blocks_of(map),
        }),
        "notice" => super::Prompt::Notice(notice_of(&prompt)?),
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

/// The role a provider prompt was sent with.
fn role_at(prompt: &LoroMap) -> Option<crate::ai::Role> {
    Some(match string_at(prompt, "role")?.as_str() {
        "user" => crate::ai::Role::User,
        "assistant" => crate::ai::Role::Assistant,
        "tool" | "tool_result" => crate::ai::Role::ToolResult,
        "system" => crate::ai::Role::System,
        _ => return None,
    })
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

/// The blocks a record's content holds; a notice keeps its content in its
/// fields and has none of its own.
fn content_of(record: &prompts::Model) -> &[ContentBlock] {
    match &record.prompt {
        super::Prompt::Provider(prompt) => &prompt.content,
        super::Prompt::Compaction(compaction) => &compaction.content,
        super::Prompt::Notice(_) => &[],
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
    list_at(map, BLOCKS)
        .map(|list| {
            (0..list.len())
                .filter_map(|at| list.get(at))
                .filter_map(block_of)
                .collect()
        })
        .unwrap_or_default()
}

/// What a block says: the container a stream appends into, or a plain string.
fn block_text(map: &LoroMap) -> String {
    match map.get(TEXT) {
        Some(loro::ValueOrContainer::Container(Container::Text(text))) => text.to_string(),
        Some(loro::ValueOrContainer::Value(loro::LoroValue::String(text))) => text.to_string(),
        _ => String::new(),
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

/// The persona the document holds.
fn persona_of(doc: &LoroDoc) -> Option<crate::workspace::ride::self_state::PersonaState> {
    let map = doc.get_map(PERSONA_STATE);
    if map.is_empty() {
        return None;
    }
    serde_json::from_value(serde_json::Value::from(map.get_deep_value())).ok()
}

/// The content a prompt carries, for the row being written into; a notice
/// never is.
fn content_mut(prompt: &mut super::Prompt) -> Option<&mut Vec<ContentBlock>> {
    match prompt {
        super::Prompt::Provider(prompt) => Some(&mut prompt.content),
        super::Prompt::Compaction(compaction) => Some(&mut compaction.content),
        super::Prompt::Notice(_) => None,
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
    match entry.taken {
        Some(at) => map.insert("taken", at.to_rfc3339()).map_err(corrupt)?,
        None => {
            map.delete("taken").map_err(corrupt)?;
        }
    };
    if entry.notification {
        map.insert("notification", true).map_err(corrupt)?;
    } else {
        map.delete("notification").map_err(corrupt)?;
    }
    match &entry.sender {
        Some(sender) => put_data(
            map,
            "sender",
            &serde_json::to_value(sender).unwrap_or(serde_json::Value::Null),
        )?,
        None => {
            map.delete("sender").map_err(corrupt)?;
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
        content: blocks_of(map),
        sent_at: time_at(map, "sent_at")?,
        taken: time_at(map, "taken"),
        notification: matches!(
            map.get("notification"),
            Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
        ),
        sender: map_at(map, "sender").and_then(|sender| sender_info_at(&sender)),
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
    use crate::workspace::Prompt;

    /// One provider record standing at the conversation's end.
    fn record(role: Role, content: Vec<ContentBlock>) -> prompts::Model {
        prompts::Model {
            id: Uuid::now_v7(),
            parent_id: None,
            created_at: Utc::now(),
            sender: None,
            prompt: Prompt::Provider(crate::ai::Prompt { role, content }),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: Default::default(),
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    /// The result one call earned, as its turn appends it.
    fn result_of(call: &str) -> prompts::Model {
        record(
            Role::ToolResult,
            vec![ContentBlock::ToolResult(ToolResult {
                tool_use_id: call.to_string(),
                name: "bash".into(),
                content: Vec::new(),
                is_error: false,
                started_at: None,
                ended_at: None,
            })],
        )
    }

    /// One turn asking two calls, its two results appending after it: each
    /// result binds to the turn's own record, past the sibling that got
    /// there first, and the row reads both back.
    #[test]
    fn results_of_a_turn_returns_every_result_its_calls_earned() {
        let assistant = record(
            Role::Assistant,
            vec![
                ContentBlock::ToolCall(ToolCall {
                    id: "call-one".into(),
                    name: "bash".into(),
                    input: serde_json::Value::Object(Default::default()),
                }),
                ContentBlock::ToolCall(ToolCall {
                    id: "call-two".into(),
                    name: "grep".into(),
                    input: serde_json::Value::Object(Default::default()),
                }),
            ],
        );
        let conversation =
            Conversation::from_records(&[assistant, result_of("call-one"), result_of("call-two")])
                .expect("a conversation holds a turn of two calls");
        let results = conversation.results_of(0);
        assert_eq!(results.len(), 2, "both results of the turn come back");
        let answered: Vec<String> = results
            .iter()
            .flat_map(|record| match &record.prompt {
                Prompt::Provider(prompt) => prompt
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::ToolResult(result) => Some(result.tool_use_id.clone()),
                        _ => None,
                    })
                    .collect::<Vec<String>>(),
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(
            answered,
            vec!["call-one".to_string(), "call-two".to_string()]
        );
    }
}
