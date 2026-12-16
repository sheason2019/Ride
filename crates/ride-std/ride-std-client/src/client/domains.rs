//! Client-side domain dialers: agents, bundles, media, and health.

use crate::ImportSummary;
use crate::client::api_error::ApiError;
use crate::client::cache::Cache;
use crate::client::session::{LiveStream, Session};
use crate::protocol::config::{RideConfig, RideConfigPatch, SettingsFile};
use crate::protocol::wire::{content_path, decode_bytes, encode_bytes};
use crate::ride::std_agent::api::{
    ApiReply, ApiRequest, CreateRequest, FieldPatch, GetRequest, MediaReadRequest,
    MediaWriteRequest, PostRequest, PutRequest,
};
use crate::ride::std_provider::rpc::{RpcOp, RpcReply};
use crate::ride::std_provider::types::{
    ContentBlock, ExtHttpRequest, ExtHttpResponse, ImageSource,
};
use crate::sync::InboxEntry;
use crate::view::{AgentChange, AgentInfo, ModelEntry};
use base64::Engine;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) const AGENTS_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#agents";
pub(crate) const MODELS_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#models";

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
        match self
            .session
            .agent_call(ApiRequest::Create(CreateRequest {
                name: name.to_string(),
                model: model.map(str::to_string),
                effort: effort.map(str::to_string),
                parent_id: None,
                media_owner: None,
                subagent: false,
            }))
            .await?
        {
            ApiReply::View(view) => Ok(view),
            _ => Err(ApiError::Other("unexpected reply to agent create".into())),
        }
    }

    pub async fn get(&self, agent_id: &str) -> Result<AgentInfo, ApiError> {
        match self
            .session
            .agent_call(ApiRequest::Get(GetRequest {
                id: agent_id.to_string(),
                open: true,
            }))
            .await?
        {
            ApiReply::View(view) => Ok(view),
            _ => Err(ApiError::Other("unexpected reply to agent get".into())),
        }
    }

    pub async fn ext_http(&self, req: crate::ExtHttpCall) -> Result<crate::ExtHttpReply, ApiError> {
        use crate::ride::kernel::bus::{self, CallOptions, Context};
        let payload = serde_json::to_vec(&ExtHttpRequest {
            module: req.module.clone(),
            method: req.method,
            path: req.path,
            query: req.query,
            body: req.body,
        })?;
        let ctx = Context::new();
        ctx.set_request(&payload);
        bus::call(
            "host/kernel#ext/http".to_string(),
            &ctx,
            CallOptions {
                allow_draining: false,
                optional: false,
                target: Some(req.module),
                timeout_ms: None,
            },
        )
        .await
        .map_err(ApiError::Other)?;
        let raw = ctx
            .response()
            .ok_or_else(|| ApiError::Other("no response from ext_http target".into()))?;
        let resp: ExtHttpResponse = serde_json::from_slice(&raw)?;
        Ok(crate::ExtHttpReply {
            status: resp.status,
            content_type: resp.content_type,
            body: resp.body,
        })
    }

    pub async fn delete(&self, agent_id: &str) -> Result<Vec<String>, ApiError> {
        match self
            .session
            .agent_call(ApiRequest::Delete(agent_id.to_string()))
            .await?
        {
            ApiReply::Deleted(family) => Ok(family),
            _ => Err(ApiError::Other("unexpected reply to agent delete".into())),
        }
    }

    pub async fn export(&self, agent_id: &str) -> Result<Vec<u8>, ApiError> {
        let ApiReply::Bytes(encoded) = self
            .session
            .agent_call(ApiRequest::ExportAgent(agent_id.to_string()))
            .await?
        else {
            return Err(ApiError::Other("unexpected reply to agent export".into()));
        };
        decode_bytes(&encoded).map_err(ApiError::from)
    }

    pub async fn send_message(
        &self,
        agent_id: &str,
        content: &[ContentBlock],
    ) -> Result<(), ApiError> {
        self.session
            .agent_call(ApiRequest::Post(PostRequest {
                id: agent_id.to_string(),
                content: content.to_vec(),
                extra_json: None,
                notification: false,
            }))
            .await?;
        Ok(())
    }

    pub async fn withdraw(&self, agent_id: &str) -> Result<Option<InboxEntry>, ApiError> {
        match self
            .session
            .agent_call(ApiRequest::Withdraw(agent_id.to_string()))
            .await?
        {
            ApiReply::Withdrawn(entry) => Ok(entry),
            _ => Err(ApiError::Other("unexpected reply to agent withdraw".into())),
        }
    }

    pub async fn interrupt(&self, agent_id: &str) -> Result<(), ApiError> {
        self.session
            .agent_call(ApiRequest::Interrupt(agent_id.to_string()))
            .await?;
        Ok(())
    }

    pub async fn compact(&self, agent_id: &str) -> Result<(), ApiError> {
        self.session
            .agent_call(ApiRequest::Compact(agent_id.to_string()))
            .await?;
        Ok(())
    }

    pub async fn set_model(&self, agent_id: &str, model: &str) -> Result<(), ApiError> {
        self.session
            .agent_call(ApiRequest::Put(PutRequest {
                id: agent_id.to_string(),
                name: None,
                model: Some(FieldPatch::Set(model.to_string())),
                effort: None,
                description: None,
                avatar: None,
                avatar_data_url: None,
                media_owner: None,
                subagent: None,
            }))
            .await?;
        Ok(())
    }

    pub async fn set_effort(&self, agent_id: &str, effort: Option<&str>) -> Result<(), ApiError> {
        let patch = match effort {
            Some(value) => FieldPatch::Set(value.to_string()),
            None => FieldPatch::Clear,
        };
        self.session
            .agent_call(ApiRequest::Put(PutRequest {
                id: agent_id.to_string(),
                name: None,
                model: None,
                effort: Some(patch),
                description: None,
                avatar: None,
                avatar_data_url: None,
                media_owner: None,
                subagent: None,
            }))
            .await?;
        Ok(())
    }

    pub fn changes(&self) -> LiveStream<AgentChange> {
        self.session.live(AGENTS_CHANNEL, String::new)
    }

    pub fn watch_models(&self) -> LiveStream<Vec<ModelEntry>> {
        self.session.live(MODELS_CHANNEL, String::new)
    }

    pub async fn config(&self) -> Result<RideConfig, ApiError> {
        let RpcReply::Json(json) = self.session.provider_call(RpcOp::GetConfig).await?;
        Ok(serde_json::from_str(&json)?)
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
        let json = serde_json::to_string(config)?;
        let RpcReply::Json(reply) = self.session.provider_call(RpcOp::PutConfig(json)).await?;
        Ok(serde_json::from_str(&reply)?)
    }

    pub async fn save_config(&self, patch: &RideConfigPatch) -> Result<Vec<ModelEntry>, ApiError> {
        let json = serde_json::to_string(patch)?;
        let RpcReply::Json(reply) = self.session.provider_call(RpcOp::PatchConfig(json)).await?;
        Ok(serde_json::from_str(&reply)?)
    }

    pub async fn reload(&self) -> Result<Vec<ModelEntry>, ApiError> {
        let RpcReply::Json(reply) = self.session.provider_call(RpcOp::ReloadConfig).await?;
        Ok(serde_json::from_str(&reply)?)
    }

    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<ImportSummary, ApiError> {
        let ApiReply::Imported(summary) = self
            .session
            .agent_call(ApiRequest::ImportBundle(encode_bytes(&bytes)))
            .await?
        else {
            return Err(ApiError::Other("unexpected reply to import_bundle".into()));
        };
        Ok(ImportSummary {
            kind: "agent".into(),
            agent: summary.created.first().map(|root| crate::ImportedAgent {
                id: root.id.clone(),
                name: root.name.clone(),
                agents: summary.created.len() as u32,
            }),
            media_files: 0,
            warnings: summary.skipped,
        })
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

    /// Stage bytes already in memory. A shell uses this instead of writing a
    /// decoded attachment to a host temp file just to upload it.
    pub async fn upload_bytes(&self, scope: &str, bytes: Vec<u8>) -> Result<String, ApiError> {
        let relative = content_path(&bytes);
        self.session
            .agent_call(ApiRequest::MediaWrite(MediaWriteRequest {
                owner: scope.to_string(),
                relative: relative.clone(),
                bytes_base64: encode_bytes(&bytes),
            }))
            .await?;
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
        let ApiReply::Bytes(encoded) = self
            .session
            .agent_call(ApiRequest::MediaRead(MediaReadRequest {
                owner: context.to_string(),
                relative: relative.to_string(),
            }))
            .await?
        else {
            return Err(ApiError::Other("unexpected reply to media read".into()));
        };
        let bytes = decode_bytes(&encoded).map_err(ApiError::from)?;
        Session::write_file(&kept, &bytes)?;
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
        let url = self.upload_bytes(scope, bytes).await.ok()?;
        Some(ImageSource::Url(url))
    }
}
