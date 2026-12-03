//! The conversation document: one Loro document per agent, holding the
//! history, the inbox, the tallies, the config and the extension namespaces.
//!
//! This is the one place the schema is written and read. The workspace's side
//! writes records into it as a turn runs and reads them back when a turn is
//! prepared; a client's side reads the rows a screen draws and writes only the
//! few things a screen decides — a message, a wish, a model. Both speak one
//! schema because this module holds it once instead of each side holding its
//! own copy.

mod draft;
mod inbox;
mod read;
mod rows;
mod write;

use crate::types::{Record, Spent, State, Status};
use loro::{ContainerTrait, ExportMode, LoroDoc, LoroMap, LoroText, Subscription};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub(crate) use read::*;
pub(crate) use rows::RowTouched;
pub(crate) use write::*;

/// How large one exported update piece may be before it is split in two. A
/// snapshot of tens of megabytes is handed to a reader a frame at a time, so
/// no single piece stalls a link.
const FRAME_BYTES: usize = 256 * 1024;

pub(crate) const PROMPTS: &str = "prompts";
pub(crate) const CALL: &str = "call";
pub(crate) const RESULT: &str = "result";
pub(crate) const ID: &str = "id";
pub(crate) const WRITING: &str = "writing";
pub(crate) const BLOCKS: &str = "blocks";
pub(crate) const TEXT: &str = "text";
pub(crate) const SIGNATURE: &str = "signature";
pub(crate) const SPENT: &str = "spent";
pub(crate) const INBOX: &str = "inbox";
pub(crate) const EXTENSIONS: &str = "extensions";
pub(crate) const STATE: &str = "state";
pub(crate) const CONFIG: &str = "config";
pub(crate) const RECOVERY_COUNT: &str = "recovery_count";
pub(crate) const RECOVERY_WINDOW_AT: &str = "recovery_window_at";

/// How long a recovery window lasts, and how many restarts within it are
/// tried before the breaker stops resuming a turn that keeps dying.
pub const RECOVERY_WINDOW_SECS: i64 = 300;
pub const RECOVERY_MAX_ATTEMPTS: u32 = 3;

/// The document an agent's conversation is.
#[derive(Clone)]
pub struct Conversation {
    doc: Arc<LoroDoc>,
    /// The record a stream is writing into, when this instance holds one: the
    /// handle the next token is appended through, so a stream of a token at a
    /// time does not look its place up again.
    open: Arc<Mutex<Option<Open>>>,
}

impl std::fmt::Debug for Conversation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conversation").finish_non_exhaustive()
    }
}

/// The record a stream is writing into, with the block it appends to.
#[derive(Debug, Clone)]
pub(crate) struct Open {
    pub(crate) record: LoroMap,
    pub(crate) block: Option<LoroText>,
    pub(crate) kind: String,
    pub(crate) call: Option<String>,
}

impl Conversation {
    pub fn open_snapshot(snapshot: &[u8]) -> Result<Self, String> {
        let doc = LoroDoc::new();
        doc.import(snapshot).map_err(corrupt)?;
        Ok(Self::from_doc(doc))
    }

    pub fn from_doc(doc: LoroDoc) -> Self {
        Self {
            doc: Arc::new(doc),
            open: Arc::default(),
        }
    }

    /// Drops a draft a dead process left marked: a stream that stopped
    /// mid-record is no stream this instance is writing.
    pub fn clear_writing(&self) -> Result<(), String> {
        if !self.doc.get_map(WRITING).is_empty() {
            self.stop_draft()?;
        }
        Ok(())
    }

    pub fn document(&self) -> Arc<LoroDoc> {
        self.doc.clone()
    }

    pub fn snapshot(&self) -> Result<Vec<u8>, String> {
        self.doc.compact_change_store();
        self.doc
            .export(ExportMode::Snapshot)
            .map_err(|err| format!("conversation export: {err}"))
    }

    pub fn version_now(&self) -> loro::VersionVector {
        self.doc.oplog_vv()
    }

    pub fn apply(&self, update: &[u8]) -> Result<loro::VersionVector, String> {
        let landed = self.doc.import(update).map_err(corrupt)?;
        let mut vv = loro::VersionVector::new();
        for (peer, (_start, end)) in landed.success.iter() {
            vv.insert(*peer, *end);
        }
        Ok(vv)
    }

    /// The ops this document holds past `from`, whole.
    pub fn update_since(&self, from: &loro::VersionVector) -> Option<Vec<u8>> {
        self.doc.export(ExportMode::updates(from)).ok()
    }

    /// The ops this document holds past `from`, split into pieces no larger
    /// than a frame: a reader catches up a piece at a time instead of waiting
    /// on one export of everything it missed.
    pub fn updates_since(&self, from: &loro::VersionVector) -> Vec<Vec<u8>> {
        let full = self.doc.oplog_vv();
        let mut pieces = Vec::new();
        for span in full.diff(from).get_id_spans_left() {
            self.export_span(span, &mut pieces);
        }
        pieces
    }

