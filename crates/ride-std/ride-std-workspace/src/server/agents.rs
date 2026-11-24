//! Serving-side agent HTTP and WebSocket handlers.

use crate::platform::wire::{heard, json_stream};
use crate::server::response::{ServeError, ServerResponse};
use crate::view::{AgentChange, AgentInfo, CreateAgent, ModelEntry};
use crate::workspace::store::model::agents;
use crate::workspace::{Ride, RideConfig, RideConfigPatch, RideError};
use futures::Stream;
use futures::StreamExt;
use futures::stream::BoxStream;
use std::sync::Arc;

/// Reads one agent record into the pure display model.
pub(crate) async fn read_agent_info(
    workspace: &Ride,
    record: agents::Model,
) -> Result<AgentInfo, RideError> {
    let config = workspace.settings.config();
    let model = record.model.as_deref().and_then(|name| config.model(name));
    let window = model.and_then(|(_, model)| model.context_length);
    // Only an agent whose runtime stands open has live state worth reading.
    // Opening the others just to list them would load every `snapshot.loro`
    // into memory; their settled summary lives on the row instead.
    let live = workspace
        .opened()
        .await
        .into_iter()
        .find(|agent| agent.id() == record.id);
    let (status, context, spent, seen_at) = match live {
        Some(agent) => {
            let seen_at = agent
                .last_active()
                .await?
                .unwrap_or_else(|| record.created_at.with_timezone(&chrono::Utc));
            (
                agent.status(),
                agent.context(),
                agent.spent().await?,
                seen_at,
            )
        }
        None => {
            let seen_at = record
                .last_active_at
                .as_deref()
                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                .map(|at| at.with_timezone(&chrono::Utc))
                .unwrap_or_else(|| record.created_at.with_timezone(&chrono::Utc));
            (
                ride_std_core::engine::Status::Idle,
                None,
                record.cached_spent,
                seen_at,
            )
        }
    };
    Ok(AgentInfo {
        status,
        seen_at,
        spent,
        context,
        window,
        record,
    })
}

pub(crate) async fn handle_get_agent(
    workspace: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    let record = workspace.agent_reading(id).await?.record().await?;
    Ok(ServerResponse::json(
        200,
        &read_agent_info(workspace, record).await?,
    ))
}

/// The ids of the agents whose runtime stands open right now: the ones a
/// pass over the listing may carry without waking anything.
async fn open_ids(workspace: &Ride) -> std::collections::HashSet<String> {
    workspace
        .opened()
        .await
        .iter()
        .map(|agent| agent.id().to_string())
        .collect()
}

/// Every agent a listing carries: the top-level agents whole, and the
/// sub-agents whose runtime stands open — one that is running, or one a screen
/// is reading. A sub-agent at rest is not woken to be listed: it belongs to a
/// conversation, not to the workspace's own listing, and waking every one of
/// them on every listing change would open the whole tree off the disk.
async fn every_agent(workspace: &Ride) -> Result<Vec<AgentInfo>, RideError> {
    let opened = open_ids(workspace).await;
    let records: Vec<_> = workspace
        .agents()
        .await?
        .into_iter()
        .filter(|record| record.parent_id.is_none() || opened.contains(&record.id))
        .collect();
    let mut agents = Vec::new();
    for read in futures::future::join_all(
        records
            .into_iter()
            .map(|record| read_agent_info(workspace, record)),
    )
    .await
    {
        match read {
            Ok(info) => agents.push(info),
            Err(RideError::UnknownAgent { .. }) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(agents)
}

pub(crate) async fn handle_create(
    workspace: &Ride,
    body: &[u8],
) -> Result<ServerResponse, ServeError> {
    let body: CreateAgent = ServeError::parse_json(body)?;
    let record = workspace
        .create_agent(
            &body.name,
            body.model.as_deref(),
            body.effort.as_deref(),
            None,
        )
        .await?;
    Ok(ServerResponse::json(
        200,
        &read_agent_info(workspace, record).await?,
    ))
}

pub(crate) async fn handle_self_state(
    _workspace: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    // The persona bundle owns the self route now; the old URL keeps working
    // by forwarding onto the extension channel.
    let response = crate::ext_host::ext_http(&ride_std_core::types::ExtHttpRequest {
        module: "persona".into(),
        method: "GET".into(),
        path: format!("/agents/{id}/self"),
        query: std::collections::BTreeMap::new(),
        body: Vec::new(),
    })
    .await;
    let content_type = if response.content_type.is_empty() {
        "application/json"
    } else {
        response.content_type.as_str()
    };
    Ok(ServerResponse::bytes(
        response.status,
        content_type,
        response.body,
    ))
}

pub(crate) async fn handle_delete_agent(
    workspace: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    Ok(ServerResponse::json(
        200,
        &workspace.delete_agent(id).await?,
    ))
}

pub(crate) fn ws_models(workspace: Arc<Ride>) -> BoxStream<'static, String> {
    let reloads = heard(workspace.reloads.subscribe());
    let lists = futures::stream::once(async {})
        .chain(reloads)
        .map(move |()| ModelEntry::list(&workspace.settings.config()));
    json_stream(lists)
}

pub(crate) fn handle_get_config(workspace: &Ride) -> ServerResponse {
    ServerResponse::json(200, &(*workspace.settings.config()).clone())
}

pub(crate) async fn handle_put_config(
    workspace: &Ride,
    body: &[u8],
) -> Result<ServerResponse, ServeError> {
    let config: RideConfig = ServeError::parse_json(body)?;
    validate_config(&config).await?;
    crate::platform::config::save_config(&config)
        .await
        .map_err(ServeError::InvalidRequest)?;
    workspace.reload(config);
    Ok(ServerResponse::json(
        200,
        &ModelEntry::list(&workspace.settings.config()),
    ))
}

pub(crate) async fn handle_patch_config(
    workspace: &Ride,
    body: &[u8],
) -> Result<ServerResponse, ServeError> {
    let patch: RideConfigPatch = ServeError::parse_json(body)?;
    let mut config = (*workspace.settings.config()).clone();
    patch.apply(&mut config);
    validate_config(&config).await?;
    crate::platform::config::save_config(&config)
        .await
        .map_err(ServeError::InvalidRequest)?;
    workspace.reload(config);
    Ok(ServerResponse::json(
        200,
        &ModelEntry::list(&workspace.settings.config()),
    ))
}

pub(crate) async fn validate_config(config: &RideConfig) -> Result<(), ServeError> {
    if let Some(issue) = config.issues().first() {
        return Err(ServeError::InvalidRequest(issue.message()));
    }
    // Extensions that own a namespace get the last word on its shape. With
    // none mounted the hook is a no-op and this check is the core's own.
    let from_extensions =
        crate::ext_host::config_issues(&ride_std_core::types::ConfigValidateFrame {
            extensions: config.extensions.clone(),
            issues: Vec::new(),
        })
        .await;
    match from_extensions.first() {
        Some(issue) => Err(ServeError::InvalidRequest(issue.clone())),
        None => Ok(()),
    }
}

pub(crate) async fn handle_reload(workspace: &Ride) -> Result<ServerResponse, ServeError> {
    let config = crate::platform::config::load_config()
        .await
        .map_err(ServeError::InvalidRequest)?;
    workspace.reload(config);
    Ok(ServerResponse::json(
        200,
        &ModelEntry::list(&workspace.settings.config()),
    ))
}

pub(crate) async fn ws_changes(
    workspace: Arc<Ride>,
) -> Result<BoxStream<'static, String>, ServeError> {
    if std::env::var_os("RIDE_LIFE_LOG").is_some() {
        eprintln!("ws_changes: snapshot begin");
    }
    let changed = heard(workspace.changes.subscribe());
    let first = AgentChange::Snapshot(every_agent(&workspace).await?);
    let changes = throttled(changed).filter_map(move |id| {
        let workspace = workspace.clone();
        async move { change(&workspace, id).await }
    });
    Ok(json_stream(
        futures::stream::once(async { first }).chain(changes),
    ))
}

