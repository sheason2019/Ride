//! The cached conversations this client holds, sharing `DocTable` and
//! `HeldDoc` directly with the daemon side.

use super::{cache, stream};
use crate::channels::{AgentEvent, MovedEvent, PersistEvent, SyncFailedEvent};
use crate::persist::PersistPolicy;
use crate::store::{DocTable, HeldDoc};
use crate::types::{Record, RowMove};
use crate::wire::{Failure, PatchData, SnapshotData};
use std::sync::{Arc, LazyLock, RwLock};

static DOCS: LazyLock<DocTable> = LazyLock::new(DocTable::new);
static SELECTED: LazyLock<RwLock<Option<String>>> = LazyLock::new(|| RwLock::new(None));

pub(crate) fn reset() {
    DOCS.clear();
    *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(crate) fn of(agent_id: &str) -> Result<Arc<HeldDoc>, Failure> {
    DOCS.get(agent_id)
        .ok_or_else(|| Failure::new("unopened", format!("agent `{agent_id}` is not held")))
}

pub(crate) fn selected() -> Option<String> {
    SELECTED.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn select(agent_id: &str) -> Result<(), Failure> {
    *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = Some(agent_id.to_string());
    ensure(agent_id)?;
    if version_of(agent_id).is_some() {
        moved_whole(agent_id);
    }
    stream::open(agent_id);
    Ok(())
}

pub(crate) fn unselect() {
    *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = None;
    stream::close();
}

pub(crate) fn forget(agent_id: &str) {
    drop_copy(agent_id);
}

pub(crate) fn drop_copy(agent_id: &str) {
    DOCS.remove(agent_id);
    cache::remove(agent_id);
}

pub(crate) async fn flush_all() {
    DOCS.flush_all().await;
}

pub(crate) fn version_of(agent_id: &str) -> Option<(String, u64)> {
    of(agent_id).ok()?.conversation.read(|d| {
        (d.meta.seq > 0 && !d.meta.epoch.is_empty()).then(|| (d.meta.epoch.clone(), d.meta.seq))
    })
}

pub(crate) fn ensure(agent_id: &str) -> Result<Arc<HeldDoc>, Failure> {
    if let Some(held) = DOCS.get(agent_id) {
        return Ok(held);
    }
    let held = Arc::new(HeldDoc::open(
        cache::owner(agent_id)?,
        PersistPolicy::client(),
    )?);
    Ok(DOCS.get_or_insert(agent_id, held))
}

pub(crate) fn apply_snapshot(agent_id: &str, snapshot: SnapshotData) -> Result<(), Failure> {
    let held = ensure(agent_id)?;
    let mv = held.apply_snapshot(snapshot);
    announce_move(agent_id, &held, mv);
    Ok(())
}

pub(crate) fn apply_patch(agent_id: &str, patch: PatchData) -> Result<(), Failure> {
    let held = ensure(agent_id)?;
    let mv = held.apply_patch(patch);
    announce_move(agent_id, &held, mv);
    Ok(())
}

pub(crate) fn apply_page(
    agent_id: &str,
    epoch: &str,
    records: Vec<(usize, Record)>,
) -> Result<(), Failure> {
    let held = ensure(agent_id)?;
    if let Some(mv) = held.apply_page(epoch, records) {
        announce_move(agent_id, &held, mv);
    }
    Ok(())
}

pub(crate) fn apply_event(agent_id: &str, seq: u64, event: &AgentEvent) -> Result<(), Failure> {
    let held = ensure(agent_id)?;
    if let Some(mv) = held.apply_remote_event(seq, event) {
        announce_move(agent_id, &held, mv);
    }
    Ok(())
}

pub(crate) fn note_ready(agent_id: &str, epoch: String, seq: u64) {
    if let Ok(held) = of(agent_id) {
        held.conversation.mutate(|d| {
            if d.meta.epoch != epoch || d.meta.seq < seq {
                d.meta.epoch = epoch;
                d.meta.seq = seq;
            }
        });
    }
}

fn announce_move(agent_id: &str, held: &HeldDoc, mv: RowMove) {
    if selected().as_deref() != Some(agent_id) {
        return;
    }
    let (len, live_stamp) = held.conversation.read(|d| (d.row_count(), d.live_stamp()));
    let event = match mv {
        RowMove::Whole => PersistEvent::Moved(MovedEvent {
            agent_id: agent_id.to_string(),
            whole: true,
            listing: Some(len as u64),
            changed: Vec::new(),
            live_stamp,
        }),
        RowMove::Rows { listing, changed } => PersistEvent::Moved(MovedEvent {
            agent_id: agent_id.to_string(),
            whole: false,
            listing: listing.map(|n| n as u64),
            changed: changed.into_iter().map(|n| n as u64).collect(),
            live_stamp,
        }),
    };
    announce(event);
}

pub(crate) fn moved_whole(agent_id: &str) {
    if selected().as_deref() != Some(agent_id) {
        return;
    }
    let (listing, live_stamp) = match of(agent_id) {
        Ok(held) => held
            .conversation
            .read(|d| (Some(d.row_count() as u64), d.live_stamp())),
        Err(_) => (None, String::new()),
    };
    announce(PersistEvent::Moved(MovedEvent {
        agent_id: agent_id.to_string(),
        whole: true,
        listing,
        changed: Vec::new(),
        live_stamp,
    }));
}

pub(crate) fn announce(event: PersistEvent) {
    if let Ok(bytes) = serde_json::to_vec(&event) {
        let ctx = crate::ride::kernel::ride_network_host::Context::new();
        ctx.set_value("request", &bytes);
        ctx.set_value("callback", b"1".as_slice());
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            let _ = crate::ride::kernel::ride_network_host::emit(
                crate::channels::EVENT_CHANNEL.to_string(),
                &ctx,
            )
            .await;
        }));
    }
}

pub(crate) fn failed(agent_id: &str, failure: Failure) {
    announce(PersistEvent::SyncFailed(SyncFailedEvent {
        agent_id: agent_id.to_string(),
        failure,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Conversation;
    use crate::ride::std_agent::events::StatusChangedEvent;
    use crate::types::Status;
    use uuid::Uuid;

    fn hold(agent_id: &str, conv: Conversation) {
        DOCS.insert(agent_id, Arc::new(HeldDoc::in_memory(conv)));
        *SELECTED.write().unwrap_or_else(|e| e.into_inner()) = Some(agent_id.to_string());
    }

    #[test]
    fn a_copy_with_no_base_names_no_version_to_the_daemon() {
        let agent_id = format!("empty-{}", Uuid::new_v4());
        hold(&agent_id, Conversation::new_empty());
        assert_eq!(version_of(&agent_id), None);
    }

    #[test]
    fn a_copy_with_a_base_names_the_version_it_stands_at() {
        let agent_id = format!("based-{}", Uuid::new_v4());
        let conv = Conversation::new_empty();
        conv.project(AgentEvent::StatusChanged(StatusChangedEvent {
            agent_id: agent_id.clone(),
            status: Status::Answering,
            inbox_id: None,
        }));
        hold(&agent_id, conv);
        let (epoch, seq) = version_of(&agent_id).expect("version");
        assert!(!epoch.is_empty());
        assert_eq!(seq, 1);
    }
}
