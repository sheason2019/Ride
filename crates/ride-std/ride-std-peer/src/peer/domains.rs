//! Peer-side domain dialers: agents, models, and media over the kernel bus.

use std::path::PathBuf;

use base64::Engine;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::contract::{
    ApiReply, ApiRequest, ApiResponse, CreateRequest, FieldPatch, GetRequest, PostRequest,
    PutRequest, SendNowRequest, WithdrawRequest,
};
use crate::contract::{ContentBlock, ImageSource};
use crate::peer::cache::Cache;
use crate::protocol::wire::{Failure, content_path};
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use crate::sync::InboxEntry;
use crate::view::{AgentInfo, CatalogResponse, PublicModel};

pub(crate) const AGENT_API_CHANNEL: &str = crate::contract::channels::AGENT_SESSION_API;
pub(crate) const AGENTS_LIVE_CHANNEL: &str = crate::contract::channels::AGENT_AGENTS_LIVE;
pub(crate) const MEDIA_WRITE_CHANNEL: &str = crate::contract::channels::AGENT_MEDIA_WRITE;
pub(crate) const MEDIA_READ_CHANNEL: &str = crate::contract::channels::AGENT_MEDIA_READ;
pub(crate) const CATALOG_CHANNEL: &str = crate::contract::channels::PROVIDER_CATALOG_READ;
pub(crate) const MODELS_LIVE_CHANNEL: &str = crate::contract::channels::PROVIDER_MODELS_LIVE;
pub(crate) const PROVIDER_RELOAD_CHANNEL: &str = crate::contract::channels::PROVIDER_CATALOG_RELOAD;
const RPC_TIMEOUT_MS: u64 = 60_000;

async fn request_central_raw(channel: &str, payload: Vec<u8>) -> Result<Vec<u8>, Failure> {
    bus::request(
        channel.to_string(),
        payload,
        RequestOptions {
            node: RequestNode::Central,
            allow_draining: false,
            target: None,
            timeout_ms: Some(RPC_TIMEOUT_MS),
            trace_id: None,
        },
    )
    .await
    .map_err(Failure::from_bus_error)
}

