//! The channels this module asks `ride-std-persist` on directly: one agent's
//! conversation, its extension namespaces, and the snapshot file a bundle packs
//! and lands.
//!
//! These are the questions about a document that the workspace may ask without
//! going through an agent module: a persisted conversation is readable even when
//! nothing of its agent is running. The persistence module answers the reply
//! itself (`ServerReply`) or one refusal `{ "error": {code, message, status?} }`,
//! and the rows it answers with are `Record`s — this file is the one place that
//! turns them into the `Entry` shape the rest of the workspace reads.

use crate::doc::error::RideError;
use crate::network;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// Where the daemon-side documents are asked.
const SERVER: &str = "ride-std::persist::server";
/// Where an agent's home is asked for: answered by the agent module.
const AGENT_HOME: &str = "ride-std::persist::agent-home";

/// One refusal as the persistence module wrote it.
#[derive(Debug, Deserialize)]
struct Failure {
    code: String,
    message: String,
    #[serde(default)]
    status: Option<u16>,
}

/// One request on `channel`, answered with the reply object as it stands. A
/// refusal keeps its own code and status, defaulting by the word it came with.
async fn call(channel: &str, request: &Value) -> Result<Value, RideError> {
    let frame = serde_json::to_vec(request)?;
    let answer = network::call(channel, &frame)
        .await
        .map_err(RideError::Bus)?
        .ok_or_else(|| RideError::Bus(format!("nothing answered on `{channel}`")))?;
    let reply: Value = serde_json::from_slice(&answer)?;
    match reply.get("error") {
        Some(refusal) => Err(refused(serde_json::from_value(refusal.clone())?)),
        None => Ok(reply),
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

/// The rows of a reply, each as the entry its caller reads.
fn entries_of(reply: &Value) -> Vec<Value> {
    reply
        .get("records")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(record_to_entry)
        .collect()
}

/// One stored row as the entry the workspace speaks: the same fields under the
/// names its callers use, the counters grouped into `usage`, and the parent a
/// document keeps for its own linking dropped.
///
/// Moving fields of one JSON value is the whole conversion, so no struct here
/// mirrors `Record`: a field that moves in the persistence module keeps working
/// as long as the two names below still exist.
pub(crate) fn record_to_entry(mut value: Value) -> Value {
    let Some(row) = value.as_object_mut() else {
        return value;
    };
    if let Some(created_at) = row.remove("created_at") {
        row.insert("at".to_string(), created_at);
    }
    if let Some(prompt) = row.remove("prompt") {
        row.insert("body".to_string(), prompt);
    }
    row.remove("parent_id");
    let mut usage = serde_json::Map::new();
    for counter in [
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
    ] {
        let count = row.remove(counter).unwrap_or(Value::Null);
        usage.insert(counter.to_string(), count);
    }
    // Any counter at all means the row reported a usage, zeroes included: what
    // tells a row that counted from one that never reported.
    let counted = usage.values().any(|count| !count.is_null());
    row.insert(
        "usage".to_string(),
        if counted {
            Value::Object(usage)
        } else {
            Value::Null
        },
    );
    for stamp in ["thinking_started_at", "thinking_ended_at"] {
        row.entry(stamp.to_string()).or_insert(Value::Null);
    }
    value
}

/// At most `limit` records just before `before`, or the last ones without it,
/// oldest first.
pub(crate) async fn history_page(
    agent_id: &str,
    before: Option<Uuid>,
    limit: u32,
) -> Result<Vec<Value>, RideError> {
    let reply = call(
        SERVER,
        &json!({
            "op": "read",
            "read": "page",
            "agent_id": agent_id,
            "before": before,
            "limit": limit,
        }),
    )
    .await?;
    Ok(entries_of(&reply))
}

/// The one record `record_id` names, or a `404` when the conversation holds
/// none.
pub(crate) async fn history_record(agent_id: &str, record_id: Uuid) -> Result<Value, RideError> {
    let reply = call(
        SERVER,
        &json!({
            "op": "read",
            "read": "record_by_id",
            "agent_id": agent_id,
            "id": record_id,
        }),
    )
    .await?;
    let record = reply
        .get("record")
        .filter(|record| !record.is_null())
        .cloned()
        .ok_or_else(|| {
            RideError::agent(
                "unknown_record",
                format!("record `{record_id}` was not found"),
                404,
            )
        })?;
    Ok(record_to_entry(record))
}

/// Every record whose own JSON names `query`, case-insensitively, up to
/// `limit` of them.
pub(crate) async fn search_history(
    agent_id: &str,
    query: &str,
    limit: u32,
) -> Result<Vec<Value>, RideError> {
    let reply = call(
        SERVER,
        &json!({
            "op": "read",
            "read": "search",
            "agent_id": agent_id,
            "query": query,
            "limit": limit,
        }),
    )
    .await?;
    Ok(entries_of(&reply))
}

/// One extension namespace's value, as JSON text.
pub(crate) async fn ext_get(agent_id: &str, namespace: &str) -> Result<Option<String>, RideError> {
    let reply = call(
        SERVER,
        &json!({
            "op": "ext_state",
            "ext": "get",
            "agent_id": agent_id,
            "namespace": namespace,
        }),
    )
    .await?;
    Ok(reply
        .get("value_json")
        .and_then(Value::as_str)
        .map(str::to_string))
}

/// Writes one extension namespace's value, landed before this returns.
pub(crate) async fn ext_set(
    agent_id: &str,
    namespace: &str,
    value_json: &str,
) -> Result<(), RideError> {
    call(
        SERVER,
        &json!({
            "op": "ext_state",
            "ext": "set",
            "agent_id": agent_id,
            "namespace": namespace,
            "value_json": value_json,
        }),
    )
    .await
    .map(|_| ())
}

/// Removes one extension namespace, landed before this returns.
pub(crate) async fn ext_delete(agent_id: &str, namespace: &str) -> Result<(), RideError> {
    call(
        SERVER,
        &json!({
            "op": "ext_state",
            "ext": "delete",
            "agent_id": agent_id,
            "namespace": namespace,
        }),
    )
    .await
    .map(|_| ())
}

/// Compacts and flushes `agent_id`'s snapshot, answering where the file is.
pub(crate) async fn snapshot_file(agent_id: &str) -> Result<String, RideError> {
    let reply = call(
        SERVER,
        &json!({ "op": "snapshot_file", "agent_id": agent_id }),
    )
    .await?;
    reply
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| RideError::Bus("the persistence module named no snapshot file".into()))
}

/// The directory `agent_id`'s files live in.
pub(crate) async fn agent_home(agent_id: &str) -> Result<String, RideError> {
    let reply = call(AGENT_HOME, &json!({ "agent_id": agent_id })).await?;
    reply
        .get("home")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| RideError::Bus(format!("the agent module named no home for `{agent_id}`")))
}