    fn export_span(&self, span: loro::IdSpan, pieces: &mut Vec<Vec<u8>>) {
        let Ok(piece) = self
            .doc
            .export(ExportMode::updates_in_range(std::slice::from_ref(&span)))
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

    /// A cheap identity for the document, so a reader can tell whether the
    /// conversation it holds is the one it held a moment ago.
    pub fn doc_id(&self) -> u64 {
        Arc::as_ptr(&self.doc) as usize as u64
    }

    /// Wakes `wake` on every change the document makes — a local write or one
    /// that arrived from the far end.
    pub fn subscribe(&self, wake: impl Fn() + Send + Sync + 'static) -> Subscription {
        self.doc.subscribe_root(Arc::new(move |_| wake()))
    }

    /// Wakes `wake` only for a state written from the far end — a client
    /// asking for a stop or a compaction, arriving as an import. A state this
    /// instance writes itself is not a request from anybody.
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

    fn open_map(&self) -> Option<LoroMap> {
        self.open
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .map(|open| open.record.clone())
    }

    pub(crate) fn set_open(&self, open: Option<Open>) {
        *self.open.lock().unwrap_or_else(|err| err.into_inner()) = open;
    }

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

    /// Re-binds the stream handle from the record the document says is being
    /// written, when this instance holds none: a replacement that opens a
    /// conversation mid-stream resumes appending to the same record instead of
    /// starting a second one.
    ///
    /// The block it resumes is the one already there — the last text block of a
    /// tool result, or the last text or thinking block of an assistant record —
    /// so a resumed stream appends to what the screen already reads instead of
    /// forking a second block beside it.
    pub(crate) fn rebind_open(&self) -> Result<(), String> {
        if self.open_map().is_some() {
            return Ok(());
        }
        let Some(wid) = self.writing() else {
            return Ok(());
        };
        let Some(entry) = self.record_map_of(wid) else {
            return Ok(());
        };
        self.bind_from(entry)
    }

    /// What this document says the agent is doing, or none when it has not
    /// said: what a screen opens on before any run has written a state.
    pub fn state(&self) -> Option<Status> {
        match string_at(&self.doc.get_map(STATE), "run")?.as_str() {
            "idle" => Some(Status::Idle),
            "answering" => Some(Status::Answering),
            "compacting" => Some(Status::Compacting),
            "interrupted" => Some(Status::Interrupted),
            _ => None,
        }
    }

    pub(crate) fn extensions(&self) -> serde_json::Map<String, serde_json::Value> {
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
        self.put_root(EXTENSIONS, &serde_json::Value::Object(all))?;
        self.doc.commit();
        Ok(())
    }

    pub fn ext_delete(&self, ns: &str) -> Result<(), String> {
        let mut all = self.extensions();
        all.remove(ns);
        self.put_root(EXTENSIONS, &serde_json::Value::Object(all))?;
        self.doc.commit();
        Ok(())
    }
}

pub(crate) fn corrupt(err: loro::LoroError) -> String {
    format!("conversation: {err}")
}

/// What the rows moved, from the tracker's tally and the listing's length
/// before and now. A tracker that could not name its rows says the whole
/// conversation moved.
pub fn row_move(touched: RowTouched, previous_len: usize, len: usize) -> crate::types::RowMove {
    let listing = (len != previous_len).then_some(len);
    if touched.unmappable {
        return crate::types::RowMove::Whole;
    }
    let mut changed = std::collections::BTreeSet::new();
    for row in touched.owners.values() {
        changed.insert(*row);
    }
    if let Some(from) = touched.structure_from {
        if from > 0 {
            changed.insert(from - 1);
        }
        changed.extend(from..len);
    }
    if changed.len() > crate::types::MAX_NAMED_ROWS {
        return crate::types::RowMove::Whole;
    }
    crate::types::RowMove::Rows {
        listing,
        changed: changed.into_iter().collect(),
    }
}

/// The status word a document keeps, and the status it means. `failed` carries
/// its message inside the state map, beside the word.
pub(crate) fn status_name(status: &Status) -> &'static str {
    match status {
        Status::Idle => "idle",
        Status::Answering => "answering",
        Status::Compacting => "compacting",
        Status::Interrupted | Status::Failed(_) => "interrupted",
    }
}

pub(crate) fn spent_of(conversation: &Conversation) -> Spent {
    let map = conversation.doc.get_map(SPENT);
    let count = |key: &str| match map.get(key) {
        Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(n))) => u64::try_from(n).ok(),
        _ => None,
    };
    Spent {
        input_tokens: count("input_tokens"),
        output_tokens: count("output_tokens"),
        cache_read_tokens: count("cache_read_tokens"),
        cache_write_tokens: count("cache_write_tokens"),
    }
}