/// How long one agent's changes wait before a second read of its row: the
/// first move reaches the screens the moment it happens, and a burst behind
/// it — usage counts, context meters ticking while a sub-agent works —
/// collapses into at most one read each window.
const CHANGE_WINDOW: std::time::Duration = std::time::Duration::from_millis(200);

/// The ids `changed` names, thinned per agent: an id nobody named inside the
/// window reads through at once; one still cooling down is held, and
/// everything it did lands as a single read when its window closes.
fn throttled(
    changed: impl Stream<Item = String> + Send + 'static,
) -> impl Stream<Item = String> + Send + 'static {
    async_stream::stream! {
        use std::collections::{HashMap, HashSet};
        let mut changed = std::pin::pin!(changed);
        let mut last_sent: HashMap<String, std::time::Instant> = HashMap::new();
        let mut pending: HashSet<String> = HashSet::new();
        loop {
            let due = pending
                .iter()
                .map(|id| last_sent[id] + CHANGE_WINDOW)
                .min();
            tokio::select! {
                id = changed.next() => {
                    let Some(id) = id else {
                        for id in std::mem::take(&mut pending) {
                            yield id;
                        }
                        break;
                    };
                    let now = std::time::Instant::now();
                    let cooled = last_sent
                        .get(&id)
                        .is_none_or(|at| now.duration_since(*at) >= CHANGE_WINDOW);
                    if cooled {
                        // Already held and now cooled again counts once: the
                        // held entry goes, or the window's flush would repeat
                        // a read this yield already made.
                        pending.remove(&id);
                        last_sent.insert(id.clone(), now);
                        yield id;
                    } else {
                        pending.insert(id);
                    }
                }
                _ = crate::platform::rt::sleep(
                    due.unwrap_or_else(std::time::Instant::now)
                        .saturating_duration_since(std::time::Instant::now()),
                ), if due.is_some() => {
                    let now = std::time::Instant::now();
                    for id in std::mem::take(&mut pending) {
                        last_sent.insert(id.clone(), now);
                        yield id;
                    }
                    // An agent nobody has named since its window closed owes
                    // the map nothing: the ids a workspace churns through do
                    // not gather here for good.
                    last_sent.retain(|_, at| now.duration_since(*at) < CHANGE_WINDOW);
                }
            }
        }
    }
}

async fn change(workspace: &Ride, id: String) -> Option<AgentChange> {
    let read = async {
        // The row off the disk, not through a runtime: whether this id is one
        // the listing carries is a question about the tree, and opening an
        // agent to answer it would wake every sub-agent that ever moved.
        let record = workspace.agent_record(&id).await?;
        if record.parent_id.is_some() && !open_ids(workspace).await.contains(&id) {
            return Ok(None);
        }
        Ok(Some(read_agent_info(workspace, record).await?))
    };
    match read.await {
        Ok(Some(info)) => Some(AgentChange::Changed(Box::new(info))),
        Ok(None) => None,
        Err(RideError::UnknownAgent { .. }) => Some(AgentChange::Removed(id)),
        Err(err) => {
            // A row that would not read is not one the listing carries any
            // more — a sub-agent's file half written, or gone. Saying nothing
            // leaves the last row this id had in place, which is a lie about
            // an agent that is no longer there.
            eprintln!("warning: read agent {id}: {err}");
            None
        }
    }
}
