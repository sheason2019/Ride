//! The conversation itself: one Loro document per agent, the whole truth of
//! what was said and what it made. There is no head pointing at the
//! document — a rewind ends it at a record, a fork copies what it holds up
//! to one — so every read is taken from it, oldest first, and every write
//! lands in it as it happens. The document is also where a client's copy
//! opens from: `snapshot` exports it whole, and a copy read from bytes does
//! what a kept one does, only without a directory to write to.
//!
//! What the methods share lives beside them: the reading of rows in `rows`,
//! the writing in `write`, the streaming head in `draft`, the inbox in
//! `inbox`, and the tallies in `collect`.

mod collect;
mod draft;
mod inbox;
mod rows;
mod write;

// The methods' shared ground: the free functions of each file are the rest
// of the module's vocabulary, so every file sees the whole of it. They stay
// inside this crate — the outside world reaches the document through
// `Conversation`, not through the Loro helpers behind it.
pub(crate) use rows::*;
pub use rows::{RowMove, RowTouched};
pub(crate) use write::*;

use crate::error::RideError;

use crate::prompt::State;
use crate::store::model::prompts;
use crate::wit::ride::std_protocol::types::{ContentBlock, Role, ToolResult};
use chrono::{DateTime, Utc};
use loro::{ContainerTrait, ExportMode, LoroDoc, LoroMap, LoroText, Subscription};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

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
/// Extension-owned state, keyed by namespace. The persona bundle keeps its
/// self-design here under `"persona"`; the core knows no namespace by name.
const EXTENSIONS: &str = "extensions";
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
/// How many times, and since when, a boot has tried to resume the run its
/// document left busy: the circuit breaker over a run that kills the daemon
/// it resumes in. They live in the state map beside `run`, so a boot reads
/// them from the same document it reads the run from.
const RECOVERY_COUNT: &str = "recovery_count";
const RECOVERY_WINDOW_AT: &str = "recovery_window_at";
/// How long a window of recovery attempts lasts, and how many it allows
/// before the run is read as one that cannot be resumed.
pub const RECOVERY_WINDOW_SECS: i64 = 300;
pub const RECOVERY_MAX_ATTEMPTS: u32 = 3;

/// What a client or a source leaves in the inbox: the prompt it wrote, as
/// the content blocks it made of it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum InboxItem {
    Prompt(Vec<ContentBlock>),
}

pub struct Conversation {
    doc: Arc<LoroDoc>,
    open: Arc<Mutex<Option<Open>>>,
}

impl Clone for Conversation {
    fn clone(&self) -> Self {
        Self {
            doc: self.doc.clone(),
            open: self.open.clone(),
        }
    }
}

impl std::fmt::Debug for Conversation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conversation").finish_non_exhaustive()
    }
}

/// The record being written, and the block of it that is streaming: the
/// containers themselves. A token is written into `block` without looking
/// anything up; a change of `kind` opens the next one.
#[derive(Debug, Clone)]
pub(crate) struct Open {
    pub(crate) record: LoroMap,
    /// The block streaming, when one is; none between blocks.
    pub(crate) block: Option<LoroText>,
    /// What the open block is: `text` or `thinking`.
    pub(crate) kind: String,
    /// The tool call whose result the open record is, when it is one: a
    /// chunk of output is addressed to the call it names, and a chunk of any
    /// other call is not this record's to take.
    pub(crate) call: Option<String>,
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
    /// The metadata the client attached to this turn — where it came from,
    /// when and on what machine. The daemon normalises it on the way in.
    #[serde(default, skip_serializing_if = "crate::types_ext::Extra::is_empty")]
    pub extra: crate::types_ext::Extra,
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

impl Conversation {
    pub fn open_snapshot(snapshot: &[u8]) -> Result<Self, RideError> {
        let doc = LoroDoc::new();
        doc.import(snapshot).map_err(corrupt)?;
        Ok(Self::from_doc(doc))
    }

