//! The writes the workspace asks for, applied to the document it names.

use super::registry::opened;
use crate::channels::{ServerReply, ServerWrite};
use crate::wire::Failure;

pub(crate) async fn apply(write: ServerWrite) -> Result<ServerReply, Failure> {
    let agent_id = write.agent_id().to_string();
    let held = opened(&agent_id)?;
    let conversation = &held.conversation;
    let corrupt = |err: String| Failure::new("corrupt", err);
    match write {
        ServerWrite::Append { record, .. } => {
            conversation.append(&record).map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::Rewrite { record, .. } => {
            conversation.rewrite(&record).map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::DraftApply { delta, .. } => {
            conversation.draft_apply(&delta).map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::DraftOutput { call_id, chunk, .. } => {
            conversation
                .draft_output(&call_id, &chunk)
                .map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::DraftThinking {
            started_at,
            ended_at,
            ..
        } => {
            conversation
                .draft_thinking(started_at, ended_at)
                .map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::DraftEnd { .. } => {
            conversation.draft_end().map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::SetState { status, .. } => {
            conversation.set_state(&status).map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::SetConfig { model, effort, .. } => {
            conversation
                .set_config(model.as_deref(), effort.as_deref())
                .map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::RecordRecovery { now_secs, .. } => Ok(ServerReply {
            accepted: Some(
                conversation
                    .record_recovery_attempt(now_secs)
                    .map_err(corrupt)?,
            ),
            ..Default::default()
        }),
        ServerWrite::ResetRecovery { .. } => {
            conversation.reset_recovery_attempts().map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::InboxAppend { entry, .. } => {
            conversation.inbox_append(&entry).map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::InboxMarkTaken { id, .. } => Ok(ServerReply {
            accepted: Some(
                conversation
                    .inbox_mark_taken(&id, chrono::Utc::now())
                    .map_err(corrupt)?,
            ),
            ..Default::default()
        }),
        ServerWrite::InboxReleaseTaken { .. } => {
            conversation.inbox_release_taken().map_err(corrupt)?;
            Ok(ServerReply::default())
        }
        ServerWrite::InboxRemove { id, .. } => Ok(ServerReply {
            accepted: Some(conversation.inbox_remove(&id).map_err(corrupt)?),
            ..Default::default()
        }),
        ServerWrite::ClearWriting { .. } => {
            conversation.clear_writing().map_err(corrupt)?;
            Ok(ServerReply::default())
        }
    }
}
