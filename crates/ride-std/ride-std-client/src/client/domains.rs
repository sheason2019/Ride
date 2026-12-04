//! Client-side domain dialers: agents, bundles, media, and health.

use crate::ImportSummary;
use crate::client::api_error::ApiError;
use crate::client::cache::Cache;
use crate::client::session::Session;
use crate::client::session::SseStream;
use crate::protocol::config::{RideConfig, RideConfigPatch, SettingsFile};
use crate::protocol::persist::InboxEntry;
use crate::protocol::types_ext::Extra;
use crate::protocol::wire::{Kept, content_path, media_route};
use crate::ride::std_provider::types::{ContentBlock, ImageSource};
use crate::view::{AgentChange, AgentInfo, CreateAgent, ModelEntry};
use base64::Engine;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct Agents {
    session: Arc<Session>,
}

impl Agents {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    pub async fn create(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<AgentInfo, ApiError> {
        let body = CreateAgent {
            name: name.to_string(),
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
        };
        self.session.send("POST", "/api/agents", &body).await
    }

    pub async fn get(&self, agent_id: &str) -> Result<AgentInfo, ApiError> {
        self.session
            .send("GET", &format!("/api/agents/{agent_id}"), &())
            .await
    }

    pub async fn self_state(&self, id: &str) -> Result<crate::AgentSelf, ApiError> {
        self.session
            .send("GET", &format!("/api/agents/{id}/self"), &())
            .await
    }

    pub async fn delete(&self, agent_id: &str) -> Result<Vec<String>, ApiError> {
        self.session
            .send("DELETE", &format!("/api/agents/{agent_id}"), &())
            .await
    }

    pub async fn export(&self, agent_id: &str) -> Result<Vec<u8>, ApiError> {
        self.session
            .bytes(&format!("/api/agents/{agent_id}/export"))
            .await
    }

    pub async fn send_message(
        &self,
        agent_id: &str,
        content: &[ContentBlock],
        extra: &Extra,
    ) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .session
            .send(
                "POST",
                &format!("/api/agents/{agent_id}/messages"),
                &serde_json::json!({ "content": content, "extra": extra }),
            )
            .await?;
        Ok(())
    }

    pub async fn withdraw(&self, agent_id: &str) -> Result<Option<InboxEntry>, ApiError> {
        #[derive(serde::Deserialize)]
        struct Withdrawn {
            entry: Option<InboxEntry>,
        }
        let reply: Withdrawn = self
            .session
            .send("POST", &format!("/api/agents/{agent_id}/withdraw"), &())
            .await?;
        Ok(reply.entry)
    }

    pub async fn interrupt(&self, agent_id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .session
            .send("POST", &format!("/api/agents/{agent_id}/interrupt"), &())
            .await?;
        Ok(())
    }

    pub async fn compact(&self, agent_id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value = self
            .session
            .send("POST", &format!("/api/agents/{agent_id}/compact"), &())
            .await?;
        Ok(())
    }

    pub async fn set_model(&self, agent_id: &str, model: &str) -> Result<AgentInfo, ApiError> {
        self.session
            .send(
                "PATCH",
                &format!("/api/agents/{agent_id}"),
                &serde_json::json!({ "model": model }),
            )
            .await
    }

    pub async fn set_effort(
        &self,
        agent_id: &str,
        effort: Option<&str>,
    ) -> Result<AgentInfo, ApiError> {
        self.session
            .send(
                "PATCH",
                &format!("/api/agents/{agent_id}"),
                &serde_json::json!({ "effort": effort }),
            )
            .await
    }

    pub fn changes(&self) -> SseStream<AgentChange> {
        self.session.live("agents", String::new)
    }

    pub fn watch_models(&self) -> SseStream<Vec<ModelEntry>> {
        self.session.live("models", String::new)
    }

    pub async fn config(&self) -> Result<RideConfig, ApiError> {
        self.session.send("GET", "/api/config", &()).await
    }

    pub async fn export_settings(&self) -> Result<String, ApiError> {
        let config = self.config().await?;
        SettingsFile::of(config).to_json().map_err(ApiError::Other)
    }

    pub async fn import_settings(&self, raw: &str) -> Result<Vec<ModelEntry>, ApiError> {
        let config = SettingsFile::parse(raw).map_err(ApiError::Other)?;
        self.replace_config(&config).await
    }

    pub async fn replace_config(&self, config: &RideConfig) -> Result<Vec<ModelEntry>, ApiError> {
        self.session.send("PUT", "/api/config", config).await
    }

    pub async fn save_config(&self, patch: &RideConfigPatch) -> Result<Vec<ModelEntry>, ApiError> {
        self.session.send("PATCH", "/api/config", patch).await
    }

    pub async fn reload(&self) -> Result<Vec<ModelEntry>, ApiError> {
        self.session.send("POST", "/api/config/reload", &()).await
    }
}

#[derive(Debug, Clone)]
pub struct Bundles {
    session: Arc<Session>,
}

impl Bundles {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    pub async fn import(&self, bytes: Vec<u8>) -> Result<ImportSummary, ApiError> {
        self.session.post_bytes("/api/bundles/import", bytes).await
    }
}

#[derive(Debug, Clone)]
pub struct Media {
    session: Arc<Session>,
    cache: Cache,
}

impl Media {
    pub(crate) fn new(session: Arc<Session>, cache: Cache) -> Self {
        Self { session, cache }
    }

    /// Stages `source` into `scope`'s media directory and answers the
    /// `asset:` URL the conversation names: the bytes are hashed into their
    /// path, so the same picture is one file however often it is staged.
    pub async fn upload(&self, scope: &str, source: &std::path::Path) -> Result<String, ApiError> {
        let bytes = std::fs::read(source)
            .map_err(|err| ApiError::Other(format!("{}: {err}", source.display())))?;
        let relative = content_path(&bytes);
        let route = media_route(scope, &relative);
        self.session.post_bytes::<Kept>(&route, bytes).await?;
        Ok(format!("asset:{relative}"))
    }

    /// Stage bytes already in memory. A shell uses this instead of writing a
    /// decoded attachment to a host temp file just to upload it.
    pub async fn upload_bytes(&self, scope: &str, bytes: Vec<u8>) -> Result<String, ApiError> {
        let relative = content_path(&bytes);
        let route = media_route(scope, &relative);
        self.session.post_bytes::<Kept>(&route, bytes).await?;
        Ok(format!("asset:{relative}"))
    }

    pub async fn path(&self, context: &str, path: &str) -> Result<PathBuf, ApiError> {
        let relative = path.trim_start_matches('/');
        let kept = self
            .cache
            .media(context, relative)
            .ok_or_else(|| ApiError::Other(format!("not a media path: {path}")))?;
        if std::fs::metadata(&kept).is_ok() {
            return Ok(kept);
        }
        let remote = media_route(context, relative);
        self.session.download(&remote, &kept).await?;
        Ok(kept)
    }

    /// The reference `source` becomes once its bytes are kept: none for one
    /// that is a reference already, or whose bytes cannot be read or written.
    ///
    /// The bytes go to the daemon, which keeps them under the agent's media
    /// directory: the conversation names them, and every side that reads the
    /// name reads them from there.
    pub(crate) async fn keep(&self, scope: &str, source: &ImageSource) -> Option<ImageSource> {
        let ImageSource::Base64(image) = source else {
            return None;
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .ok()?;
        let relative = content_path(&bytes);
        let route = media_route(scope, &relative);
        self.session.post_bytes::<Kept>(&route, bytes).await.ok()?;
        Some(ImageSource::Url(format!("asset:{relative}")))
    }
}
