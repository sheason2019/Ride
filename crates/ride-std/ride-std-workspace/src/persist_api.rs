//! The channels this module asks `ride-std-persist` on directly: one agent's
//! conversation and the snapshot file a bundle packs and lands, spoken over
//! the WIT-defined `ride:std-persist/types` contract.
//!
//! `audit` reads rows shaped as `Entry` JSON (`id`, `at`, `body` with `"kind"`,
//! grouped `usage`, `state`); `record_to_entry` converts typed `RecordEntry`
//! values to that JSON shape at this single boundary.

use crate::doc::error::RideError;
use crate::network;
use crate::ride::std_persist::types::{
    Failure, HomeRequest, HomeResponse, ImportSnapshotRequest, Notice, PageRead, Prompt,
    RecordByIdRead, RecordEntry, SearchRead, ServerRead, ServerReply, ServerRequest,
    ServerResponse, State,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;

/// Where the daemon-side documents are asked.
const SERVER: &str = "ride-std::persist::server";
/// Where an agent's home is asked for: answered by the agent module.
const AGENT_HOME: &str = "ride-std::persist::agent-home";

async fn call_raw<Req: Serialize, Resp: DeserializeOwned>(
    channel: &str,
    request: &Req,
) -> Result<Resp, RideError> {
    let frame = serde_json::to_vec(request)?;
    let answer = network::call(channel, &frame)
        .await
        .map_err(RideError::Bus)?
        .ok_or_else(|| RideError::Bus(format!("nothing answered on `{channel}`")))?;
    serde_json::from_slice(&answer).map_err(Into::into)
}

async fn call_server(request: &ServerRequest) -> Result<ServerReply, RideError> {
    match call_raw::<_, ServerResponse>(SERVER, request).await? {
        ServerResponse::Ok(reply) => Ok(reply),
        ServerResponse::Err(failure) => Err(refused(failure)),
    }
}

fn refused(failure: Failure) -> RideError {
    let status = failure.status.unwrap_or(match failure.code.as_str() {
        "unknown_agent" | "unknown_record" => 404,
        "invalid_request" => 400,
        _ => 500,
    });
    RideError::agent(failure.code, failure.message, status)
}

/// One stored row as the entry the workspace (`audit`) speaks: `id`, `at`,
/// `body` (`kind`), grouped `usage`, `state`, and thinking timestamps.
pub(crate) fn record_to_entry(record: &RecordEntry) -> Value {
    let body = match &record.prompt {
        Prompt::Provider(prompt) => {
            let mut value = serde_json::to_value(prompt).unwrap_or(Value::Null);
            if let Some(obj) = value.as_object_mut() {
                obj.insert("kind".into(), json!("provider"));
            }
            value
        }
        Prompt::Compaction(compaction) => {
            let mut obj = serde_json::Map::new();
            obj.insert("kind".into(), json!("compaction"));
            obj.insert("content".into(), json!(compaction.content));
            if let Some(kept_from) = &compaction.kept_from {
                obj.insert("kept_from".into(), json!(kept_from));
            }
            Value::Object(obj)
        }
        Prompt::Notice(Notice::Interrupted) => json!({
            "kind": "notice",
            "notice": "interrupted",
        }),
        Prompt::Notice(Notice::Failed(message)) => json!({
            "kind": "notice",
            "notice": "failed",
            "message": message,
        }),
    };
    let counted = record.input_tokens.is_some()
        || record.output_tokens.is_some()
        || record.cache_read_tokens.is_some()
        || record.cache_write_tokens.is_some();
    let usage = if counted {
        json!({
            "input_tokens": record.input_tokens,
            "output_tokens": record.output_tokens,
            "cache_read_tokens": record.cache_read_tokens,
            "cache_write_tokens": record.cache_write_tokens,
        })
    } else {
        Value::Null
    };
    let state = match record.state {
        State::Done => "done",
        State::Writing => "writing",
        State::Cut => "cut",
    };
    json!({
        "id": record.id,
        "at": record.created_at,
        "body": body,
        "usage": usage,
        "state": state,
        "thinking_started_at": record.thinking_started_at,
        "thinking_ended_at": record.thinking_ended_at,
    })
}

/// At most `limit` records just before `before`, or the last ones without it,
/// oldest first.
pub(crate) async fn history_page(
    agent_id: &str,
    before: Option<Uuid>,
    limit: u32,
) -> Result<Vec<Value>, RideError> {
    let reply = call_server(&ServerRequest::Read(ServerRead::Page(PageRead {
        agent_id: agent_id.to_string(),
        before: before.map(|id| id.to_string()),
        limit,
    })))
    .await?;
    Ok(reply
        .records
        .unwrap_or_default()
        .iter()
        .map(record_to_entry)
        .collect())
}

/// The one record `record_id` names, or a `404` when the conversation holds
/// none.
pub(crate) async fn history_record(agent_id: &str, record_id: Uuid) -> Result<Value, RideError> {
    let reply = call_server(&ServerRequest::Read(ServerRead::RecordById(
        RecordByIdRead {
            agent_id: agent_id.to_string(),
            id: record_id.to_string(),
        },
    )))
    .await?;
    let record = reply.entry.ok_or_else(|| {
        RideError::agent(
            "unknown_record",
            format!("record `{record_id}` was not found"),
            404,
        )
    })?;
    Ok(record_to_entry(&record))
}

/// Every record whose own JSON names `query`, case-insensitively, up to
/// `limit` of them.
pub(crate) async fn search_history(
    agent_id: &str,
    query: &str,
    limit: u32,
) -> Result<Vec<Value>, RideError> {
    let reply = call_server(&ServerRequest::Read(ServerRead::Search(SearchRead {
        agent_id: agent_id.to_string(),
        query: query.to_string(),
        limit,
    })))
    .await?;
    Ok(reply
        .records
        .unwrap_or_default()
        .iter()
        .map(record_to_entry)
        .collect())
}

/// Compacts and flushes `agent_id`'s snapshot, answering where the file is.
pub(crate) async fn snapshot_file(agent_id: &str) -> Result<String, RideError> {
    let reply = call_server(&ServerRequest::SnapshotFile(agent_id.to_string())).await?;
    reply
        .path
        .ok_or_else(|| RideError::Bus("the persistence module named no snapshot file".into()))
}

/// The directory `agent_id`'s files live in.
pub(crate) async fn agent_home(agent_id: &str) -> Result<String, RideError> {
    match call_raw::<_, HomeResponse>(
        AGENT_HOME,
        &HomeRequest {
            agent_id: agent_id.to_string(),
        },
    )
    .await?
    {
        HomeResponse::Ok(reply) => reply.home.ok_or_else(|| {
            RideError::Bus(format!("the agent module named no home for `{agent_id}`"))
        }),
        HomeResponse::Err(failure) => Err(refused(failure)),
    }
}

/// Lands the snapshot at `path` as the conversation kept under `home`.
pub(crate) async fn import_snapshot(home: &str, path: &str) -> Result<(), RideError> {
    call_server(&ServerRequest::ImportSnapshot(ImportSnapshotRequest {
        home: home.to_string(),
        path: path.to_string(),
    }))
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_persist::types::Compaction;
    use crate::ride::std_provider::types::{ContentBlock, Prompt as CorePrompt, Role};

    fn record(prompt: Prompt) -> RecordEntry {
        RecordEntry {
            id: "01900000-0000-7000-8000-000000000001".into(),
            parent_id: Some("01900000-0000-7000-8000-000000000000".into()),
            created_at: "2026-01-01T00:00:00Z".into(),
            prompt,
            input_tokens: Some(7),
            output_tokens: Some(3),
            cache_read_tokens: None,
            cache_write_tokens: Some(1),
            state: State::Done,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn provider_prompt() -> Prompt {
        Prompt::Provider(CorePrompt {
            role: Role::User,
            content: vec![ContentBlock::Text("hello".into())],
            extra_json: None,
        })
    }

    #[test]
    fn a_provider_row_reads_as_an_entry() {
        let entry = record_to_entry(&record(provider_prompt()));
        assert_eq!(entry["at"], json!("2026-01-01T00:00:00Z"));
        assert_eq!(entry["body"]["kind"], json!("provider"));
        assert_eq!(entry["usage"]["input_tokens"], json!(7));
        assert_eq!(entry["usage"]["cache_write_tokens"], json!(1));
        assert_eq!(entry["state"], json!("done"));
        for gone in ["parent_id", "prompt", "created_at", "input_tokens"] {
            assert!(entry.get(gone).is_none(), "`{gone}` moved away: {entry}");
        }
    }

    #[test]
    fn a_row_without_counters_carries_no_usage() {
        let mut row = record(provider_prompt());
        row.input_tokens = None;
        row.output_tokens = None;
        row.cache_read_tokens = None;
        row.cache_write_tokens = None;
        let entry = record_to_entry(&row);
        assert_eq!(entry["usage"], Value::Null);
    }

    #[test]
    fn a_compaction_keeps_its_body_and_thinking_stamps() {
        let mut row = record(Prompt::Compaction(Compaction {
            content: vec![ContentBlock::Text("a summary".into())],
            kept_from: Some("01900000-0000-7000-8000-000000000009".into()),
        }));
        row.thinking_started_at = Some("2026-01-01T00:00:01Z".into());
        let entry = record_to_entry(&row);
        assert_eq!(entry["body"]["kind"], json!("compaction"));
        assert_eq!(
            entry["body"]["kept_from"],
            json!("01900000-0000-7000-8000-000000000009")
        );
        assert_eq!(entry["thinking_started_at"], json!("2026-01-01T00:00:01Z"));
        assert_eq!(entry["thinking_ended_at"], Value::Null);
    }
}
