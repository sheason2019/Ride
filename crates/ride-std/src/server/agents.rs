//! Serving-side agent HTTP and WebSocket handlers.

use crate::platform::wire::{heard, json_stream};
use crate::server::response::{ServeError, ServerResponse};
use crate::view::status::{
    AgentChange, AgentInfo, ContextUsage, CreateAgent, ModelEntry, run_state,
};
use crate::workspace::store::model::agents;
use crate::workspace::{Ride, RideConfig, RideConfigPatch, RideError};
use futures::StreamExt;
use futures::stream::BoxStream;
use std::sync::Arc;

/// Reads one agent record into the pure display model.
pub(crate) async fn read_agent_info(
    workspace: &Ride,
    record: agents::Model,
) -> Result<AgentInfo, RideError> {
    let agent = workspace.agent(&record.id).await?;
    let config = workspace.settings.config();
    let model = record.model.as_deref().and_then(|name| config.model(name));
    let window = model.and_then(|(_, model)| model.context_length);
    let status = agent.status();
    let context = agent.context().map(|usage| ContextUsage { usage, window });
    let spent = agent.spent().await?;
    let last_active = agent.last_active().await?;
    let run = run_state(status, &spent, context, last_active, record.created_at);
    Ok(AgentInfo {
        busy: run.busy,
        failed: run.failed,
        interrupted: run.interrupted,
        usage_parts: run.usage_parts,
        context_label: run.context_label,
        status_label: run.status_label,
        status: run.status,
        seen_at: run.seen_at,
        record,
    })
}

pub(crate) async fn handle_get_agent(
    workspace: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    let record = workspace.agent(id).await?.record().await?;
    Ok(ServerResponse::json(
        200,
        &read_agent_info(workspace, record).await?,
    ))
}

async fn every_agent(workspace: &Ride) -> Result<Vec<AgentInfo>, RideError> {
    let records: Vec<_> = workspace
        .agents()
        .await?
        .into_iter()
        .filter(|record| record.parent_id.is_none())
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
    workspace: &Ride,
    id: &str,
) -> Result<ServerResponse, ServeError> {
    Ok(ServerResponse::json(200, &workspace.agent_self(id).await?))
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
    validate_config(&config)?;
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
    validate_config(&config)?;
    crate::platform::config::save_config(&config)
        .await
        .map_err(ServeError::InvalidRequest)?;
    workspace.reload(config);
    Ok(ServerResponse::json(
        200,
        &ModelEntry::list(&workspace.settings.config()),
    ))
}

fn validate_config(config: &RideConfig) -> Result<(), ServeError> {
    match config.issues().first() {
        Some(issue) => Err(ServeError::InvalidRequest(issue.message())),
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
    let changed = heard(workspace.changes.subscribe());
    let first = AgentChange::Snapshot(every_agent(&workspace).await?);
    let changes = changed.filter_map(move |id| {
        let workspace = workspace.clone();
        async move { change(&workspace, id).await }
    });
    Ok(json_stream(
        futures::stream::once(async { first }).chain(changes),
    ))
}

async fn change(workspace: &Ride, id: String) -> Option<AgentChange> {
    let read = async {
        let record = workspace.agent(&id).await?.record().await?;
        if record.parent_id.is_some() {
            return Ok(None);
        }
        Ok(Some(read_agent_info(workspace, record).await?))
    };
    match read.await {
        Ok(Some(info)) => Some(AgentChange::Changed(Box::new(info))),
        Ok(None) => None,
        Err(RideError::UnknownAgent { .. }) => Some(AgentChange::Removed(id)),
        Err(err) => {
            eprintln!("warning: read agent {id}: {err}");
            None
        }
    }
}
