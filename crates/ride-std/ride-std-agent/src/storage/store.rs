//! Held-conversation table and Center lifecycle wrapper (`HeldDoc` & `DocTable`).

use super::conversation::{Conversation, ConversationStore};
use super::db::EXPORT_FILE;
use super::persist::{PersistPolicy, Persister, conversation_dir, db_path, start_persisting_with};
use super::types::{AgentEvent, Failure};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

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

    pub(crate) fn project(&self, event: AgentEvent) -> bool {
        let Some((_seq, streaming)) = self.conversation.project(event) else {
            return false;
        };
        if let Some(persister) = &self.persister {
            persister.mark(streaming);
        }
        true
    }

    pub(crate) fn mutate_dirty<T>(&self, f: impl FnOnce(&mut ConversationStore) -> T) -> T {
        let out = self.conversation.mutate(f);
        if let Some(persister) = &self.persister {
            persister.mark(false);
        }
        out
    }

    pub(crate) async fn flush(&self) {
        if let Some(persister) = &self.persister {
            persister.persisted().await;
        } else {
            let _ = self.conversation.read(|d| d.flush_dirty());
        }
    }

    pub(crate) async fn snapshot_bytes(&self) -> Result<Vec<u8>, Failure> {
        self.flush().await;
        let dir = conversation_dir(&self.home);
        std::fs::create_dir_all(&dir)
            .map_err(|err| Failure::new("io", format!("{}: {err}", dir.display())))?;
        let export = dir.join(EXPORT_FILE);
        self.conversation
            .backup_to(&export)
            .map_err(|err| Failure::new("io", format!("{}: {err}", export.display())))?;
        let bytes = std::fs::read(&export)
            .map_err(|err| Failure::new("io", format!("{}: {err}", export.display())))?;
        let _ = std::fs::remove_file(&export);
        Ok(bytes)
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

    pub(crate) fn remove(&self, id: &str) {
        self.docs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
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
