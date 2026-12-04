//! The requests `ride-std::agent::api` carries, and the listener that answers
//! them.
//!
//! The requests are bare JSON, not WIT. A listing's agent row has an exact JSON
//! shape the gateway serves untouched — a WIT record would rename every field
//! on the way through, and the whole point of this channel is that the answer
//! is already what a screen reads.

use crate::doc::status::AgentView;
use crate::ride::std_provider::types::ContentBlock;
use crate::store::StoreError;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod server;

pub(crate) use server::{announce, fetch_providers, handle, handle_agent_ops};

/// The channel the workspace asks this module on.
pub(crate) const API: &str = "ride-std::agent::api";
/// Controlled agent operations channel answered directly (profile/post/watch),
/// forwarding `ReadHistoryPage` down to `ride-std-persist-server`.
pub(crate) const CORE_AGENT_OPS: &str = "ride-std::core::agent-ops";
/// The channel this module names when an agent it holds has moved.
pub(crate) const CHANGED: &str = "ride-std::agent::changed";
/// Where this module reads the providers the workspace owns before anything
/// pushed them.
pub(crate) const PROVIDERS: &str = "ride-std::workspace::providers";

/// One ask of this module. One variant per operation, so a caller spells what
/// it wants and never a document byte.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Request {
    /// Refresh the provider table a model, its endpoint and its effort resolve
    /// against. The file itself stays the workspace's.
    SetProviders {
        providers: serde_json::Value,
    },
    Create {
        name: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        media_owner: Option<String>,
        #[serde(default)]
        subagent: bool,
    },
    Get {
        id: String,
        #[serde(default)]
        open: bool,
    },
    List,
    /// An atomic write of the row: every `None` leaves its field alone, every
    /// `Some(None)` clears it.
    Put {
        id: String,
        #[serde(flatten)]
        patch: PutPatch,
    },
    Delete {
        id: String,
    },
    Post {
        id: String,
        content: Vec<ContentBlock>,
        #[serde(default)]
        extra: serde_json::Value,
        #[serde(default)]
        notification: bool,
        /// Where the turn's ending is posted back, when the caller waits for
        /// it. The run is subscribed *before* the turn is queued, so a turn
        /// that ends at once cannot finish before its watcher is listening.
        #[serde(default)]
        watch_sink: Option<String>,
    },
    Interrupt {
        id: String,
    },
    Compact {
        id: String,
    },
    Withdraw {
        id: String,
    },
    /// The directory `owner` keeps its media in, for a range read or a bundle
    /// packing files straight off the disk.
    MediaDir {
        owner: String,
    },
    MediaWrite {
        owner: String,
        relative: String,
        bytes_base64: String,
    },
}

/// Deserialize a JSON field where absent is `None`, explicit `null` is
/// `Some(None)`, and a value is `Some(Some(v))`.
fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// What a `Put` changes, flattened into the request beside its `id`. Every
/// field says how far it reaches: an absent field leaves the field alone, a
/// `null` (`Some(None)`) clears it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PutPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub model: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub effort: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub description: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub avatar: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_data_url: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub media_owner: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<bool>,
}

/// What a request answers with.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Reply {
    Views(Vec<AgentView>),
    View(Box<AgentView>),
    ItemId {
        item_id: Uuid,
    },
    Withdrawn {
        entry: Option<crate::persist::wire::WireInboxEntry>,
    },
    Path {
        path: String,
    },
    Done {},
}

/// What a request is refused with: the code a caller switches on and the HTTP
/// status it becomes. A bare message would lose both.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ApiFailure {
    pub code: String,
    pub message: String,
    pub status: u16,
}

