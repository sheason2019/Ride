//! The conversation's inbox: the queued turns waiting to run, and the removal
//! that carries a taken turn out of the document.

use super::*;
use crate::ride::std_provider::types::Role;
use crate::types::InboxEntry;
use loro::{Container, ExportMode, LoroDoc, LoroMap};

impl Conversation {
    pub fn inbox_remove(&self, id: &str) -> Result<bool, String> {
        let Some(at) = self.inbox_position(id) else {
            return Ok(false);
        };
        self.doc.get_list(INBOX).delete(at, 1).map_err(corrupt)?;
        self.doc.commit();
        Ok(true)
    }

    pub fn inbox_append(&self, entry: &InboxEntry) -> Result<Vec<u8>, String> {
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
            .map_err(|err| format!("inbox update: {err}"))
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
    Some(InboxEntry {
        id: uuid_at(map, "id")?,
        role: role_of(map).unwrap_or(Role::User),
        content: blocks_of(map),
        sent_at: time_at(map, "sent_at")?,
        taken: time_at(map, "taken"),
        notification: matches!(
            map.get("notification"),
            Some(loro::ValueOrContainer::Value(loro::LoroValue::Bool(true)))
        ),
        extra: extra_of(map),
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
                if inbox_at(&map).is_some_and(|entry| entry.id.to_string() == id)
        )
    })
}

fn role_of(map: &LoroMap) -> Option<Role> {
    match string_at(map, "role")?.as_str() {
        "user" => Some(Role::User),
        "tool_result" => Some(Role::ToolResult),
        "assistant" => Some(Role::Assistant),
        "system" => Some(Role::System),
        _ => None,
    }
}

pub(crate) fn write_inbox(map: &LoroMap, entry: &InboxEntry) -> Result<(), String> {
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
    if entry.extra.is_empty() {
        map.delete("extra").map_err(corrupt)?;
    } else {
        put_data(
            map,
            "extra",
            &serde_json::to_value(&entry.extra).unwrap_or(serde_json::Value::Null),
        )?;
    }
    put_blocks(map, &entry.content)
}
