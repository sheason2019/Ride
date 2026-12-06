//! Shared held-conversation lifecycle (`HeldDoc`) and open table (`DocTable`)
//! used by both daemon-side persistence and client-side cached replicas.

use crate::channels::AgentEvent;
use crate::conversation::{Conversation, ConversationData, PatchData};
use crate::persist::{
    PersistPolicy, Persister, SNAPSHOT, conversation_dir, read_data, start_persisting_with,
    write_snapshot_sync,
};
use crate::types::RowMove;
use crate::wire::Failure;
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
        let data = read_data(&dir).map_err(|err| Failure::new("corrupt", err))?;
        let conversation = Conversation::new(data);
        let persister = start_persisting_with(conversation.data_arc(), dir, policy);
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

    pub(crate) fn apply_snapshot(&self, snapshot: ConversationData) -> RowMove {
        let mv = self.conversation.apply_snapshot(snapshot);
        self.mark(false);
        mv
    }

    pub(crate) fn apply_patch(&self, patch: PatchData) -> RowMove {
        let mv = self.conversation.apply_patch(patch);
        self.mark(false);
        mv
    }

    pub(crate) fn mutate_dirty<T>(&self, f: impl FnOnce(&mut ConversationData) -> T) -> T {
        let out = self.conversation.mutate(f);
        self.mark(false);
        out
    }

    pub(crate) async fn flush(&self) {
        if let Some(persister) = &self.persister {
            persister.persisted().await;
        }
    }

    pub(crate) async fn write_snapshot_now(&self) -> Result<PathBuf, Failure> {
        self.flush().await;
        let dir = conversation_dir(&self.home);
        let path = dir.join(SNAPSHOT);
        if !path.exists() {
            write_snapshot_sync(&self.conversation.data_arc(), &dir)
                .map_err(|err| Failure::new("io", format!("{}: {err}", dir.display())))?;
        }
        Ok(path)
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
