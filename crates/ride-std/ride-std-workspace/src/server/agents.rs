//! Serving-side agent HTTP and WebSocket handlers.
//!
//! Every one of these is a gateway: the row, its state and its conversation are
//! `ride-std-agent`'s, so what happens here is one ask on
//! `ride-std::agent::api` and one answer shaped for the wire. The two facts this
//! instance adds are `parent_id` (from `relations.json`) and `window` (from this
//! config), because neither is the agent's to know.

use crate::agent_api::{self, View};
use crate::doc::status::{AgentChange, AgentInfo, AgentRecord};
use crate::doc::wire::json_stream;
use crate::platform::wire::heard;
use crate::server::response::{ServeError, ServerResponse};
use crate::server::{CreateAgent, ModelEntry};
use crate::workspace::Ride;
use futures::StreamExt;
use futures::stream::BoxStream;
use std::sync::Arc;

/// Turns one agent's view into what the gateway serves: the parent from
/// `relations.json`, the window from this config, and the row exactly as the
/// agent module wrote it.
async fn info_of(ride: &Ride, view: View) -> AgentInfo {
    let parent_id = ride.relations.parent_of(&view.meta.id).await;
    let window = view
        .meta
        .model
        .as_deref()
        .and_then(|name| ride.settings.config().context_length(name));
    AgentInfo {
        record: AgentRecord {
            parent_id,
            ..view.meta
        },
        live: crate::doc::status::Live {
            status: view.status,
            seen_at: view.seen_at,
            spent: view.spent,
            context: view.context,
            window,
        },
    }
}

/// One agent, opened so its live state is real: what `/api/agents/{id}` answers.
pub(crate) async fn handle_get_agent(ride: &Ride, id: &str) -> Result<ServerResponse, ServeError> {
    let view = agent_api::view(id, true).await?;
    Ok(ServerResponse::json(200, &info_of(ride, view).await))
}

/// Every agent a listing carries: the top-level ones whole, and the sub-agents
/// whose runtime stands open — one that is running, or one a screen is reading.
/// A sub-agent at rest is not woken to be listed. A cold agent's snapshot is
/// never opened to answer this.
async fn every_agent(ride: &Ride) -> Result<Vec<AgentInfo>, crate::doc::error::RideError> {
    let views: Vec<View> = agent_api::call_typed(&agent_api::Request::List).await?;
    let mut agents = Vec::with_capacity(views.len());
    for view in views {
        // Whether this id is one the listing carries is a question about the
        // tree, answered here where the tree is.
        let parent = ride.relations.parent_of(&view.meta.id).await;
        if parent.is_some() && !view.is_open {
            continue;
        }
        agents.push(info_of(ride, view).await);
    }
    Ok(agents)
}

pub(crate) async fn handle_create(ride: &Ride, body: &[u8]) -> Result<ServerResponse, ServeError> {
    let body: CreateAgent = ServeError::parse_json(body)?;
    let view = agent_api::create(
        &body.name,
        body.model.as_deref(),
        body.effort.as_deref(),
        None,
        false,
    )
    .await?;
    Ok(ServerResponse::json(200, &info_of(ride, view).await))
}

pub(crate) async fn handle_self_state(id: &str) -> Result<ServerResponse, ServeError> {
    // The persona bundle owns the self route; the old URL keeps working by
    // forwarding onto the extension channel.
    let response = crate::ext_host::ext_http(&crate::ride::std_workspace::ext::ExtHttpRequest {
        module: "persona".into(),
        method: "GET".into(),
        path: format!("/agents/{id}/self"),
        query: Vec::new(),
        body: Vec::new(),
    })
    .await;
    Ok(crate::server::response::ext_http(response))
}

pub(crate) async fn handle_post_message(
    id: &str,
    body: &[u8],
) -> Result<ServerResponse, ServeError> {
    #[derive(serde::Deserialize)]
    struct PostMessage {
        content: Vec<crate::ride::std_provider::types::ContentBlock>,
        #[serde(default)]
        extra: crate::doc::Extra,
    }
    let body: PostMessage = ServeError::parse_json(body)?;
    let item_id = agent_api::post(id, body.content, body.extra, false, None).await?;
    Ok(ServerResponse::json(
        200,
        &serde_json::json!({ "item_id": item_id }),
    ))
}

