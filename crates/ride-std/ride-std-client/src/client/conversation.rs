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
use crate::ride::std_provider::types::{ContentBlock, Role};
use crate::view::row::{PromptView, media_paths};
use uuid::Uuid;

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

/// The turn and the state it asks for, in one write: a pass woken by the state
/// finds the turn to run on already there.
pub(crate) async fn ask_with_turn(agent_id: &str, entry: InboxEntry) -> Result<Uuid, ApiError> {
    let reply: ClientReply = crate::protocol::persist::call(&ClientRequest::AskWithTurn {
        agent_id: agent_id.to_string(),
        entry: Box::new(entry.clone()),
    })
    .await?;
    Ok(reply.id.unwrap_or(entry.id))
}

/// The entry a client writes of what it asks the agent: one shape, from the
/// role it says and whatever that role carries.
pub(crate) fn entry(role: Role, content: Vec<ContentBlock>) -> InboxEntry {
    InboxEntry {
        id: Uuid::new_v4(),
        role,
        content,
        sent_at: chrono::Utc::now(),
        extra: Default::default(),
        taken: None,
        notification: false,
    }
}

/// Takes back the newest message the daemon has not read yet, answering what
/// it took: none once there is nothing to take.
pub(crate) async fn withdraw(agent_id: &str) -> Result<Option<InboxEntry>, ApiError> {
    let reply: ClientReply = crate::protocol::persist::call(&ClientRequest::Withdraw {
        agent_id: agent_id.to_string(),
    })
    .await?;
    Ok(reply.inbox.and_then(|mut entries| entries.pop()))
}

/// Writes the status a screen asks for: a stop, a compaction.
pub(crate) async fn set_state(agent_id: &str, status: Status) -> Result<(), ApiError> {
    crate::protocol::persist::call(&ClientRequest::SetState {
        agent_id: agent_id.to_string(),
        status,
    })
    .await?;
    Ok(())
}

/// What this side holds the agent running on, as the conversation says it.
///
/// A conversation this client has not opened yet holds no choice at all, so the
/// answer is the empty pair — the same answer an empty copy gave before, and
/// what lets a model be picked for an agent nobody has read.
pub(crate) async fn config(agent_id: &str) -> Result<(Option<String>, Option<String>), ApiError> {
    let reply: ClientReply = match crate::protocol::persist::call(&ClientRequest::Snapshot {
        agent_id: agent_id.to_string(),
    })
    .await
    {
        Ok(reply) => reply,
        Err(ApiError::Api { failure, .. }) if failure.code == "unopened" => ClientReply::default(),
        Err(err) => return Err(err),
    };
    Ok(reply.config.unwrap_or_default())
}

/// Picks the model `agent_id` runs on from now on, keeping the effort the
/// conversation already names: the two are one pair, and a screen that sets
/// one never means to clear the other.
pub(crate) async fn set_model(agent_id: &str, model: &str) -> Result<(), ApiError> {
    let (_, effort) = config(agent_id).await?;
    write_config(agent_id, Some(model.to_string()), effort).await
}

/// Picks `agent_id`'s thinking effort; none is the model's own default. The
/// model the conversation names stands.
pub(crate) async fn set_effort(agent_id: &str, effort: Option<&str>) -> Result<(), ApiError> {
    let (model, _) = config(agent_id).await?;
    write_config(agent_id, model, effort.map(str::to_string)).await
}

async fn write_config(
    agent_id: &str,
    model: Option<String>,
    effort: Option<String>,
) -> Result<(), ApiError> {
    crate::protocol::persist::call(&ClientRequest::SetConfig {
        agent_id: agent_id.to_string(),
        model,
        effort,
    })
    .await?;
    Ok(())
}
