//! The selected conversation, read from and written through the persistence
//! module: its rows, its live state, and what a screen decides.
//!
//! Nothing here holds a document. The persistence module keeps the copy; this
//! side asks it for the record a row draws, tells it what a screen wrote, and
//! hears what moved through the event channel it announces on.

use crate::MessageDraft;
use crate::client::api_error::ApiError;
use crate::client::media::MediaCache;
use crate::protocol::persist::{ClientReply, ClientRequest, InboxEntry, Prompt as RecordPrompt};
use crate::protocol::status::Status;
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
    pub status: Option<Status>,
}

/// One row as a screen draws it: the record at a place and the results its
/// calls answered, projected with what this client knows of the media files.
pub(crate) fn row_view(
    media: &MediaCache,
    agent_id: &str,
    index: usize,
    reply: ClientReply,
) -> Option<PromptView> {
    let record = reply.record?;
    let mut records = vec![record];
    records.extend(reply.results.unwrap_or_default());
    let (record, _) = records.split_first()?;
    // A standalone tool-result record is absorbed by the row above it: it has
    // no row of its own to draw.
    if matches!(&record.prompt, RecordPrompt::Provider(prompt) if prompt.role == Role::ToolResult) {
        return None;
    }
    let answers = crate::view::row::answers(crate::view::row::record_results(&records));
    let paths = media_paths(&records);
    let sizes = media.stats(agent_id, &paths);
    let kinds = media.kinds(agent_id, &paths);
    // The places a screen's copy holds: a row that grew above it is the only
    // thing that moves a place, and the listing the module answers with says
    // how long it is now.
    let len = reply.row_count.unwrap_or(index + 1);
    Some(crate::view::row::row(
        record, &answers, index, len, &sizes, &kinds,
    ))
}

/// The draft a withdrawn entry puts back in the composer.
pub(crate) fn take_back(entry: &InboxEntry) -> MessageDraft {
    crate::view::row::draft_of(&entry.content)
}

/// The rows of the conversation at `index`, as one ask.
pub(crate) async fn rows(agent_id: &str, index: usize) -> Result<ClientReply, ApiError> {
    crate::protocol::persist::call(&ClientRequest::Rows {
        agent_id: agent_id.to_string(),
        index,
    })
    .await
}

/// The conversation as it stands, as one ask.
pub(crate) async fn snapshot(agent_id: &str) -> Result<Snapshot, ApiError> {
    let reply: ClientReply = crate::protocol::persist::call(&ClientRequest::Snapshot {
        agent_id: agent_id.to_string(),
    })
    .await?;
    Ok(Snapshot {
        agent_id: agent_id.to_string(),
        doc_id: reply.doc_id.unwrap_or_default(),
        row_count: reply.row_count.unwrap_or_default(),
        inbox: reply.inbox.unwrap_or_default(),
        status: reply.status,
    })
}

/// What the live state beside the rows comes to, stamped small so a token that
/// moved nothing is not said again.
pub(crate) async fn live_stamp(agent_id: &str) -> Result<Option<String>, ApiError> {
    let reply: ClientReply = crate::protocol::persist::call(&ClientRequest::LiveStamp {
        agent_id: agent_id.to_string(),
    })
    .await?;
    Ok(reply.stamp)
}
