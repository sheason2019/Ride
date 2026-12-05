//! Client-side domain dialers: agents, bundles, media, and health.

use crate::ImportSummary;
use crate::client::api_error::ApiError;
use crate::client::cache::Cache;
use crate::client::session::{LiveStream, Session};
use crate::protocol::config::{RideConfig, RideConfigPatch, SettingsFile};
use crate::protocol::persist::InboxEntry;
use crate::protocol::types_ext::Extra;
use crate::protocol::wire::{Failure, content_path, decode_bytes, encode_bytes};
use crate::ride::std_agent::api::{
    AgentChange as WireAgentChange, ApiReply, ApiRequest, CreateRequest, FieldPatch, GetRequest,
    MediaReadRequest, MediaWriteRequest, PostRequest, PutRequest,
};
use crate::ride::std_provider::types::{ContentBlock, ImageSource};
use crate::ride::std_workspace::ext::ExtHttpRequest;
use crate::ride::std_workspace::rpc::{RpcOp, RpcReply};
use crate::view::{AgentChange, AgentInfo, ModelEntry};
use base64::Engine;
use futures::StreamExt;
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
            ApiReply::View(view) => Ok(AgentInfo::from_wire(view)),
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
            ApiReply::View(view) => Ok(AgentInfo::from_wire(view)),
            _ => Err(ApiError::Other("unexpected reply to agent get".into())),
        }
    }

    pub async fn self_state(&self, id: &str) -> Result<crate::AgentSelf, ApiError> {
        let RpcReply::ExtHttp(resp) = self
            .session
            .workspace_call(RpcOp::ExtHttp(ExtHttpRequest {
                module: "persona".into(),
                method: "GET".into(),
                path: format!("/agents/{id}/self"),
                query: Vec::new(),
                body: Vec::new(),
            }))
            .await?
        else {
            return Err(ApiError::Other("unexpected reply to self_state".into()));
        };
        if !(200..300).contains(&resp.status) {
            let body = String::from_utf8_lossy(&resp.body);
            return Err(ApiError::Api {
                status: resp.status,
                failure: Failure::from_http(resp.status, &body),
            });
        }
        Ok(serde_json::from_slice(&resp.body)?)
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
        let RpcReply::Bytes(encoded) = self
            .session
            .workspace_call(RpcOp::ExportAgent(agent_id.to_string()))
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
        extra: &Extra,
    ) -> Result<(), ApiError> {
        let extra_json = if extra.is_empty() {
            None
        } else {
            Some(serde_json::to_string(extra)?)
        };
        self.session
            .agent_call(ApiRequest::Post(PostRequest {
                id: agent_id.to_string(),
                content: content.to_vec(),
                extra_json,
                notification: false,
                watch_sink: None,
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
        self.session
            .live::<WireAgentChange>("agents", String::new)
            .map(|item| item.map(AgentChange::from_wire))
            .boxed()
    }

    pub fn watch_models(&self) -> LiveStream<Vec<ModelEntry>> {
        self.session.live("models", String::new)
    }

    pub async fn config(&self) -> Result<RideConfig, ApiError> {
        let RpcReply::Json(json) = self.session.workspace_call(RpcOp::GetConfig).await? else {
            return Err(ApiError::Other("unexpected reply to get_config".into()));
        };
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
        let RpcReply::Json(reply) = self.session.workspace_call(RpcOp::PutConfig(json)).await?
        else {
            return Err(ApiError::Other("unexpected reply to replace_config".into()));
        };
        Ok(serde_json::from_str(&reply)?)
    }

    pub async fn save_config(&self, patch: &RideConfigPatch) -> Result<Vec<ModelEntry>, ApiError> {
        let json = serde_json::to_string(patch)?;
        let RpcReply::Json(reply) = self
            .session
            .workspace_call(RpcOp::PatchConfig(json))
            .await?
        else {
            return Err(ApiError::Other("unexpected reply to save_config".into()));
        };
        Ok(serde_json::from_str(&reply)?)
    }

    pub async fn reload(&self) -> Result<Vec<ModelEntry>, ApiError> {
        let RpcReply::Json(reply) = self.session.workspace_call(RpcOp::ReloadConfig).await? else {
            return Err(ApiError::Other("unexpected reply to reload".into()));
        };
        Ok(serde_json::from_str(&reply)?)
    }

    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<ImportSummary, ApiError> {
        let RpcReply::Json(reply) = self
            .session
            .workspace_call(RpcOp::ImportBundle(encode_bytes(&bytes)))
            .await?
        else {
            return Err(ApiError::Other("unexpected reply to import_bundle".into()));
        };
        Ok(serde_json::from_str(&reply)?)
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
        self.upload_bytes(scope, bytes).await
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
