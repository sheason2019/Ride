//! Every ask the workspace's gateway makes of the agents this instance holds,
//! answered from the rows and the documents themselves.
//!
//! A refusal keeps its own code and HTTP status — the gateway turns them into
//! the response a screen already switches on — so nothing here flattens a
//! failure into a string.

use super::{AgentChangedEvent, Answer, ApiFailure, CHANGED, PROVIDERS, ProvidersResponse};
use super::{Reply, Request};
use crate::store::StoreError;
use base64::Engine;
use serde_json::Value;
use uuid::Uuid;

/// Answers one request of `ride-std::agent::api`, as bytes to write under
/// `response`.
pub(crate) async fn handle(request: &[u8]) -> Vec<u8> {
    let request = match serde_json::from_slice::<Request>(request) {
        Ok(request) => request,
        Err(err) => {
            return Answer::failed(ApiFailure::new(
                "usage",
                format!("the request did not read: {err}"),
                400,
            ));
        }
    };
    match answer(request).await {
        Ok(reply) => Answer::ok(reply),
        Err(failure) => Answer::failed(failure),
    }
}

async fn answer(request: Request) -> Result<Reply, ApiFailure> {
    let agents = crate::lifecycle::agents().ok_or_else(not_ready)?;
    match request {
        // The agent entity: rows, their media, and the turns posted to them.
        Request::Create { .. }
        | Request::Get { .. }
        | Request::List
        | Request::Put { .. }
        | Request::Delete { .. }
        | Request::Post { .. }
        | Request::WatchFinish { .. }
        | Request::Interrupt { .. }
        | Request::Compact { .. }
        | Request::Withdraw { .. } => entity(&agents, request).await,
        // The agent's media: the directory a range read or a bundle pack names,
        // and the bytes a bundle import writes.
        Request::MediaDir { .. } | Request::MediaWrite { .. } => {
            conversation(&agents, request).await
        }
        Request::SetProviders { providers } => {
            crate::lifecycle::set_providers(providers)
                .map_err(|message| ApiFailure::new("usage", message, 400))?;
            Ok(Reply::Done {})
        }
    }
}

/// The agent entity's half: one row at a time.
async fn entity(
    agents: &std::sync::Arc<crate::agents::Agents>,
    request: Request,
) -> Result<Reply, ApiFailure> {
    match request {
        Request::Create {
            name,
            model,
            effort,
            media_owner,
            subagent,
        } => {
            let record = agents
                .create(crate::agents::CreateAgent {
                    name: &name,
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    media_owner: media_owner.as_deref(),
                    subagent,
                })
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            let view = agents
                .cold_view(&record.id)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            announce(&record.id).await;
            Ok(Reply::View(Box::new(view)))
        }
        Request::Get { id, open } => {
            let view = agents
                .view(&id, open)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(Reply::View(Box::new(view)))
        }
        Request::List => {
            let views = agents
                .views()
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(Reply::Views(views))
        }
        Request::Put { id, patch } => {
            put(agents, &id, patch).await?;
            let view = agents
                .view(&id, false)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            announce(&id).await;
            Ok(Reply::View(Box::new(view)))
        }
        Request::Delete { id } => {
            agents
                .delete(&id)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            announce(&id).await;
            Ok(Reply::Done {})
        }
        Request::Post {
            id,
            content,
            extra,
            notification,
            watch_sink,
        } => {
            let extra = parse_extra(&extra)?;
            let item_id = agents
                .post(&id, content, extra, notification, watch_sink.as_deref())
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(Reply::ItemId { item_id })
        }
        Request::WatchFinish {
            id,
            item_id,
            sink_channel,
        } => {
            agents
                .watch_finish(&id, &item_id, &sink_channel)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(Reply::Done {})
        }
        Request::Interrupt { id } => {
            agents
                .interrupt(&id)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(Reply::Done {})
        }
        Request::Compact { id } => {
            agents
                .compact(&id)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(Reply::Done {})
        }
        Request::Withdraw { id } => {
            let entry = agents
                .withdraw(&id)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(Reply::Withdrawn { entry })
        }
        _ => unreachable!("the entity half answered a conversation ask"),
    }
}

