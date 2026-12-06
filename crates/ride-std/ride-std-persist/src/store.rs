//! Shared held-conversation lifecycle (`HeldDoc`) and open table (`DocTable`)
//! used by both daemon-side persistence and client-side cached replicas.

use crate::channels::AgentEvent;
use crate::conversation::{Conversation, ConversationStore};
use crate::db::EXPORT_FILE;
use crate::persist::{PersistPolicy, Persister, conversation_dir, db_path, start_persisting_with};
use crate::types::RowMove;
use crate::wire::{Failure, PatchData, SnapshotData};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

/// One opened conversation on either side of the wire.
pub(crate) struct HeldDoc {
    pub(crate) home: PathBuf,
    pub(crate) conversation: Conversation,
    persister: Option<Persister>,
}

impl HeldDoc {
    pub(crate) fn open(home: PathBuf, policy: PersistPolicy) -> Result<Self, Failure> {
        let dir = conversation_dir(&home);
        std::fs::create_dir_all(&dir)
            .map_err(|err| Failure::new("io", format!("{}: {err}", dir.display())))?;
        let conversation =
            Conversation::open(&db_path(&home)).map_err(|err| Failure::new("corrupt", err))?;
        let persister = start_persisting_with(conversation.store_arc(), policy);
        Ok(Self {
            home,
            conversation,
            persister: Some(persister),
        })
    }

    pub(crate) fn mark(&self, streaming: bool) {
        if let Some(persister) = &self.persister {
            persister.mark(streaming);
        }
    }

    pub(crate) fn project(&self, event: AgentEvent) -> Option<RowMove> {
        let (_, mv, streaming) = self.conversation.project(event)?;
        self.mark(streaming);
        Some(mv)
    }

    pub(crate) fn apply_remote_event(&self, seq: u64, event: &AgentEvent) -> Option<RowMove> {
        let (mv, streaming) = self.conversation.apply_remote_event(seq, event)?;
        self.mark(streaming);
        Some(mv)
    }

    pub(crate) fn apply_snapshot(&self, snapshot: SnapshotData) -> RowMove {
        let mv = self.conversation.apply_snapshot(snapshot);
        self.mark(false);
        mv
    }

    pub(crate) fn apply_patch(&self, patch: PatchData) -> RowMove {
        let mv = self.conversation.apply_patch(patch);
        self.mark(false);
        mv
    }

    pub(crate) fn apply_page(
        &self,
        epoch: &str,
        records: Vec<(usize, crate::types::Record)>,
    ) -> Option<RowMove> {
        let mv = self.conversation.apply_page(epoch, records)?;
        self.mark(false);
        Some(mv)
    }

    pub(crate) fn mutate_dirty<T>(&self, f: impl FnOnce(&mut ConversationStore) -> T) -> T {
        let out = self.conversation.mutate(f);
        self.mark(false);
        out
    }

    pub(crate) async fn flush(&self) {
        if let Some(persister) = &self.persister {
            persister.persisted().await;
        } else {
            let _ = self.conversation.read(|d| d.flush_dirty());
        }
    }

    pub(crate) async fn write_snapshot_now(&self) -> Result<PathBuf, Failure> {
        self.flush().await;
        let dir = conversation_dir(&self.home);
        std::fs::create_dir_all(&dir)
            .map_err(|err| Failure::new("io", format!("{}: {err}", dir.display())))?;
        let export = dir.join(EXPORT_FILE);
        self.conversation
            .backup_to(&export)
            .map_err(|err| Failure::new("io", format!("{}: {err}", export.display())))?;
        Ok(export)
    }

    #[cfg(test)]
    pub(crate) fn in_memory(conversation: Conversation) -> Self {
        Self {
            home: PathBuf::new(),
            conversation,
            persister: None,
        }
    }
}

/// Concurrent map of open `HeldDoc` handles, shared by daemon and client.
pub(crate) struct DocTable {
    docs: RwLock<HashMap<String, Arc<HeldDoc>>>,
}

impl DocTable {
    pub(crate) fn new() -> Self {
        Self {
            docs: RwLock::new(HashMap::new()),
        }
    }

    pub(crate) fn get(&self, id: &str) -> Option<Arc<HeldDoc>> {
        self.docs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub(crate) fn get_or_insert(&self, id: &str, doc: Arc<HeldDoc>) -> Arc<HeldDoc> {
        self.docs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id.to_string())
            .or_insert(doc)
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn insert(&self, id: &str, doc: Arc<HeldDoc>) {
        self.docs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), doc);
    }

    pub(crate) fn remove(&self, id: &str) {
        self.docs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    pub(crate) fn clear(&self) {
        self.docs.write().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub(crate) async fn flush_all(&self) {
        let all: Vec<Arc<HeldDoc>> = self
            .docs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for held in all {
            held.flush().await;
        }
    }
}