pub(crate) async fn handle_withdraw(id: &str) -> Result<ServerResponse, ServeError> {
    let reply = agent_api::call(&agent_api::Request::Withdraw { id: id.to_string() }).await?;
    Ok(ServerResponse::json(200, &reply))
}

pub(crate) async fn handle_interrupt(id: &str) -> Result<ServerResponse, ServeError> {
    agent_api::call(&agent_api::Request::Interrupt { id: id.to_string() }).await?;
    Ok(ServerResponse::json(200, &serde_json::json!({})))
}

pub(crate) async fn handle_compact(id: &str) -> Result<ServerResponse, ServeError> {
    agent_api::call(&agent_api::Request::Compact { id: id.to_string() }).await?;
    Ok(ServerResponse::json(200, &serde_json::json!({})))
}

pub(crate) async fn handle_patch_agent(
    ride: &Ride,
    id: &str,
    body: &[u8],
) -> Result<ServerResponse, ServeError> {
    let value: serde_json::Value = ServeError::parse_json(body)?;
    let obj = value
        .as_object()
        .ok_or_else(|| ServeError::InvalidRequest("expected a JSON object".into()))?;
    let model = obj.get("model").map(|v| v.as_str().map(str::to_string));
    // An explicit `null` clears effort back to model default; empty string
    // carries that clear across `PutPatch`'s serde representation.
    let effort = obj.get("effort").map(|v| match v.as_str() {
        Some(s) => Some(s.to_string()),
        None => Some(String::new()),
    });
    let view = agent_api::put(
        id,
        agent_api::Put {
            model,
            effort,
            ..Default::default()
        },
    )
    .await?;
    Ok(ServerResponse::json(200, &info_of(ride, view).await))
}

pub(crate) async fn handle_delete_agent(
    ride: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    // The tree first: the workspace is the only side that knows which agents a
    // delete takes with it. Each is deleted by the module that owns it.
    let family = ride.relations.take_subtree(id).await?;
    for member in &family {
        let ask = agent_api::call(&agent_api::Request::Delete { id: member.clone() }).await;
        match ask {
            // A child the tree named but whose row is already gone is nothing
            // to refuse: the delete it asked for is what the caller wanted.
            Err(crate::doc::error::RideError::Agent { ref code, .. })
                if code == "unknown_agent" =>
            {
                continue;
            }
            Err(err) => return Err(err.into()),
            Ok(_) => {}
        }
    }
    Ok(ServerResponse::json(200, &family))
}

pub(crate) fn ws_models(ride: Arc<Ride>) -> BoxStream<'static, String> {
    let reloads = heard(ride.reloads.subscribe());
    let lists = futures::stream::once(async {})
        .chain(reloads)
        .map(move |()| ModelEntry::list(&ride.settings.config()));
    json_stream(lists)
}

pub(crate) fn handle_get_config(ride: &Ride) -> ServerResponse {
    ServerResponse::json(200, &(*ride.settings.config()).clone())
}

pub(crate) async fn handle_put_config(
    ride: &Arc<Ride>,
    body: &[u8],
) -> Result<ServerResponse, ServeError> {
    let config: crate::workspace::RideConfig = ServeError::parse_json(body)?;
    validate_config(&config).await?;
    crate::platform::config::save_config(&config)
        .await
        .map_err(ServeError::InvalidRequest)?;
    ride.reload(config).await?;
    Ok(ServerResponse::json(
        200,
        &ModelEntry::list(&ride.settings.config()),
    ))
}

