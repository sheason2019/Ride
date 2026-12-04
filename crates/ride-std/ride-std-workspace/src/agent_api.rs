//! The channel this module asks `ride-std-agent` on: every operation its
//! gateway serves that belongs to one agent, plus the provider table it pushes.
//!
//! The frames are bare JSON on `ride-std::agent::api`, answered under
//! `response` with either `{"response": …}` or `{"error": {code, message,
//! status}}`. The error is kept whole: its `code` is the word a screen switches
//! on and its `status` is the HTTP status the gateway answers, so a refusal
//! never degrades into a bare string with a guess at the status.

use crate::doc::Status;
use crate::doc::error::RideError;
use crate::doc::status::AgentRecord;
use crate::ride::std_provider::types::ContentBlock;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// The channel this module asks the agent module on.
pub(crate) const AGENT_API: &str = "ride-std::agent::api";
/// Where a watched sub-agent's ending is posted back.
pub(crate) const SUB_AGENT_FINISH: &str = "ride-std::workspace::sub-agent-finish";

/// One ask of the agent module. One variant per operation, so what a caller
/// wants is what it spells.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Request {
    SetProviders {
        providers: Value,
    },
    Create {
        name: String,
        model: Option<String>,
        effort: Option<String>,
        media_owner: Option<String>,
        subagent: bool,
    },
    Get {
        id: String,
        open: bool,
    },
    List,
    Put {
        id: String,
        name: Option<String>,
        model: Option<Option<String>>,
        effort: Option<Option<String>>,
        description: Option<Option<String>>,
        avatar: Option<Option<String>>,
        avatar_data_url: Option<String>,
        media_owner: Option<Option<String>>,
        subagent: Option<bool>,
    },
    Delete {
        id: String,
    },
    /// Deliver one turn. `watch_sink` names a channel the turn's ending is
    /// posted back on, and the agent subscribes to the run *before* it queues
    /// the turn — so a fast turn cannot finish before its watcher is listening.
    Post {
        id: String,
        content: Vec<ContentBlock>,
        extra: Value,
        notification: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        watch_sink: Option<String>,
    },
    WatchFinish {
        id: String,
        item_id: String,
        sink_channel: String,
    },
    HistoryPage {
        id: String,
        before: Option<uuid::Uuid>,
        limit: u32,
    },
    HistoryRecord {
        id: String,
        record_id: uuid::Uuid,
    },
    SearchHistory {
        id: String,
        query: String,
        limit: u32,
    },
    ExtStateGet {
        id: String,
        namespace: String,
    },
    ExtStateSet {
        id: String,
        namespace: String,
        value_json: String,
    },
    ExtStateDelete {
        id: String,
        namespace: String,
    },
    SnapshotFile {
        id: String,
    },
    ImportSnapshot {
        id: String,
        path: String,
    },
    MediaDir {
        owner: String,
    },
    MediaWrite {
        owner: String,
        relative: String,
        bytes_base64: String,
    },
}

/// What an answer carries under `response`, where the shape is a named field
/// rather than a whole object.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(untagged)]
pub(crate) enum Reply {
    ItemId { item_id: uuid::Uuid },
    Path { path: String },
    ValueJson { value_json: Option<String> },
    Done {},
}

/// One agent as `Get`, `List`, `Create` and `Put` answer it: the row's own
/// fields at the top level, the same flattening `agent.json` and `/api/agents`
/// use.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct View {
    #[serde(flatten)]
    pub(crate) meta: AgentRecord,
    pub(crate) status: Status,
    pub(crate) seen_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub(crate) spent: crate::doc::Spent,
    #[serde(default)]
    pub(crate) context: Option<crate::ride::std_provider::types::Usage>,
    #[serde(default)]
    pub(crate) is_open: bool,
}

/// A refusal from the agent module: the code a caller switches on, and the HTTP
/// status it answers with.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct Failure {
    pub code: String,
    pub message: String,
    pub status: u16,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct ApiEnvelope {
    #[serde(default)]
    response: Option<Value>,
    #[serde(default)]
    error: Option<Failure>,
}

/// One request, answered with the `response` value as it stands. A refusal
/// keeps its code and status as the error a gateway turns into a response.
pub(crate) async fn call(request: &Request) -> Result<Value, RideError> {
    let frame = serde_json::to_vec(request)?;
    let answer = crate::network::call(AGENT_API, &frame)
        .await
        .map_err(RideError::Bus)?
        .ok_or_else(|| RideError::Bus("nothing answered on the agent channel".to_string()))?;
    let envelope: ApiEnvelope = serde_json::from_slice(&answer)?;
    if let Some(failure) = envelope.error {
        return Err(RideError::agent(
            failure.code,
            failure.message,
            failure.status,
        ));
    }
    envelope.response.ok_or_else(|| {
        RideError::Bus("the agent answered with neither a reply nor a refusal".into())
    })
}