/// The media half: where an agent's files live, and the bytes a bundle writes.
async fn conversation(
    agents: &std::sync::Arc<crate::agents::Agents>,
    request: Request,
) -> Result<Reply, ApiFailure> {
    match request {
        Request::MediaDir { owner } => {
            // A sub-agent's files live under its owner's media, however deep it
            // sits: the caller names any agent id, and this answers with the
            // directory the top of that agent's chain keeps.
            let owner = agents
                .media()
                .owner_of(&owner)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            let dir = agents
                .media()
                .dir(&owner)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(Reply::Path {
                path: dir.display().to_string(),
            })
        }
        Request::MediaWrite {
            owner,
            relative,
            bytes_base64,
        } => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(bytes_base64.as_bytes())
                .map_err(|err| {
                    ApiFailure::new("usage", format!("the bytes are not base64: {err}"), 400)
                })?;
            let owner = agents
                .media()
                .owner_of(&owner)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            agents
                .media()
                .write(&owner, &relative, &bytes)
                .await
                .map_err(|err| ApiFailure::from_store(&err))?;
            Ok(Reply::Done {})
        }
        _ => unreachable!("the conversation half answered an entity ask"),
    }
}

fn not_ready() -> ApiFailure {
    ApiFailure::new("unavailable", "the agent module is not open", 503)
}

fn parse_extra(extra: &Value) -> Result<crate::doc::Extra, ApiFailure> {
    if extra.is_null() {
        return Ok(crate::doc::Extra::new());
    }
    serde_json::from_value(extra.clone())
        .map_err(|err| ApiFailure::new("usage", format!("the extra did not read: {err}"), 400))
}

async fn put(
    agents: &std::sync::Arc<crate::agents::Agents>,
    id: &str,
    put: super::PutPatch,
) -> Result<(), ApiFailure> {
    let runtime = agents
        .agent_open(id, false)
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    // The avatar first: a data URL is written to the owner's media before the
    // row names it, and a handle already externalised is read back to prove it
    // names a file this owner holds — so a row never points at bytes that are
    // not there.
    let avatar = match put.avatar_data_url {
        Some(data_url) => Some(Some(store_avatar(agents, id, &data_url).await?)),
        None => match put.avatar {
            Some(Some(handle)) if handle.starts_with("asset:") => {
                check_asset(agents, id, &handle).await?;
                Some(Some(handle))
            }
            other => other,
        },
    };
    // A rename is a naming decision: the look for a free name and the write are
    // one, so two renames cannot both take the same word.
    let _naming = if put.name.is_some() {
        Some(agents.store().naming().await)
    } else {
        None
    };
    if let Some(name) = put.name.as_deref() {
        let name = name.trim();
        if name.is_empty() {
            return Err(ApiFailure::new("usage", "an agent needs a name", 400));
        }
        if let Some(other) = agents
            .named(name)
            .await
            .map_err(|err| ApiFailure::from_store(&err))?
            && other.id != id
        {
            return Err(ApiFailure::from_store(&StoreError::AgentNameTaken {
                name: name.to_string(),
            }));
        }
        runtime
            .update(|row| row.name = name.to_string())
            .await
            .map_err(|err| ApiFailure::from_store(&err))?;
    }
    if let Some(settled) = config_change(&runtime, agents, put.model, put.effort).await? {
        let has_model = settled.0.is_some();
        runtime
            .update(|row| {
                row.model = settled.0;
                row.effort = settled.1;
            })
            .await
            .map_err(|err| ApiFailure::from_store(&err))?;
        if has_model {
            runtime.resume_inbox().await;
        }
    }
    let touches_row = put.description.is_some()
        || avatar.is_some()
        || put.media_owner.is_some()
        || put.subagent.is_some();
    if touches_row {
        runtime
            .update(|row| {
                if let Some(description) = &put.description {
                    row.description = description.clone();
                }
                if let Some(avatar) = &avatar {
                    row.avatar = avatar.clone();
                }
                if let Some(media_owner) = &put.media_owner {
                    row.media_owner = media_owner.clone();
                }
                if let Some(subagent) = put.subagent {
                    row.subagent = subagent;
                }
            })
            .await
            .map_err(|err| ApiFailure::from_store(&err))?;
    }
    Ok(())
}

