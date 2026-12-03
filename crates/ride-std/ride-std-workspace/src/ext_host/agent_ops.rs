//! The controlled agent operations a zero-permission bundle may ask the core to
//! perform. Every one is a request on `ride-std::agent::api`: the bundle never
//! opens a row, a media file or a document itself.

use crate::agent_api::{self, Request};
use crate::ride::std_workspace::ext::{
    AgentOpsRequest, AgentOpsResponse, AgentProfileSetOp, PostToAgentOp, ReadHistoryPageOp,
    WatchSubAgentOp,
};
use serde_json::{Value, json};

fn fail(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// The remaining operation set, each answered from the one module that owns the
/// agent rows and their conversations. The tools the workspace owns call its
/// functions directly; only what another bundle still asks for crosses this bus.
pub async fn agent_ops(request: Vec<u8>) -> Result<Vec<u8>, String> {
    let request: AgentOpsRequest =
        serde_json::from_slice(&request).map_err(|err| err.to_string())?;
    let ride = crate::server::workspace().map_err(|err| err.message)?;
    let value = match request {
        AgentOpsRequest::AgentProfileGet(agent_id) => Some(profile_get(&ride, &agent_id).await?),
        AgentOpsRequest::AgentProfileSet(op) => {
            profile_set(op).await?;
            None
        }
        AgentOpsRequest::ReadHistoryPage(ReadHistoryPageOp {
            agent_id,
            before,
            limit,
        }) => {
            // The same cursor the `audit` tool uses: a record id, not an index.
            // A malformed id refuses instead of silently starting over.
            let before = before
                .map(|id| {
                    id.parse()
                        .map_err(|_| "before must be a record id".to_string())
                })
                .transpose()?;
            let page: Vec<Value> = agent_api::call_typed(&Request::HistoryPage {
                id: agent_id,
                before,
                limit,
            })
            .await
            .map_err(fail)?;
            Some(serde_json::to_value(page).map_err(fail)?)
        }
        AgentOpsRequest::PostToAgent(PostToAgentOp {
            agent_id,
            content,
            extra_json,
            notification,
        }) => {
            let extra: crate::doc::Extra =
                serde_json::from_str(&extra_json.unwrap_or_else(|| "{}".into())).map_err(fail)?;
            let id = agent_api::post(&agent_id, content, extra, notification, None)
                .await
                .map_err(fail)?;
            Some(json!({ "item_id": id }))
        }
        AgentOpsRequest::WatchSubAgentFinish(WatchSubAgentOp {
            agent_id,
            item_id,
            sink_channel,
        }) => {
            // The bundle named where the ending goes, and that is where it goes:
            // a reply to `sink_channel` is a stream the bundle still holds, and
            // redirecting it to this module's own would strand it.
            agent_api::watch_finish(&agent_id, &item_id, &sink_channel)
                .await
                .map_err(fail)?;
            None
        }
    };
    let response = AgentOpsResponse {
        value_json: value.map(|v| serde_json::to_string(&v).unwrap_or_default()),
    };
    serde_json::to_vec(&response).map_err(|err| err.to_string())
}

async fn profile_get(
    ride: &std::sync::Arc<crate::workspace::Ride>,
    agent_id: &str,
) -> Result<Value, String> {
    let record = agent_api::record(agent_id).await.map_err(fail)?;
    let top = agent_api::top_agent_id(ride, agent_id)
        .await
        .map_err(fail)?;
    let parent_id = ride.relations.parent_of(agent_id).await;
    Ok(json!({
        "agent_id": record.id,
        "name": record.name,
        "description": record.description,
        "avatar": record.avatar,
        "parent_id": parent_id,
        "top_agent_id": top,
    }))
}

/// Applies a profile in one write. An avatar the guest picked out of a
/// conversation arrives as a data URL or an `asset:` handle, and the agent
/// module stores the bytes under the owner's media while it writes the row — so
/// the row never names bytes that are not there, and this is one request rather
/// than three.
async fn profile_set(op: AgentProfileSetOp) -> Result<(), String> {
    let profile: Value = serde_json::from_str(&op.profile_json).map_err(fail)?;
    // A data URL's bytes are written by the module that owns the media; an
    // `asset:` handle is checked by that module to still name a file this owner
    // holds. Either way the avatar and the rest of the profile land in one
    // write. A handle naming neither is refused, not silently dropped: a guest
    // that sends one has a bug, and a picture that vanishes without a word is
    // the worst way to learn it.
    let (avatar_data_url, avatar) = match op.avatar_image.as_deref() {
        Some(handle) => {
            let picked = AvatarHandle::classify(handle)?;
            (picked.data_url, picked.avatar)
        }
        None => (
            None,
            profile
                .get("avatar")
                .map(|value| value.as_str().map(str::to_string)),
        ),
    };
    let name = profile
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string);
    let description = profile
        .get("description")
        .map(|value| value.as_str().map(str::to_string));
    agent_api::put(
        &op.agent_id,
        agent_api::Put {
            name,
            description,
            avatar,
            avatar_data_url,
            ..Default::default()
        },
    )
    .await
    .map_err(fail)?;
    Ok(())
}

/// An avatar a guest asked to store, sorted into the two shapes the agent
/// module accepts: bytes to write, or a handle to verify. A scheme neither
/// names is refused.
#[derive(Debug, PartialEq, Eq)]
struct AvatarHandle {
    data_url: Option<String>,
    avatar: Option<Option<String>>,
}

impl AvatarHandle {
    fn classify(handle: &str) -> Result<Self, String> {
        if handle.starts_with("data:") {
            return Ok(Self {
                data_url: Some(handle.to_string()),
                avatar: None,
            });
        }
        if handle.starts_with("asset:") {
            return Ok(Self {
                data_url: None,
                avatar: Some(Some(handle.to_string())),
            });
        }
        Err("avatar must be a data URL or an `asset:<path>` handle".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_data_url_is_bytes_to_store() {
        let picked = AvatarHandle::classify("data:image/png;base64,AAAA").expect("a data URL");
        assert_eq!(
            picked.data_url.as_deref(),
            Some("data:image/png;base64,AAAA")
        );
        assert_eq!(picked.avatar, None, "nothing is named until the bytes land");
    }

    #[test]
    fn an_asset_handle_is_named_on_the_row() {
        let picked = AvatarHandle::classify("asset:avatars/x.png").expect("an asset handle");
        assert_eq!(picked.data_url, None, "there are no bytes to write");
        assert_eq!(
            picked.avatar,
            Some(Some("asset:avatars/x.png".to_string())),
            "the handle is the value the row takes"
        );
    }

    /// A guest that sends a URL or garbage is told, rather than having its
    /// avatar silently dropped.
    #[test]
    fn any_other_scheme_is_refused() {
        for bad in ["http://example.com/a.png", "avatars/x.png", "", "file:/a"] {
            let error = AvatarHandle::classify(bad).expect_err("a foreign scheme is refused");
            assert!(
                error.contains("data URL") && error.contains("asset:"),
                "the refusal names both shapes: {error}"
            );
        }
    }
}