    pub fn from_records(records: &[prompts::Model]) -> Result<Self, RideError> {
        let conversation = Self {
            doc: Arc::new(LoroDoc::new()),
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

    /// A conversation over an already-open document, with no side effects:
    /// importing a snapshot and opening a client's copy both use this, and
    /// neither may write a local op — a client that changed the document just
    /// by opening it would push that change back over the sync link.
    pub fn from_doc(doc: LoroDoc) -> Self {
        Self {
            doc: Arc::new(doc),
            open: Arc::default(),
        }
    }

    /// Drops the leftover draft a process that stopped mid-answer left in the
    /// document: this process holds no handle on it, so the next answer opens
    /// one of its own. Only the workspace's file-backed history calls this,
    /// after its persistence watch is attached so the cleanup is written out.
    pub fn clear_writing(&self) -> Result<(), RideError> {
        if !self.doc.get_map(WRITING).is_empty() {
            self.stop_draft()?;
        }
        Ok(())
    }

    pub fn snapshot(&self) -> Result<Vec<u8>, RideError> {
        self.doc.compact_change_store();
        self.doc
            .export(ExportMode::Snapshot)
            .map_err(|err| RideError::Corrupt(format!("conversation export: {err}")))
    }

    pub fn subscribe(&self, wake: impl Fn() + Send + Sync + 'static) -> Subscription {
        self.doc.subscribe_root(Arc::new(move |_| wake()))
    }

    pub fn subscribe_state(&self, wake: impl Fn() + Send + Sync + 'static) -> Subscription {
        let state = self.doc.get_map(STATE);
        self.doc.subscribe(
            &state.id(),
            Arc::new(move |event| {
                if event.triggered_by.is_import() {
                    wake();
                }
            }),
        )
    }

    pub fn version_now(&self) -> loro::VersionVector {
        self.doc.oplog_vv()
    }

    pub fn updates_since(&self, vv: &loro::VersionVector) -> Vec<Vec<u8>> {
        let full = self.doc.oplog_vv();
        let mut pieces = Vec::new();
        for span in full.diff(vv).get_id_spans_left() {
            self.export_span(span, &mut pieces);
        }
        pieces
    }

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

    pub fn document(&self) -> Arc<LoroDoc> {
        self.doc.clone()
    }

    pub fn shares_document(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.doc, &other.doc)
    }

    pub fn doc_id(&self) -> u64 {
        Arc::as_ptr(&self.doc) as usize as u64
    }

    fn open_map(&self) -> Option<LoroMap> {
        self.open
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .map(|open| open.record.clone())
    }

    /// All extension namespaces as one JSON object. A namespace is a child map
    /// of the one root, so it follows the document through rewinds and forks
    /// just like every other field, and no extension needs a root of its own.
    fn extensions(&self) -> serde_json::Map<String, serde_json::Value> {
        let map = self.doc.get_map(EXTENSIONS);
        if map.is_empty() {
            return serde_json::Map::new();
        }
        match serde_json::Value::from(map.get_deep_value()) {
            serde_json::Value::Object(fields) => fields,
            _ => serde_json::Map::new(),
        }
    }

    pub fn ext_get(&self, ns: &str) -> Option<serde_json::Value> {
        self.extensions().get(ns).cloned()
    }

    pub fn ext_set(&self, ns: &str, value: &serde_json::Value) -> Result<(), String> {
        let mut all = self.extensions();
        all.insert(ns.to_string(), value.clone());
        self.put_root(EXTENSIONS, &serde_json::Value::Object(all))
            .map_err(|err| err.to_string())?;
        self.doc.commit();
        Ok(())
    }

    pub fn ext_delete(&self, ns: &str) -> Result<(), String> {
        let mut all = self.extensions();
        all.remove(ns);
        self.put_root(EXTENSIONS, &serde_json::Value::Object(all))
            .map_err(|err| err.to_string())?;
        self.doc.commit();
        Ok(())
    }
}

pub fn corrupt(err: loro::LoroError) -> RideError {
    RideError::Corrupt(format!("conversation: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wit::ride::std_protocol::types::Status;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn counted() -> (Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let counter = Arc::new(AtomicUsize::new(0));
        (counter.clone(), counter)
    }

    #[test]
    fn a_local_state_write_does_not_wake() {
        let conv = Conversation::from_records(&[]).expect("a conversation");
        let (seen, count) = counted();
        let _sub = conv.subscribe_state(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });

        conv.set_state(&Status::Compacting).expect("a local write");
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn extension_namespaces_round_trip_and_delete_independently() {
        let conv = Conversation::from_records(&[]).expect("a conversation");
        assert_eq!(conv.ext_get("persona"), None);

        conv.ext_set("persona", &serde_json::json!({"text": "one"}))
            .expect("a persona write");
        conv.ext_set("profile", &serde_json::json!({"name": "Ada"}))
            .expect("a profile write");
        assert_eq!(
            conv.ext_get("persona"),
            Some(serde_json::json!({"text": "one"}))
        );
        assert_eq!(
            conv.ext_get("profile"),
            Some(serde_json::json!({"name": "Ada"}))
        );

        conv.ext_delete("persona").expect("a delete");
        assert_eq!(conv.ext_get("persona"), None);
        assert_eq!(
            conv.ext_get("profile"),
            Some(serde_json::json!({"name": "Ada"}))
        );
    }

    #[test]
    fn an_imported_state_write_wakes() {
        let conv = Conversation::from_records(&[]).expect("a conversation");
        let other = Conversation::from_records(&[]).expect("another conversation");
        let (seen, count) = counted();
        let _sub = conv.subscribe_state(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });

        other
            .set_state(&Status::Compacting)
            .expect("a write on the other side");
        for update in other.updates_since(&loro::VersionVector::new()) {
            conv.apply(&update).expect("the update lands");
        }
        assert!(count.load(Ordering::SeqCst) >= 1);
    }
}
