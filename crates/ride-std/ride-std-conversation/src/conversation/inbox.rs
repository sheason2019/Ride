//! The inbox: what a client or a source left for the agent before its
//! runtime stood, taken in one turn at a time, held against the document
//! the same way the history is.

use super::*;
use crate::error::RideError;
use crate::wit::ride::std_protocol::types::Role;
use chrono::{DateTime, Utc};
use loro::{Container, ExportMode, LoroDoc, LoroMap};

impl Conversation {
    pub fn inbox_remove(&self, id: &str) -> Result<bool, RideError> {
        let Some(at) = self.inbox_position(id) else {
            return Ok(false);
        };
        self.doc.get_list(INBOX).delete(at, 1).map_err(corrupt)?;
        self.doc.commit();
        Ok(true)
    }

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

    pub fn inbox_mark_taken(&self, id: &str, at: DateTime<Utc>) -> Result<bool, RideError> {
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

    pub fn inbox_release_taken(&self) -> Result<(), RideError> {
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

    pub fn inbox_position(&self, id: &str) -> Option<usize> {
        inbox_position_of(&self.doc, id)
    }

    pub fn apply(&self, update: &[u8]) -> Result<loro::VersionVector, RideError> {
        let landed = self.doc.import(update).map_err(corrupt)?;
        let mut vv = loro::VersionVector::new();
        for (peer, (_start, end)) in landed.success.iter() {
            vv.insert(*peer, *end);
        }
        Ok(vv)
    }

    pub fn update_since(&self, vv: &loro::VersionVector) -> Option<Vec<u8>> {
        self.doc.export(loro::ExportMode::updates(vv)).ok()
    }

    pub fn inbox(&self) -> Vec<InboxEntry> {
        inbox_of(&self.doc)
    }

    pub fn inbox_count(&self) -> usize {
        self.doc.get_list(INBOX).len()
    }

    /// Whether an entry waits to be taken in, read without decoding any
    /// content: a subscriber asks this on every change the document makes,
    /// and the blocks of the entries already there are the bulk of it.
    pub fn inbox_has_waiting(&self) -> bool {
        let list = self.doc.get_list(INBOX);
        (0..list.len()).any(|at| {
            let Some(loro::ValueOrContainer::Container(Container::Map(entry))) = list.get(at)
            else {
                return false;
            };
            // An entry with no id or send time is not one `inbox` reads at
            // all, so it never counts as waiting.
            uuid_at(&entry, "id").is_some()
                && time_at(&entry, "sent_at").is_some()
                && time_at(&entry, "taken").is_none()
        })
    }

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
}

pub fn inbox_at(map: &LoroMap) -> Option<InboxEntry> {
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
        extra: extra_of(map),
    })
}

pub fn inbox_of(doc: &LoroDoc) -> Vec<InboxEntry> {
    let list = doc.get_list(INBOX);
    (0..list.len())
        .filter_map(|at| match list.get(at) {
            Some(loro::ValueOrContainer::Container(Container::Map(map))) => inbox_at(&map),
            _ => None,
        })
        .collect()
}

pub fn inbox_position_of(doc: &LoroDoc, id: &str) -> Option<usize> {
    let list = doc.get_list(INBOX);
    (0..list.len()).position(|at| {
        matches!(
            list.get(at),
            Some(loro::ValueOrContainer::Container(Container::Map(map)))
                if inbox_at(&map).is_some_and(|entry| entry.id.to_string() == id)
        )
    })
}
