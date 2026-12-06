//! The selected conversation, read from and written through the persistence
//! module: its rows, its live state, and what a screen decides.
//!
//! Nothing here holds a document. The persistence module keeps the copy; this
//! side asks it for the record a row draws, tells it what a screen wrote, and
//! hears what moved through the event channel it announces on.

use crate::MessageDraft;
use crate::client::api_error::ApiError;
use crate::client::media::MediaCache;
use crate::protocol::persist::{
    ClientReply, ClientRequest, InboxEntry, PersistStatus, RowsReply, RowsRequest,
};
use crate::ride::std_provider::types::Role;
use crate::view::row::{PromptView, media_paths};

/// What the persistence module answered a snapshot with, as this side keeps
/// it: the conversation's identity, how long it is, its inbox and its state.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Snapshot {
    pub agent_id: String,
    pub doc_id: u64,
    pub row_count: usize,
    pub inbox: Vec<InboxEntry>,
    pub status: Option<PersistStatus>,
}

/// One row as a screen draws it: the record at a place and the results its
/// calls answered, projected with what this client knows of the media files.
pub(crate) fn row_view(
    media: &MediaCache,
    agent_id: &str,
    index: usize,
    reply: RowsReply,
) -> Option<PromptView> {
    let record = reply.entry?;
    // A standalone tool-result record is absorbed by the row above it: it has
    // no row of its own to draw.
    if record.prompt.role == Role::ToolResult {
        return None;
    }
    let mut records = vec![record];
    records.extend(reply.results);
    let answers = crate::view::row::answers(crate::view::row::record_results(&records));
    let paths = media_paths(&records);
    let (sizes, kinds) = media.lookup(agent_id, &paths);
    // The places a screen's copy holds: a row that grew above it is the only
    // thing that moves a place, and the listing the module answers with says
    // how long it is now.
    let len = reply.row_count as usize;
    Some(crate::view::row::row(
        &records[0],
        &answers,
        index,
        len,
        &sizes,
        &kinds,
    ))
}

/// The draft a withdrawn entry puts back in the composer.
pub(crate) fn take_back(entry: &InboxEntry) -> MessageDraft {
    crate::view::row::draft_of(&entry.content)
}

/// The rows of the conversation at `index`, as one ask.
pub(crate) async fn rows(agent_id: &str, index: usize) -> Result<RowsReply, ApiError> {
    match crate::protocol::persist::call(&ClientRequest::Rows(RowsRequest {
        agent_id: agent_id.to_string(),
        index: index as u64,
    }))
    .await?
    {
        ClientReply::Rows(reply) => Ok(reply),
        _ => Err(ApiError::Other("unexpected persist reply for rows".into())),
    }
}

/// The conversation as it stands and its live stamp, as one ask.
pub(crate) async fn snapshot(agent_id: &str) -> Result<(Snapshot, Option<String>), ApiError> {
    match crate::protocol::persist::call(&ClientRequest::Snapshot(agent_id.to_string())).await? {
        ClientReply::Snapshot(snap) => Ok((
            Snapshot {
                agent_id: agent_id.to_string(),
                doc_id: snap.doc_id,
                row_count: snap.row_count as usize,
                inbox: snap.inbox,
                status: snap.status,
            },
            Some(snap.stamp),
        )),
        _ => Err(ApiError::Other(
            "unexpected persist reply for snapshot".into(),
        )),
    }
}
