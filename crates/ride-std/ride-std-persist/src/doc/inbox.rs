//! The conversation's inbox: the queued turns waiting to run, and the removal
//! that carries a taken turn out of the document.

use super::*;
use crate::ride::std_provider::types::Role;
use crate::types::InboxEntry;
use loro::{Container, LoroDoc, LoroMap};

impl Conversation {
    pub fn inbox_remove(&self, id: &str) -> Result<bool, String> {
        let Some(at) = self.inbox_position(id) else {
            return Ok(false);
        };
        self.doc.get_list(INBOX).delete(at, 1).map_err(corrupt)?;
        self.doc.commit();
        Ok(true)
    }

    pub fn inbox_append(&self, entry: &InboxEntry) -> Result<(), String> {
        let map = self
            .doc
            .get_list(INBOX)
            .push_container(LoroMap::new())
            .map_err(corrupt)?;
        write_inbox(&map, entry)?;
        self.doc.commit();
        Ok(())
    }

    pub fn inbox_position(&self, id: &str) -> Option<usize> {
        inbox_position_of(&self.doc, id)
    }

    pub fn inbox(&self) -> Vec<InboxEntry> {
        inbox_of(&self.doc)
    }

    pub fn inbox_count(&self) -> usize {
        self.doc.get_list(INBOX).len()
    }
}

fn inbox_at(map: &LoroMap) -> Option<InboxEntry> {
    let extra = extra_of(map);
    Some(InboxEntry {
        id: string_at(map, "id")?,
        role: role_at(map).unwrap_or(Role::User),
        content: blocks_of(map),
        sent_at: string_at(map, "sent_at")?,
        extra_json: (!extra.is_empty())
            .then(|| serde_json::to_string(&extra).ok())
            .flatten(),
        taken: string_at(map, "taken"),
        notification: matches!(
            map.get("notification"),
            Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
        ),
    })
}

fn inbox_of(doc: &LoroDoc) -> Vec<InboxEntry> {
    let list = doc.get_list(INBOX);
    (0..list.len())
        .filter_map(|at| match list.get(at) {
            Some(loro::ValueOrContainer::Container(Container::Map(map))) => inbox_at(&map),
            _ => None,
        })
        .collect()
}

fn inbox_position_of(doc: &LoroDoc, id: &str) -> Option<usize> {
    let list = doc.get_list(INBOX);
    (0..list.len()).position(|at| {
        matches!(
            list.get(at),
            Some(loro::ValueOrContainer::Container(Container::Map(map)))
                if string_at(&map, "id").as_deref() == Some(id)
        )
    })
}

pub(crate) fn write_inbox(map: &LoroMap, entry: &InboxEntry) -> Result<(), String> {
    map.insert("id", entry.id.as_str()).map_err(corrupt)?;
    map.insert("role", role_name(entry.role)).map_err(corrupt)?;
    map.insert("sent_at", entry.sent_at.as_str())
        .map_err(corrupt)?;
    match entry.taken.as_deref() {
        Some(at) => map.insert("taken", at).map_err(corrupt)?,
        None => {
            map.delete("taken").map_err(corrupt)?;
        }
    };
    if entry.notification {
        map.insert("notification", true).map_err(corrupt)?;
    } else {
        map.delete("notification").map_err(corrupt)?;
    }
    let extra = entry
        .extra_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .filter(|val| val.as_object().is_some_and(|obj| !obj.is_empty()));
    match extra {
        Some(value) => put_data(map, "extra", &value)?,
        None => {
            map.delete("extra").map_err(corrupt)?;
        }
    }
    put_blocks(map, &entry.content)
}
