//! The conversation itself: one Loro document per agent, owned and mutated by
//! the workspace module.

mod collect;
mod draft;
mod inbox;
mod rows;
mod write;

pub(crate) use rows::*;
pub(crate) use write::*;

use crate::doc::error::RideError;
use crate::doc::prompt::State;
use crate::doc::store::model::prompts;
use crate::ride::std_provider::types::{ContentBlock, Role, ToolResult};
use chrono::{DateTime, Utc};
use loro::{ContainerTrait, ExportMode, LoroDoc, LoroMap, LoroText, Subscription};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const FRAME_BYTES: usize = 256 * 1024;
const PROMPTS: &str = "prompts";
const CALL: &str = "call";
const RESULT: &str = "result";
const ID: &str = "id";
const WRITING: &str = "writing";
const BLOCKS: &str = "blocks";
const TEXT: &str = "text";
const SIGNATURE: &str = "signature";
const SPENT: &str = "spent";
const INBOX: &str = "inbox";
const EXTENSIONS: &str = "extensions";
const STATE: &str = "state";
const CONFIG: &str = "config";
const RECOVERY_COUNT: &str = "recovery_count";
const RECOVERY_WINDOW_AT: &str = "recovery_window_at";
pub const RECOVERY_WINDOW_SECS: i64 = 300;
pub const RECOVERY_MAX_ATTEMPTS: u32 = 3;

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

#[derive(Debug, Clone)]
pub(crate) struct Open {
    pub(crate) record: LoroMap,
    pub(crate) block: Option<LoroText>,
    pub(crate) kind: String,
    pub(crate) call: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxEntry {
    pub id: Uuid,
    pub role: Role,
    pub content: Vec<ContentBlock>,
    pub sent_at: DateTime<Utc>,
    #[serde(
        default,
        skip_serializing_if = "crate::doc::types_ext::Extra::is_empty"
    )]
    pub extra: crate::doc::types_ext::Extra,
    #[serde(default)]
    pub taken: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notification: bool,
}

impl InboxEntry {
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

    pub fn from_doc(doc: LoroDoc) -> Self {
        Self {
            doc: Arc::new(doc),
            open: Arc::default(),
        }
    }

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

    fn open_map(&self) -> Option<LoroMap> {
        self.open
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .map(|open| open.record.clone())
    }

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
    use crate::doc::status::Status;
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