/// One request, decoded into the shape its caller asked for.
pub(crate) async fn call_typed<T: DeserializeOwned>(request: &Request) -> Result<T, RideError> {
    let value = call(request).await?;
    serde_json::from_value(value)
        .map_err(|err| RideError::Bus(format!("the agent's reply did not read: {err}")))
}

/// One request whose answer is a path: a snapshot file, a media directory.
pub(crate) async fn path(request: &Request) -> Result<String, RideError> {
    let value = call(request).await?;
    match serde_json::from_value::<Reply>(value) {
        Ok(Reply::Path { path }) => Ok(path),
        Ok(_) => Err(RideError::Bus(
            "the agent answered a path with something else".into(),
        )),
        Err(err) => Err(RideError::Bus(format!(
            "the agent's reply did not read: {err}"
        ))),
    }
}

/// Pushes the provider table this instance owns. Called after every write of
/// `config.json`, so the agent module resolves a model against what is on disk.
pub(crate) async fn set_providers(providers: Value) -> Result<(), RideError> {
    call(&Request::SetProviders { providers }).await.map(|_| ())
}

/// The provider table, as the agent module asks for it on a cold boot.
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize)]
pub(crate) struct ProvidersResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Value>,
}

/// The event the agent module emits on `ride-std::agent::changed`.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct AgentChangedEvent {
    pub agent_id: String,
}

/// One agent's row, as the module that owns it wrote it.
pub(crate) async fn record(id: &str) -> Result<AgentRecord, RideError> {
    Ok(view(id, false).await?.meta)
}

/// One agent, cold or open, exactly as the listing serves it.
pub(crate) async fn view(id: &str, open: bool) -> Result<View, RideError> {
    call_typed(&Request::Get {
        id: id.to_string(),
        open,
    })
    .await
}

/// A new agent. The answer is the one row the create made.
pub(crate) async fn create(
    name: &str,
    model: Option<&str>,
    effort: Option<&str>,
    media_owner: Option<&str>,
    subagent: bool,
) -> Result<View, RideError> {
    call_typed(&Request::Create {
        name: name.to_string(),
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        media_owner: media_owner.map(str::to_string),
        subagent,
    })
    .await
}

/// What a `Put` changes. Every field says how far it reaches: a plain `None`
/// leaves the field alone, a `Some(None)` clears it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Put {
    pub(crate) name: Option<String>,
    pub(crate) model: Option<Option<String>>,
    pub(crate) effort: Option<Option<String>>,
    pub(crate) description: Option<Option<String>>,
    pub(crate) avatar: Option<Option<String>>,
    pub(crate) avatar_data_url: Option<String>,
    pub(crate) media_owner: Option<Option<String>>,
    pub(crate) subagent: Option<bool>,
}

/// One atomic write of an agent's row, answered with the row as it now reads.
pub(crate) async fn put(id: &str, put: Put) -> Result<View, RideError> {
    call_typed(&Request::Put {
        id: id.to_string(),
        name: put.name,
        model: put.model,
        effort: put.effort,
        description: put.description,
        avatar: put.avatar,
        avatar_data_url: put.avatar_data_url,
        media_owner: put.media_owner,
        subagent: put.subagent,
    })
    .await
}

/// Delivers one turn. `watch_sink` is the channel its ending is posted back on,
/// or none for a turn nobody waits for; the agent subscribes to the run before
/// it queues the turn, so the ending cannot be missed.
pub(crate) async fn post(
    id: &str,
    content: Vec<ContentBlock>,
    extra: crate::doc::Extra,
    notification: bool,
    watch_sink: Option<&str>,
) -> Result<uuid::Uuid, RideError> {
    let value = call(&Request::Post {
        id: id.to_string(),
        content,
        extra: serde_json::to_value(extra)?,
        notification,
        watch_sink: watch_sink.map(str::to_string),
    })
    .await?;
    match serde_json::from_value::<Reply>(value)? {
        Reply::ItemId { item_id } => Ok(item_id),
        _ => Err(RideError::Bus(
            "the agent answered a post with something else".into(),
        )),
    }
}

/// Watches the item `item` of `id`, with its ending posted back on `sink`.
pub(crate) async fn watch_finish(id: &str, item: &str, sink: &str) -> Result<(), RideError> {
    call(&Request::WatchFinish {
        id: id.to_string(),
        item_id: item.to_string(),
        sink_channel: sink.to_string(),
    })
    .await
    .map(|_| ())
}

/// One agent as a listing's tree needs it: the id, the name, and how it stands.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct Descendant {
    pub(crate) agent_id: String,
    pub(crate) name: String,
    #[serde(serialize_with = "status_json")]
    pub(crate) status: Status,
    pub(crate) seen_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) description: Option<String>,
}