impl ApiFailure {
    pub(crate) fn new(code: impl Into<String>, message: impl Into<String>, status: u16) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status,
        }
    }

    /// The HTTP status a store refusal becomes, and the word a screen switches
    /// on. The vocabulary is the same one the gateway served directly before
    /// this channel existed, so no screen changes.
    pub(crate) fn from_store(err: &StoreError) -> Self {
        let (code, status) = match err {
            StoreError::UnknownAgent { .. } => ("unknown_agent", 404),
            StoreError::AgentNameTaken { .. } => ("agent_name_taken", 409),
            StoreError::UnknownModel { .. } => ("unknown_model", 400),
            StoreError::NoModel { .. } => ("no_model", 400),
            StoreError::Usage { .. } => ("usage", 400),
            StoreError::Corrupt(_) => ("corrupt", 500),
            StoreError::Io(_) => ("io", 500),
            StoreError::Json(_) => ("json", 500),
            StoreError::Agent(_) => ("agent", 500),
            StoreError::Persist { code, .. } => (code.as_str(), 500),
            StoreError::Bus(_) => ("bus", 500),
        };
        Self::new(code, err.to_string(), status)
    }
}

/// What answers a request: `response` on success, `error` on a
/// refusal. One of the two is always present, so a caller never reads silence
/// as success.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Answer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<Reply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiFailure>,
}

impl Answer {
    pub(crate) fn ok(reply: Reply) -> Vec<u8> {
        serde_json::to_vec(&Self {
            response: Some(reply),
            error: None,
        })
        .unwrap_or_default()
    }

    pub(crate) fn failed(failure: ApiFailure) -> Vec<u8> {
        serde_json::to_vec(&Self {
            response: None,
            error: Some(failure),
        })
        .unwrap_or_default()
    }
}

/// The event this module emits on `ride-std::agent::changed`: which agent
/// moved, so the workspace re-reads its row and pushes it to its screens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AgentChangedEvent {
    pub agent_id: String,
}

/// The answer this module reads on `ride-std::workspace::providers`: the
/// `providers` table of the config the workspace owns. The request carries no
/// fields, so it is an empty JSON object.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ProvidersResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `Put` is one flat object on the wire: the id beside every field it
    /// changes, no nested `patch`. The gateway and its screens read this shape
    /// as it stands, so a wrapper added here would break all of them at once.
    #[test]
    fn a_put_flattens_its_patch_into_the_request() {
        let frame = serde_json::json!({
            "op": "put",
            "id": "agent-1",
            "name": "Alice",
            "model": "small",
            "effort": null,
            "description": null,
            "avatar": "asset:avatars/a.png",
            "avatar_data_url": null,
            "media_owner": null,
            "subagent": true,
        });
        let request: Request = serde_json::from_value(frame.clone()).expect("a put reads");
        let Request::Put { id, patch } = &request else {
            panic!("the op tag names a put: {request:?}");
        };
        assert_eq!(id, "agent-1");
        assert_eq!(patch.name.as_deref(), Some("Alice"));
        assert_eq!(patch.model, Some(Some("small".into())));
        // An explicit JSON `null` deserializes as `Some(None)` (clear), while
        // an absent field deserializes as `None` (leave alone).
        assert_eq!(patch.effort, Some(None));
        assert_eq!(patch.description, Some(None));
        assert_eq!(patch.avatar, Some(Some("asset:avatars/a.png".into())));
        assert_eq!(patch.avatar_data_url, None);
        assert_eq!(patch.media_owner, Some(None));
        assert_eq!(patch.subagent, Some(true));

        let written = serde_json::to_value(&request).expect("a put writes");
        for key in [
            "op",
            "id",
            "name",
            "model",
            "effort",
            "description",
            "avatar",
            "media_owner",
            "subagent",
        ] {
            assert_eq!(written.get(key), frame.get(key), "`{key}` keeps its place");
        }
        assert!(written.get("avatar_data_url").is_none());
        assert!(
            written.get("patch").is_none(),
            "the patch is flat, not nested: {written}"
        );
    }

    /// A field the caller leaves out reaches no field of the patch: what a
    /// partial write is.
    #[test]
    fn a_put_names_only_what_it_changes() {
        let request: Request =
            serde_json::from_value(serde_json::json!({ "op": "put", "id": "a", "name": "B" }))
                .expect("a put reads");
        let Request::Put { patch, .. } = request else {
            panic!("the op tag names a put");
        };
        assert_eq!(patch.name.as_deref(), Some("B"));
        assert!(patch.model.is_none());
        assert!(patch.subagent.is_none());
    }
}
