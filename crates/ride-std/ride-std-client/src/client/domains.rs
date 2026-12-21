//! Client-side domain dialers: agents, bundles, media, and health.

use crate::client::api_error::ApiError;
use crate::client::cache::Cache;
use crate::client::session::Session;
use crate::protocol::wire::content_path;
use crate::ride::std_agent::api::{
    ApiReply, ApiRequest, CreateRequest, FieldPatch, GetRequest, PostRequest, PutRequest,
    SendNowRequest, WithdrawRequest,
};
use crate::ride::std_agent::events::Failure;
use crate::ride::std_provider::types::{ContentBlock, ImageSource};
use crate::sync::InboxEntry;
use crate::view::{AgentInfo, CatalogResponse, PublicModel};
use base64::Engine;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) const AGENTS_LIVE_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#agents/live";
pub(crate) const MEDIA_WRITE_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#media/write";
pub(crate) const MEDIA_READ_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#media/read";
pub(crate) const CATALOG_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#catalog";
pub(crate) const MODELS_LIVE_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#models/live";
pub(crate) const PROVIDER_RELOAD_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/provider#reload";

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
                group: None,
                extra_json: None,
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

    pub async fn delete(&self, agent_id: &str) -> Result<String, ApiError> {
        match self
            .session
            .agent_call(ApiRequest::Delete(agent_id.to_string()))
            .await?
        {
            ApiReply::Deleted(removed) => Ok(removed),
            _ => Err(ApiError::Other("unexpected reply to agent delete".into())),
        }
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

    pub async fn withdraw(
        &self,
        agent_id: &str,
        item_id: Option<&str>,
    ) -> Result<Option<InboxEntry>, ApiError> {
        match self
            .session
            .agent_call(ApiRequest::Withdraw(WithdrawRequest {
                agent_id: agent_id.to_string(),
                item_id: item_id.map(str::to_string),
            }))
            .await?
        {
            ApiReply::Withdrawn(entry) => Ok(entry),
            _ => Err(ApiError::Other("unexpected reply to agent withdraw".into())),
        }
    }

    pub async fn send_now(&self, agent_id: &str, item_id: &str) -> Result<(), ApiError> {
        self.session
            .agent_call(ApiRequest::SendNow(SendNowRequest {
                agent_id: agent_id.to_string(),
                item_id: item_id.to_string(),
            }))
            .await?;
        Ok(())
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
                group: None,
                extra_json: None,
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
                group: None,
                extra_json: None,
            }))
            .await?;
        Ok(())
    }

    pub async fn list(&self) -> Result<Vec<AgentInfo>, ApiError> {
        match self.session.agent_call(ApiRequest::ListAgents).await? {
            ApiReply::Views(views) => Ok(views),
            _ => Err(ApiError::Other("unexpected reply to agent list".into())),
        }
    }

    pub async fn models(&self) -> Result<Vec<PublicModel>, ApiError> {
        let catalog: CatalogResponse = self
            .session
            .request_center_json(CATALOG_CHANNEL, &())
            .await?;
        Ok(catalog.models)
    }

    pub async fn reload(&self) -> Result<Vec<PublicModel>, ApiError> {
        let catalog: CatalogResponse = self
            .session
            .request_center_json(PROVIDER_RELOAD_CHANNEL, &())
            .await?;
        Ok(catalog.models)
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
        let frame = encode_media_write_frame(scope, &relative, &bytes)?;
        let raw = self
            .session
            .request_center_raw(MEDIA_WRITE_CHANNEL, frame)
            .await?;
        let reply: Result<(), Failure> = serde_json::from_slice(&raw)?;
        reply.map_err(ApiError::from)?;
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
        let req = serde_json::to_vec(&serde_json::json!({
            "owner": context,
            "relative": relative,
        }))?;
        let raw = self
            .session
            .request_center_raw(MEDIA_READ_CHANNEL, req)
            .await?;
        let bytes = decode_media_read_reply(&raw)?;
        Session::write_file(&kept, bytes)?;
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

fn encode_media_write_frame(
    owner: &str,
    relative: &str,
    bytes: &[u8],
) -> Result<Vec<u8>, ApiError> {
    let header = serde_json::to_vec(&serde_json::json!({
        "owner": owner,
        "relative": relative,
    }))?;
    let len = u32::try_from(header.len())
        .map_err(|_| ApiError::Other("media write header exceeds u32::MAX".into()))?;
    let mut frame = Vec::with_capacity(4 + header.len() + bytes.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(bytes);
    Ok(frame)
}

fn decode_media_read_reply(raw: &[u8]) -> Result<&[u8], ApiError> {
    match raw.split_first() {
        Some((0x00, bytes)) => Ok(bytes),
        Some((0x01, err_bytes)) => {
            let failure: Failure = serde_json::from_slice(err_bytes)?;
            Err(ApiError::from(failure))
        }
        Some((tag, _)) => Err(ApiError::Other(format!(
            "unexpected media read frame tag 0x{tag:02x}"
        ))),
        None => Err(ApiError::Other("empty media read reply".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_media_frames_roundtrip_and_reject_invalid_tags() {
        let frame = encode_media_write_frame("a1", "images/x.png", b"\x89PNG\r\n").unwrap();
        let hdr_len = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
        let hdr: serde_json::Value = serde_json::from_slice(&frame[4..4 + hdr_len]).unwrap();
        assert_eq!(hdr["owner"], "a1");
        assert_eq!(hdr["relative"], "images/x.png");
        assert_eq!(&frame[4 + hdr_len..], b"\x89PNG\r\n");

        let mut ok_reply = vec![0x00];
        ok_reply.extend_from_slice(b"raw-bytes");
        assert_eq!(decode_media_read_reply(&ok_reply).unwrap(), b"raw-bytes");

        let mut err_reply = vec![0x01];
        err_reply.extend_from_slice(
            &serde_json::to_vec(&Failure::new("not_found", "missing").with_status(404)).unwrap(),
        );
        let err = decode_media_read_reply(&err_reply).unwrap_err();
        assert_eq!(err.failure().status, Some(404));
        assert!(decode_media_read_reply(&[]).is_err());
        assert!(decode_media_read_reply(&[0x09]).is_err());
    }
}
