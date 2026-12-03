//! The channel this module asks `ride-std-agent` on: every operation its
//! gateway serves that belongs to one agent, plus the provider table it pushes.
//!
//! The frames are bare JSON on `ride-std::agent::api`, answered under
//! `response` with either `{"response": …}` or `{"error": {code, message,
//! status}}`. The error is kept whole: its `code` is the word a screen switches
//! on and its `status` is the HTTP status the gateway answers, so a refusal
//! never degrades into a bare string with a guess at the status.

use crate::doc::error::RideError;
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
    Post {
        id: String,
        content: Vec<ContentBlock>,
        extra: Value,
        notification: bool,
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

/// What an answer carries, under `response`. The variants are spelled by the
/// field each one holds, so a caller asks for the shape it expects.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(untagged)]
pub(crate) enum Reply {
    ItemId { item_id: uuid::Uuid },
    Path { path: String },
    ValueJson { value_json: Option<String> },
    Done {},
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
struct Frame {
    #[serde(default)]
    response: Option<Value>,
    #[serde(default)]
    error: Option<Failure>,
}

/// One request, answered with the `response` value as it stands. A refusal
/// keeps its code and status as the error a gateway turns into a response.
pub(crate) async fn call(request: &Request) -> Result<Value, RideError> {
    call_value(request).await
}

/// One request whose answer is a path: a snapshot file, a media directory.
pub(crate) async fn path(request: &Request) -> Result<String, RideError> {
    let value = call_value(request).await?;
    serde_json::from_value::<Reply>(value)
        .map(|reply| match reply {
            Reply::Path { path } => Ok(path),
            _ => Err(RideError::Bus(
                "the agent answered a path with something else".into(),
            )),
        })
        .map_err(|err| RideError::Bus(format!("the agent's reply did not read: {err}")))?
}

/// One request, answered with the `response` value as it stands: what a caller
/// decodes itself when the shape is not one [`Reply`] names.
pub(crate) async fn call_value(request: &Request) -> Result<Value, RideError> {
    let frame = serde_json::to_vec(request)?;
    let answer = crate::network::call(AGENT_API, &frame)
        .await
        .map_err(RideError::Bus)?
        .ok_or_else(|| RideError::Bus("nothing answered on the agent channel".to_string()))?;
    let frame: Frame = serde_json::from_slice(&answer)?;
    if let Some(failure) = frame.error {
        return Err(RideError::agent(
            failure.code,
            failure.message,
            failure.status,
        ));
    }
    frame.response.ok_or_else(|| {
        RideError::Bus("the agent answered with neither a reply nor a refusal".into())
    })
}

/// One request, decoded into the shape its caller asked for.
pub(crate) async fn call_typed<T: DeserializeOwned>(request: &Request) -> Result<T, RideError> {
    let value = call_value(request).await?;
    serde_json::from_value(value)
        .map_err(|err| RideError::Bus(format!("the agent's reply did not read: {err}")))
}

/// Pushes the provider table this instance owns. Called after every write of
/// `config.json`, so the agent module resolves a model against what is on disk.
pub(crate) async fn set_providers(providers: Value) -> Result<(), RideError> {
    call(&Request::SetProviders { providers }).await.map(|_| ())
}

/// The provider table, as the agent module asks for it on a cold boot.
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize)]
pub(crate) struct ProvidersFrame {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Value>,
}

/// The frame the agent module emits on `ride-std::agent::changed`.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct ChangedFrame {
    pub agent_id: String,
}

/// One agent's row, as the module that owns it wrote it.
pub(crate) async fn record(ride: &crate::workspace::Ride, id: &str) -> Result<Row, RideError> {
    let view: RowView = call_typed(&Request::Get {
        id: id.to_string(),
        open: false,
    })
    .await?;
    let _ = ride;
    Ok(view.meta)
}

/// The row shape both `Get` and `List` answer with: the agent's own fields,
/// flattened exactly as they sit in `agent.json`.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct RowView {
    #[serde(flatten)]
    pub(crate) meta: Row,
}

pub(crate) use crate::doc::status::AgentRecord as Row;