fn status_json<S: serde::Serializer>(status: &Status, s: S) -> Result<S::Ok, S::Error> {
    crate::doc::status::status_value(status).serialize(s)
}

/// Every agent below `agent_id`, all the way down, with its row and how it
/// stands at this moment. The walk is this side's: the tree is here.
pub(crate) async fn descendants(
    ride: &crate::workspace::Ride,
    agent_id: &str,
) -> Result<Vec<Descendant>, RideError> {
    let edges = ride.relations.edges().await;
    let mut ids = vec![agent_id.to_string()];
    loop {
        let before = ids.len();
        for (child, parent) in &edges {
            if ids.contains(parent) && !ids.contains(child) {
                ids.push(child.clone());
            }
        }
        if ids.len() == before {
            break;
        }
    }
    ids.retain(|id| id != agent_id);
    let views: Vec<View> = call_typed(&Request::List).await?;
    let mut rows = Vec::new();
    for id in ids {
        let Some(view) = views.iter().find(|view| view.meta.id == id) else {
            continue;
        };
        rows.push(Descendant {
            agent_id: id,
            name: view.meta.name.clone(),
            description: view.meta.description.clone(),
            status: view.status.clone(),
            seen_at: Some(view.seen_at),
        });
    }
    Ok(rows)
}

/// The top-level agent `agent_id` belongs to: itself when it has no parent.
pub(crate) async fn top_agent_id(
    ride: &crate::workspace::Ride,
    agent_id: &str,
) -> Result<String, RideError> {
    let edges = ride.relations.edges().await;
    let mut id = agent_id.to_string();
    let mut seen = std::collections::HashSet::new();
    while seen.insert(id.clone()) {
        let Some(parent) = edges.get(&id) else {
            break;
        };
        id = parent.clone();
    }
    Ok(id)
}

/// One extension namespace's value, as a bundle asked for it.
pub(crate) async fn ext_get(id: &str, namespace: &str) -> Result<Option<String>, RideError> {
    let value = call(&Request::ExtStateGet {
        id: id.to_string(),
        namespace: namespace.to_string(),
    })
    .await?;
    match serde_json::from_value::<Reply>(value)? {
        Reply::ValueJson { value_json } => Ok(value_json),
        _ => Err(RideError::Bus(
            "the agent answered an ext get with something else".into(),
        )),
    }
}

/// Writes one extension namespace's value.
pub(crate) async fn ext_set(id: &str, namespace: &str, value_json: &str) -> Result<(), RideError> {
    call(&Request::ExtStateSet {
        id: id.to_string(),
        namespace: namespace.to_string(),
        value_json: value_json.to_string(),
    })
    .await
    .map(|_| ())
}

/// Removes one extension namespace.
pub(crate) async fn ext_delete(id: &str, namespace: &str) -> Result<(), RideError> {
    call(&Request::ExtStateDelete {
        id: id.to_string(),
        namespace: namespace.to_string(),
    })
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A view is one flat object: a screen reads `id` and `name` at the top
    /// level, and every caller here decodes the row with `#[serde(flatten)]`.
    #[test]
    fn a_view_reads_flattened() {
        let frame = serde_json::json!({
            "id": "alice",
            "name": "Alice",
            "model": "small",
            "created_at": "2026-01-01T00:00:00+00:00",
            "description": null,
            "avatar": null,
            "cached_spent": {},
            "status": "answering",
            "seen_at": "2026-01-01T00:00:01Z",
            "is_open": true,
        });
        let view: View = serde_json::from_value(frame).expect("a flat view reads back");
        assert_eq!(view.meta.id, "alice");
        assert_eq!(view.meta.name, "Alice");
        assert_eq!(view.status, Status::Answering);
        assert!(view.is_open);
    }

    /// The create's answer is one object, not a list: `POST /api/agents` serves
    /// the row it made.
    #[test]
    fn a_create_answers_one_row() {
        let frame = serde_json::json!({
            "id": "bob",
            "name": "Bob",
            "model": null,
            "created_at": "2026-01-01T00:00:00+00:00",
            "description": null,
            "avatar": null,
            "cached_spent": {},
            "status": "idle",
            "seen_at": "2026-01-01T00:00:01Z",
            "is_open": false,
        });
        let view: View = serde_json::from_value(frame).expect("a create's row reads back");
        assert_eq!(view.meta.id, "bob");
    }

    /// An agent's refusal keeps the code and status the gateway answers with.
    #[test]
    fn a_failure_keeps_its_code_and_status() {
        let envelope: ApiEnvelope = serde_json::from_value(serde_json::json!({
            "error": {
                "code": "unknown_agent",
                "message": "agent `ghost` is unknown",
                "status": 404
            }
        }))
        .expect("a refusal reads back");
        let failure = envelope.error.expect("a refusal");
        assert_eq!(failure.code, "unknown_agent");
        assert_eq!(failure.status, 404);
        assert!(envelope.response.is_none());
    }
}
