//! A screen's side: the cached conversations, the stream that keeps them
//! current, and what a screen asks of them.

mod cache;
mod replica;
mod stream;

use crate::channels::{ClientReply, ClientRequest};
use crate::wire::Failure;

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
            Ok(ClientReply::default())
        }
        ClientRequest::Select(agent_id) => {
            replica::select(&agent_id)?;
            Ok(ClientReply::default())
        }
        ClientRequest::Unselect => {
            replica::unselect();
            Ok(ClientReply::default())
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
            Ok(ClientReply {
                entry,
                results: Some(results),
                row_count: Some(row_count),
                ..Default::default()
            })
        }
        ClientRequest::Snapshot(agent_id) => {
            let held = replica::of(&agent_id)?;
            let doc_id = held.conversation.doc_id();
            let (row_count, inbox, status, stamp) = held.conversation.read(|d| {
                (
                    d.row_count() as u64,
                    d.inbox.clone(),
                    d.state.clone(),
                    d.live_stamp(),
                )
            });
            Ok(ClientReply {
                doc_id: Some(doc_id),
                row_count: Some(row_count),
                inbox: Some(inbox),
                status,
                stamp: Some(stamp),
                ..Default::default()
            })
        }
        ClientRequest::Forget(agent_id) => {
            replica::forget(&agent_id);
            Ok(ClientReply::default())
        }
    }
}