pub(crate) async fn handle_patch_config(
    ride: &Arc<Ride>,
    body: &[u8],
) -> Result<ServerResponse, ServeError> {
    let patch: crate::doc::config::RideConfigPatch = ServeError::parse_json(body)?;
    let mut config = (*ride.settings.config()).clone();
    patch.apply(&mut config);
    validate_config(&config).await?;
    crate::platform::config::save_config(&config)
        .await
        .map_err(ServeError::InvalidRequest)?;
    ride.reload(config).await?;
    Ok(ServerResponse::json(
        200,
        &ModelEntry::list(&ride.settings.config()),
    ))
}

pub(crate) async fn validate_config(
    config: &crate::workspace::RideConfig,
) -> Result<(), ServeError> {
    if let Some(issue) = config.issues().first() {
        return Err(ServeError::InvalidRequest(issue.message()));
    }
    // Extensions that own a namespace get the last word on its shape. With none
    // mounted the hook is a no-op and this check is the core's own.
    let from_extensions =
        crate::ext_host::config_issues(&crate::ride::std_workspace::ext::ConfigValidateRequest {
            extensions_json: serde_json::to_string(&config.extensions).unwrap_or_default(),
        })
        .await;
    match from_extensions.first() {
        Some(issue) => Err(ServeError::InvalidRequest(issue.clone())),
        None => Ok(()),
    }
}

pub(crate) async fn handle_reload(ride: &Arc<Ride>) -> Result<ServerResponse, ServeError> {
    let config = crate::platform::config::load_config()
        .await
        .map_err(ServeError::InvalidRequest)?;
    ride.reload(config).await?;
    Ok(ServerResponse::json(
        200,
        &ModelEntry::list(&ride.settings.config()),
    ))
}

pub(crate) async fn ws_changes(ride: Arc<Ride>) -> Result<BoxStream<'static, String>, ServeError> {
    if std::env::var_os("RIDE_LIFE_LOG").is_some() {
        eprintln!("ws_changes: snapshot begin");
    }
    let changed = heard(ride.changes.subscribe());
    let first = AgentChange::Snapshot(every_agent(&ride).await?);
    let changes = throttled(changed).filter_map(move |id| {
        let ride = ride.clone();
        async move { change(&ride, id).await }
    });
    Ok(json_stream(
        futures::stream::once(async { first }).chain(changes),
    ))
}

/// How long one agent's changes wait before a second read of its row: the first
/// move reaches the screens the moment it happens, and a burst behind it —
/// usage counts, context meters ticking while a sub-agent works — collapses into
/// at most one read each window.
const CHANGE_WINDOW: std::time::Duration = std::time::Duration::from_millis(200);

/// The ids `changed` names, thinned per agent: an id nobody named inside the
/// window reads through at once; one still cooling down is held, and everything
/// it did lands as a single read when its window closes.
fn throttled(
    changed: impl futures::Stream<Item = String> + Send + 'static,
) -> impl futures::Stream<Item = String> + Send + 'static {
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
                        // held entry goes, or the window's flush would repeat a
                        // read this yield already made.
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
                    // the map nothing.
                    last_sent.retain(|_, at| now.duration_since(*at) < CHANGE_WINDOW);
                }
            }
        }
    }
}

/// One agent's row as the listing re-reads it, or its removal when the row is
/// gone.
async fn change(ride: &Ride, id: String) -> Option<AgentChange> {
    let read = agent_api::view(&id, false).await;
    match read {
        Ok(view) => {
            // Whether this id is one the listing carries is a question about
            // the tree, and the tree is here.
            let parent = ride.relations.parent_of(&view.meta.id).await;
            if parent.is_some() && !view.is_open {
                return None;
            }
            Some(AgentChange::Changed(Box::new(info_of(ride, view).await)))
        }
        Err(crate::doc::error::RideError::Agent { ref code, .. }) if code == "unknown_agent" => {
            Some(AgentChange::Removed(id))
        }
        Err(err) => {
            // A row that would not read is not one the listing carries any
            // more. Saying nothing leaves the last row this id had in place,
            // which is a lie about an agent that is no longer there.
            eprintln!("warning: read agent {id}: {err}");
            None
        }
    }
}