/// The id, name and model a create answered with.
pub(crate) async fn create(
    ride: &crate::workspace::Ride,
    name: &str,
    model: Option<&str>,
    effort: Option<&str>,
    media_owner: Option<&str>,
    subagent: bool,
) -> Result<Row, RideError> {
    let views: Vec<RowView> = call_typed(&Request::Create {
        name: name.to_string(),
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        media_owner: media_owner.map(str::to_string),
        subagent,
    })
    .await?;
    let _ = ride;
    views
        .into_iter()
        .next()
        .map(|view| view.meta)
        .ok_or_else(|| RideError::Bus("the agent answered a create with no row".into()))
}

/// Posts one turn to `id`, answering the queued item's id.
pub(crate) async fn post(
    ride: &crate::workspace::Ride,
    id: &str,
    content: Vec<ContentBlock>,
    extra: crate::doc::Extra,
    notification: bool,
) -> Result<uuid::Uuid, RideError> {
    let _ = ride;
    let value = call_value(&Request::Post {
        id: id.to_string(),
        content,
        extra: serde_json::to_value(extra)?,
        notification,
    })
    .await?;
    match serde_json::from_value::<Reply>(value)? {
        Reply::ItemId { item_id } => Ok(item_id),
        _ => Err(RideError::Bus(
            "the agent answered a post with something else".into(),
        )),
    }
}

/// Watches the item `item` of `id`, with its ending posted back to this
/// instance on `ride-std::workspace::sub-agent-finish`.
pub(crate) async fn watch_finish(
    ride: &crate::workspace::Ride,
    id: &str,
    item: &str,
) -> Result<(), RideError> {
    let _ = ride;
    call(&Request::WatchFinish {
        id: id.to_string(),
        item_id: item.to_string(),
        sink_channel: SUB_AGENT_FINISH.to_string(),
    })
    .await
    .map(|_| ())
}

/// One agent as a listing's tree needs it: the id, the name, and the row.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct Descendant {
    pub(crate) agent_id: String,
    pub(crate) name: String,
    #[serde(serialize_with = "status_json")]
    pub(crate) status: crate::doc::Status,
    pub(crate) seen_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) description: Option<String>,
}

fn status_json<S: serde::Serializer>(status: &crate::doc::Status, s: S) -> Result<S::Ok, S::Error> {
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

/// One agent as `Get` and `List` answer it, for the walks above.
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct View {
    #[serde(flatten)]
    pub(crate) meta: Row,
    #[serde(with = "view_status")]
    pub(crate) status: crate::doc::Status,
    pub(crate) seen_at: chrono::DateTime<chrono::Utc>,
}

mod view_status {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<crate::doc::Status, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        let unknown = || serde::de::Error::custom("unknown agent status");
        match value {
            serde_json::Value::String(name) => match name.as_str() {
                "idle" => Ok(crate::doc::Status::Idle),
                "answering" => Ok(crate::doc::Status::Answering),
                "compacting" => Ok(crate::doc::Status::Compacting),
                "interrupted" => Ok(crate::doc::Status::Interrupted),
                _ => Err(unknown()),
            },
            serde_json::Value::Object(mut fields) => fields
                .remove("failed")
                .and_then(|value| value.as_str().map(str::to_string))
                .map(crate::doc::Status::Failed)
                .ok_or_else(unknown),
            _ => Err(unknown()),
        }
    }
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
pub(crate) async fn put(
    ride: &crate::workspace::Ride,
    id: &str,
    put: Put,
) -> Result<Row, RideError> {
    let _ = ride;
    let view: RowView = call_typed(&Request::Put {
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
    .await?;
    Ok(view.meta)
}

/// One extension namespace's value, as a bundle asked for it.
pub(crate) async fn ext_get(
    ride: &crate::workspace::Ride,
    id: &str,
    namespace: &str,
) -> Result<Option<String>, RideError> {
    let _ = ride;
    let value = call_value(&Request::ExtStateGet {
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
pub(crate) async fn ext_set(
    ride: &crate::workspace::Ride,
    id: &str,
    namespace: &str,
    value_json: &str,
) -> Result<(), RideError> {
    let _ = ride;
    call(&Request::ExtStateSet {
        id: id.to_string(),
        namespace: namespace.to_string(),
        value_json: value_json.to_string(),
    })
    .await
    .map(|_| ())
}

/// Removes one extension namespace.
pub(crate) async fn ext_delete(
    ride: &crate::workspace::Ride,
    id: &str,
    namespace: &str,
) -> Result<(), RideError> {
    let _ = ride;
    call(&Request::ExtStateDelete {
        id: id.to_string(),
        namespace: namespace.to_string(),
    })
    .await
    .map(|_| ())
}
