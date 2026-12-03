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

/// What the client side answers one request with: the request's own reply, or
/// the refusal that stopped it.
pub(crate) async fn handle(request: ClientRequest) -> Result<ClientReply, Failure> {
    match request {
        ClientRequest::Init { cache_root } => {
            cache::init(&cache_root)?;
            replica::reset();
            Ok(ClientReply::default())
        }
        ClientRequest::Select { agent_id } => {
            replica::select(&agent_id).await?;
            Ok(ClientReply::default())
        }
        ClientRequest::Unselect => {
            replica::unselect();
            Ok(ClientReply::default())
        }
        ClientRequest::Rows { agent_id, index } => {
            let replica = replica::of(&agent_id)?;
            Ok(ClientReply {
                record: replica.record_at(index),
                results: Some(replica.view().results_of(index)),
                row_count: Some(replica.row_len()),
                ..Default::default()
            })
        }
        ClientRequest::Snapshot { agent_id } => {
            let replica = replica::of(&agent_id)?;
            Ok(ClientReply {
                doc_id: Some(replica.view().doc_id()),
                row_count: Some(replica.row_len()),
                inbox: Some(replica.inbox()),
                status: replica.status(),
                config: Some(replica.view().config()),
                ..Default::default()
            })
        }
        ClientRequest::LiveStamp { agent_id } => {
            let replica = replica::of(&agent_id)?;
            Ok(ClientReply {
                stamp: Some(replica.live_stamp()),
                ..Default::default()
            })
        }
        ClientRequest::AskWithTurn { agent_id, entry } => {
            let id = replica::ask_with_turn(&agent_id, &entry).await?;
            Ok(ClientReply {
                id: Some(id),
                ..Default::default()
            })
        }
        ClientRequest::Withdraw { agent_id } => {
            let taken = replica::withdraw(&agent_id).await?;
            Ok(ClientReply {
                inbox: taken.map(|entry| vec![entry]),
                ..Default::default()
            })
        }
        ClientRequest::SetState { agent_id, status } => {
            replica::set_state(&agent_id, &status).await?;
            Ok(ClientReply::default())
        }
        ClientRequest::SetConfig {
            agent_id,
            model,
            effort,
        } => {
            replica::set_config(&agent_id, model.as_deref(), effort.as_deref()).await?;
            Ok(ClientReply::default())
        }
        ClientRequest::Inbox { agent_id } => {
            let replica = replica::of(&agent_id)?;
            Ok(ClientReply {
                inbox: Some(replica.inbox()),
                ..Default::default()
            })
        }
        ClientRequest::Forget { agent_id } => {
            replica::forget(&agent_id).await;
            Ok(ClientReply::default())
        }
    }
}