/// The model and effort a `Put` settles the row on, validated against the
/// table before anything is written. `None` means the caller named neither, so
/// nothing about the config changes.
///
/// A model change clears the effort unless the same write names one: the effort
/// the old model accepted is not the new model's to accept, and carrying it
/// over would leave a row the table refuses.
async fn config_change(
    runtime: &crate::turn::AgentRuntime,
    agents: &std::sync::Arc<crate::agents::Agents>,
    model: Option<Option<String>>,
    effort: Option<Option<String>>,
) -> Result<Option<(Option<String>, Option<String>)>, ApiFailure> {
    if model.is_none() && effort.is_none() {
        return Ok(None);
    }
    // A model and its effort are checked against the provider table, and a
    // swap's replacement holds none until it asks: the first `Put` after a hot
    // swap would otherwise refuse a model the config does hold.
    crate::lifecycle::ensure_providers().await;
    let held = runtime
        .record()
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    let next_model = match &model {
        Some(given) => given.clone(),
        None => held.model.clone(),
    };
    if let Some(model) = next_model.as_deref() {
        agents
            .settings()
            .check_model(Some(model))
            .map_err(|err| ApiFailure::from_store(&err))?;
    }
    let next_effort = match &effort {
        Some(Some(s)) if s.is_empty() => None,
        Some(given) => given.clone(),
        None if model.is_some() => None,
        None => held.effort.clone(),
    };
    if let Some(name) = next_effort.as_deref() {
        agents
            .settings()
            .check_effort(next_model.as_deref(), Some(name))
            .map_err(|err| ApiFailure::from_store(&err))?;
    }
    Ok(Some((next_model, next_effort)))
}

/// Reads `handle` back under the owner `id`'s media, so an avatar the row is
/// about to name is one that exists. A handle that names nothing is refused
/// rather than written: a broken picture a screen cannot load is worse than a
/// clear refusal at the write that asked for it.
async fn check_asset(
    agents: &std::sync::Arc<crate::agents::Agents>,
    id: &str,
    handle: &str,
) -> Result<(), ApiFailure> {
    let owner = agents
        .media()
        .owner_of(id)
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    agents
        .media()
        .read_handle(&owner, handle)
        .await
        .map(|_| ())
        .map_err(|err| {
            ApiFailure::new(
                "usage",
                format!("avatar asset `{handle}` is not readable: {err}"),
                400,
            )
        })
}

/// The `asset:` handle an avatar data URL becomes: the bytes land in the
/// owner's media under a fresh name, and the row names them.
async fn store_avatar(
    agents: &std::sync::Arc<crate::agents::Agents>,
    id: &str,
    data_url: &str,
) -> Result<String, ApiFailure> {
    let (media_type, bytes) = split_avatar(data_url)?;
    let extension = match media_type {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        other => {
            return Err(ApiFailure::new(
                "usage",
                format!("unsupported avatar media type `{other}`"),
                400,
            ));
        }
    };
    let owner = agents
        .media()
        .owner_of(id)
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    let relative = format!("avatars/{}.{extension}", Uuid::new_v4());
    agents
        .media()
        .write(&owner, &relative, &bytes)
        .await
        .map_err(|err| ApiFailure::from_store(&err))?;
    Ok(format!("asset:{relative}"))
}

/// The media type and bytes of a base64 data URL.
fn split_avatar(url: &str) -> Result<(&str, Vec<u8>), ApiFailure> {
    let rest = url.strip_prefix("data:").ok_or_else(|| {
        ApiFailure::new(
            "usage",
            "an avatar must be a data URL or an `asset:<path>` handle",
            400,
        )
    })?;
    let (meta, data) = rest
        .split_once(',')
        .ok_or_else(|| ApiFailure::new("usage", "the avatar data URL has no comma", 400))?;
    let media_type = meta
        .strip_suffix(";base64")
        .ok_or_else(|| ApiFailure::new("usage", "the avatar data URL is not base64", 400))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|err| ApiFailure::new("usage", format!("the avatar is not base64: {err}"), 400))?;
    Ok((media_type, bytes))
}

/// Tells the workspace that one agent moved, on `ride-std::agent::changed`. A
/// listing re-reads the row and pushes it to its screens.
pub(crate) async fn announce(agent_id: &str) {
    let event = serde_json::to_vec(&AgentChangedEvent {
        agent_id: agent_id.to_string(),
    })
    .unwrap_or_default();
    crate::network::emit_optional(CHANGED, &event).await;
}

/// The providers the workspace holds, asked for when nothing has pushed them
/// yet: what a cold boot or a freshly swapped instance needs before it can
/// resolve a model.
pub(crate) async fn fetch_providers() {
    let Ok(Some(reply)) = crate::network::call(PROVIDERS, b"{}").await else {
        return;
    };
    let Ok(response) = serde_json::from_slice::<ProvidersResponse>(&reply) else {
        return;
    };
    if let Some(providers) = response.providers
        && let Err(err) = crate::lifecycle::set_providers(providers)
    {
        eprintln!("warning: the providers were not read: {err}");
    }
}
