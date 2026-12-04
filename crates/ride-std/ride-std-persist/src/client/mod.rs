//! A screen's side: the cached documents, the stream that keeps them current,
//! and what a screen asks of them.
//!
//! A client holds one conversation selected at a time. Its copy is the document
//! the daemon holds, caught up from the version the cache already stands at and
//! kept current by the `agent-events` stream the client opens itself. What a
//! screen decides — a message, a wish, a model — is written here and pushed the
//! same way the daemon's own writes arrive: as ops on the same document.

mod cache;
mod replica;
mod stream;

use crate::channels::{ClientReply, ClientRequest};
use crate::wire::Failure;

pub(crate) fn has_selected() -> bool {
    replica::selected().is_some()
}

/// What the client side answers one request with: the request's own reply, or
/// the refusal that stopped it.
pub(crate) async fn handle(request: ClientRequest) -> Result<ClientReply, Failure> {
    match request {
        ClientRequest::Init(cache_root) => {
            cache::init(&cache_root)?;
            replica::reset();
            Ok(ClientReply::default())
        }
        ClientRequest::Select(agent_id) => {
            replica::select(&agent_id).await?;
            Ok(ClientReply::default())
        }
        ClientRequest::Unselect => {
            replica::unselect();
            Ok(ClientReply::default())
        }
        ClientRequest::Rows(req) => {
            let replica = replica::of(&req.agent_id)?;
            let index = req.index as usize;
            Ok(ClientReply {
                entry: replica.record_at(index),
                results: Some(replica.view().results_of(index)),
                row_count: Some(replica.row_len() as u64),
                ..Default::default()
            })
        }
        ClientRequest::Snapshot(agent_id) => {
            let replica = replica::of(&agent_id)?;
            Ok(ClientReply {
                doc_id: Some(replica.view().doc_id()),
                row_count: Some(replica.row_len() as u64),
                inbox: Some(replica.inbox()),
                status: replica.status(),
                stamp: Some(replica.live_stamp()),
                ..Default::default()
            })
        }
        ClientRequest::Forget(agent_id) => {
            replica::forget(&agent_id).await;
            Ok(ClientReply::default())
        }
    }
}