async fn request_central_json<Req: Serialize, Resp: DeserializeOwned>(
    channel: &str,
    req: &Req,
) -> Result<Resp, Failure> {
    let payload = serde_json::to_vec(req)?;
    let bytes = request_central_raw(channel, payload).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn agent_call(request: ApiRequest) -> Result<ApiReply, Failure> {
    let payload = serde_json::to_vec(&request)?;
    let bytes = request_central_raw(AGENT_API_CHANNEL, payload).await?;
    match serde_json::from_slice::<ApiResponse>(&bytes)? {
        ApiResponse::Ok(reply) => Ok(reply),
        ApiResponse::Err(failure) => Err(failure),
    }
}

pub async fn create_agent(
    name: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<AgentInfo, Failure> {
    match agent_call(ApiRequest::Create(CreateRequest {
        name: name.to_string(),
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        group: None,
        extra_json: None,
    }))
    .await?
    {
        ApiReply::View(view) => Ok(*view),
        _ => Err(Failure::other("unexpected reply to agent create")),
    }
}

pub async fn get_agent(agent_id: &str) -> Result<AgentInfo, Failure> {
    match agent_call(ApiRequest::Get(GetRequest {
        id: agent_id.to_string(),
        open: true,
    }))
    .await?
    {
        ApiReply::View(view) => Ok(*view),
        _ => Err(Failure::other("unexpected reply to agent get")),
    }
}

pub async fn delete_agent(agent_id: &str) -> Result<String, Failure> {
    match agent_call(ApiRequest::Delete(agent_id.to_string())).await? {
        ApiReply::Deleted(removed) => Ok(removed),
        _ => Err(Failure::other("unexpected reply to agent delete")),
    }
}

pub async fn send_message(agent_id: &str, content: &[ContentBlock]) -> Result<(), Failure> {
    agent_call(ApiRequest::Post(PostRequest {
        id: agent_id.to_string(),
        content: content.to_vec(),
        extra_json: None,
        notification: false,
    }))
    .await?;
    Ok(())
}

pub async fn withdraw(
    agent_id: &str,
    item_id: Option<&str>,
) -> Result<Option<InboxEntry>, Failure> {
    match agent_call(ApiRequest::Withdraw(WithdrawRequest {
        agent_id: agent_id.to_string(),
        item_id: item_id.map(str::to_string),
    }))
    .await?
    {
        ApiReply::Withdrawn(entry) => Ok(entry),
        _ => Err(Failure::other("unexpected reply to agent withdraw")),
    }
}

pub async fn send_now(agent_id: &str, item_id: &str) -> Result<(), Failure> {
    agent_call(ApiRequest::SendNow(SendNowRequest {
        agent_id: agent_id.to_string(),
        item_id: item_id.to_string(),
    }))
    .await?;
    Ok(())
}

pub async fn interrupt(agent_id: &str) -> Result<(), Failure> {
    agent_call(ApiRequest::Interrupt(agent_id.to_string())).await?;
    Ok(())
}

pub async fn compact(agent_id: &str) -> Result<(), Failure> {
    agent_call(ApiRequest::Compact(agent_id.to_string())).await?;
    Ok(())
}

pub async fn set_model(agent_id: &str, model: &str) -> Result<(), Failure> {
    agent_call(ApiRequest::Put(PutRequest {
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

pub async fn set_effort(agent_id: &str, effort: Option<&str>) -> Result<(), Failure> {
    let patch = match effort {
        Some(value) => FieldPatch::Set(value.to_string()),
        None => FieldPatch::Clear,
    };
    agent_call(ApiRequest::Put(PutRequest {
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

pub async fn list_agents() -> Result<Vec<AgentInfo>, Failure> {
    match agent_call(ApiRequest::ListAgents).await? {
        ApiReply::Views(views) => Ok(views),
        _ => Err(Failure::other("unexpected reply to agent list")),
    }
}

pub async fn models() -> Result<Vec<PublicModel>, Failure> {
    let catalog: CatalogResponse =
        request_central_json(CATALOG_CHANNEL, &serde_json::json!({})).await?;
    Ok(catalog.models)
}

pub async fn reload_models() -> Result<Vec<PublicModel>, Failure> {
    let catalog: CatalogResponse =
        request_central_json(PROVIDER_RELOAD_CHANNEL, &serde_json::json!({})).await?;
    Ok(catalog.models)
}

#[derive(Debug, Clone)]
pub struct Media {
    cache: Cache,
}

impl Media {
    pub(crate) fn new(cache: Cache) -> Self {
        Self { cache }
    }

    /// Stage bytes already in memory. A shell uses this instead of writing a
    /// decoded attachment to a host temp file just to upload it.
    pub async fn upload_bytes(&self, scope: &str, bytes: Vec<u8>) -> Result<String, Failure> {
        let relative = content_path(&bytes);
        let frame = encode_media_write_frame(scope, &relative, &bytes)?;
        let raw = request_central_raw(MEDIA_WRITE_CHANNEL, frame).await?;
        let reply: Result<(), Failure> = serde_json::from_slice(&raw)?;
        reply?;
        Ok(format!("asset:{relative}"))
    }

    pub async fn path(&self, context: &str, path: &str) -> Result<PathBuf, Failure> {
        let relative = path.trim_start_matches('/');
        let kept = self
            .cache
            .media(context, relative)
            .ok_or_else(|| Failure::other(format!("not a media path: {path}")))?;
        if std::fs::metadata(&kept).is_ok() {
            return Ok(kept);
        }
        let req = serde_json::to_vec(&serde_json::json!({
            "owner": context,
            "relative": relative,
        }))?;
        let raw = request_central_raw(MEDIA_READ_CHANNEL, req).await?;
        let bytes = decode_media_read_reply(&raw)?;
        self.cache
            .write(&kept, bytes)
            .await
            .map_err(|err| Failure::other(format!("{}: {err}", kept.display())))?;
        Ok(kept)
    }

    /// The reference `source` becomes once its bytes are kept: none for one
    /// that is a reference already, or whose bytes cannot be read or written.
    ///
    /// The bytes go to the central, which keeps them under the agent's media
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

fn encode_media_write_frame(owner: &str, relative: &str, bytes: &[u8]) -> Result<Vec<u8>, Failure> {
    let header = serde_json::to_vec(&serde_json::json!({
        "owner": owner,
        "relative": relative,
    }))?;
    let len = u32::try_from(header.len())
        .map_err(|_| Failure::other("media write header exceeds u32::MAX"))?;
    let mut frame = Vec::with_capacity(4 + header.len() + bytes.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(bytes);
    Ok(frame)
}

fn decode_media_read_reply(raw: &[u8]) -> Result<&[u8], Failure> {
    match raw.split_first() {
        Some((0x00, bytes)) => Ok(bytes),
        Some((0x01, err_bytes)) => {
            let failure: Failure = serde_json::from_slice(err_bytes)?;
            Err(failure)
        }
        Some((tag, _)) => Err(Failure::other(format!(
            "unexpected media read frame tag 0x{tag:02x}"
        ))),
        None => Err(Failure::other("empty media read reply")),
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
        assert_eq!(err.status, Some(404));
        assert!(decode_media_read_reply(&[]).is_err());
        assert!(decode_media_read_reply(&[0x09]).is_err());
    }
}
