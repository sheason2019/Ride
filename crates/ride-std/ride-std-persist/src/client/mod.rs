//! A screen's side: the cached conversations, the stream that keeps them
//! current, and what a screen asks of them.

mod cache;
mod replica;
mod stream;

use crate::channels::{ClientReply, ClientRequest, RowsReply, SnapshotReply};
use crate::wire::{FETCH_PAGE_SIZE, Failure};

/// Ends active streams and flushes cached snapshots before module shutdown.
pub(crate) async fn teardown() {
    replica::unselect();
    replica::flush_all().await;
}

pub(crate) async fn handle(request: ClientRequest) -> Result<ClientReply, Failure> {
    match request {
        ClientRequest::Init(cache_root) => {
            cache::init(&cache_root)?;
            replica::reset();
            Ok(ClientReply::Done)
        }
        ClientRequest::Select(agent_id) => {
            replica::select(&agent_id)?;
            Ok(ClientReply::Done)
        }
        ClientRequest::Unselect => {
            replica::unselect();
            Ok(ClientReply::Done)
        }
        ClientRequest::Rows(req) => {
            let held = replica::of(&req.agent_id)?;
            let index = req.index as usize;
            let (entry, results, row_count) = held.conversation.read(|d| {
                (
                    d.record_at(index),
                    d.results_of(index),
                    d.row_count() as u64,
                )
            });
            if entry.is_none() && req.index < row_count {
                let start = (req.index / u64::from(FETCH_PAGE_SIZE)) * u64::from(FETCH_PAGE_SIZE);
                stream::request_page(&req.agent_id, start, FETCH_PAGE_SIZE);
            }
            Ok(ClientReply::Rows(RowsReply {
                entry,
                results,
                row_count,
            }))
        }
        ClientRequest::Snapshot(agent_id) => {
            let held = replica::of(&agent_id)?;
            let doc_id = held.conversation.doc_id();
            let (row_count, inbox, status, stamp) = held.conversation.read(|d| {
                (
                    d.row_count() as u64,
                    d.meta.inbox.clone(),
                    d.meta.state.clone(),
                    d.live_stamp(),
                )
            });
            Ok(ClientReply::Snapshot(SnapshotReply {
                doc_id,
                row_count,
                inbox,
                status,
                stamp,
            }))
        }
        ClientRequest::Forget(agent_id) => {
            replica::forget(&agent_id);
            Ok(ClientReply::Done)
        }
        ClientRequest::Flush => {
            replica::flush_all().await;
            Ok(ClientReply::Done)
        }
    }
}
