//! Held-conversation table and Central lifecycle wrapper (`HeldDoc` & `DocTable`).

use super::conversation::{Conversation, ConversationStore};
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
        let res = if let Some(persister) = &self.persister {
            persister.persisted().await
        } else {
            self.conversation.read(|d| d.flush_dirty())
        };
        if let Err(err) = res {
            eprintln!("warning: held doc flush failed: {err}");
        }
    }

    pub(crate) fn close(&self) {
        self.conversation.mutate(ConversationStore::close);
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

    pub(crate) fn get_or_insert(&self, id: &str, doc: Arc<HeldDoc>) -> (Arc<HeldDoc>, bool) {
        let mut guard = self.docs.write().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(id) {
            (Arc::clone(existing), false)
        } else {
            guard.insert(id.to_string(), Arc::clone(&doc));
            (doc, true)
        }
    }

    pub(crate) fn remove(&self, id: &str) {
        let removed = self
            .docs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        if let Some(held) = removed {
            held.close();
        }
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

    pub(crate) fn close_all(&self) {
        let all: Vec<Arc<HeldDoc>> = self
            .docs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, held)| held)
            .collect();
        for held in all {
            held.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn remove_closes_sqlite_handle_even_when_background_store_arc_survives() {
        let home = std::env::temp_dir().join(format!("ride-agent-doc-close-{}", Uuid::new_v4()));
        let dir = conversation_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        let conversation = Conversation::open(&db_path(&home)).unwrap();
        let _bg_store = conversation.store_arc();
        let held = Arc::new(HeldDoc {
            home: home.clone(),
            conversation,
            persister: None,
        });
        let table = DocTable::new();
        table.get_or_insert("agent-1", held);

        table.remove("agent-1");

        std::fs::remove_dir_all(&home).unwrap();
        assert!(!home.exists());
    }
}