/// Lands the snapshot at `path` as the conversation kept under `home`.
pub(crate) async fn import_snapshot(home: &str, path: &str) -> Result<(), RideError> {
    call(
        SERVER,
        &json!({ "op": "import_snapshot", "home": home, "path": path }),
    )
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One stored row: the persistence module's own shape, with its counters
    /// inline on the row.
    fn record(prompt: Value) -> Value {
        json!({
            "id": "01900000-0000-7000-8000-000000000001",
            "parent_id": "01900000-0000-7000-8000-000000000000",
            "created_at": "2026-01-01T00:00:00Z",
            "prompt": prompt,
            "input_tokens": 7,
            "output_tokens": 3,
            "cache_read_tokens": null,
            "cache_write_tokens": 1,
            "state": "done",
        })
    }

    fn provider_prompt() -> Value {
        json!({
            "kind": "provider",
            "role": "user",
            "content": [{ "type": "text", "data": "hello" }],
            "extra_json": null,
        })
    }

    /// A row reaches its caller under the names an entry uses: `at`, `body`, and
    /// the counters grouped; the document's own `parent_id` and the record's
    /// `prompt`/`created_at` names are gone.
    #[test]
    fn a_provider_row_reads_as_an_entry() {
        let entry = record_to_entry(record(provider_prompt()));
        assert_eq!(entry["at"], json!("2026-01-01T00:00:00Z"));
        assert_eq!(entry["body"]["kind"], json!("provider"));
        assert_eq!(entry["usage"]["input_tokens"], json!(7));
        assert_eq!(entry["usage"]["cache_write_tokens"], json!(1));
        assert_eq!(entry["state"], json!("done"));
        for gone in ["parent_id", "prompt", "created_at", "input_tokens"] {
            assert!(entry.get(gone).is_none(), "`{gone}` moved away: {entry}");
        }
    }

    /// A row that counted nothing carries no usage rather than four nulls.
    #[test]
    fn a_row_without_counters_carries_no_usage() {
        let mut row = record(provider_prompt());
        for counter in [
            "input_tokens",
            "output_tokens",
            "cache_read_tokens",
            "cache_write_tokens",
        ] {
            row[counter] = Value::Null;
        }
        let entry = record_to_entry(row);
        assert_eq!(entry["usage"], Value::Null);
    }

    /// A compaction keeps its own body shape, and the moments a round thought
    /// stay beside it.
    #[test]
    fn a_compaction_keeps_its_body_and_thinking_stamps() {
        let mut row = record(json!({
            "kind": "compaction",
            "content": [{ "type": "text", "data": "a summary" }],
            "kept_from": "01900000-0000-7000-8000-000000000009",
        }));
        row["thinking_started_at"] = json!("2026-01-01T00:00:01Z");
        let entry = record_to_entry(row);
        assert_eq!(entry["body"]["kind"], json!("compaction"));
        assert_eq!(
            entry["body"]["kept_from"],
            json!("01900000-0000-7000-8000-000000000009")
        );
        assert_eq!(entry["thinking_started_at"], json!("2026-01-01T00:00:01Z"));
        assert_eq!(entry["thinking_ended_at"], Value::Null);
    }
}
