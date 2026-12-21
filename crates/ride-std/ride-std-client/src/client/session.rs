//! Direct bus-backed unary RPC (`Session`).

use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use super::ApiError;
use crate::ride::kernel::bus::{self, RequestNode, RequestOptions};
use crate::ride::std_agent::api::{ApiReply, ApiRequest, ApiResponse};

pub(crate) const AGENT_API_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/agent#api";
const RPC_TIMEOUT_MS: u64 = 60_000;

#[derive(Debug, Clone)]
pub struct Session {
    base_url: String,
}

impl Session {
    pub(crate) fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
        }
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    pub(crate) async fn request_center_raw(
        &self,
        channel: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, ApiError> {
        bus::request(
            channel.to_string(),
            payload,
            RequestOptions {
                node: RequestNode::Center,
                allow_draining: false,
                target: None,
                timeout_ms: Some(RPC_TIMEOUT_MS),
            },
        )
        .await
        .map_err(ApiError::from_bus_error)
    }

    pub(crate) async fn request_center_json<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        channel: &str,
        req: &Req,
    ) -> Result<Resp, ApiError> {
        let payload = serde_json::to_vec(req)?;
        let bytes = self.request_center_raw(channel, payload).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub(crate) async fn agent_call(&self, request: ApiRequest) -> Result<ApiReply, ApiError> {
        let payload = serde_json::to_vec(&request)?;
        let bytes = self.request_center_raw(AGENT_API_CHANNEL, payload).await?;
        match serde_json::from_slice::<ApiResponse>(&bytes)? {
            ApiResponse::Ok(reply) => Ok(reply),
            ApiResponse::Err(failure) => Err(ApiError::from(failure)),
        }
    }

    pub(crate) fn write_file(dest: &std::path::Path, bytes: &[u8]) -> Result<(), ApiError> {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|err| io_error(parent, err))?;
        }
        let temp = dest.with_extension(format!("tmp-{}", Uuid::new_v4()));
        std::fs::write(&temp, bytes).map_err(|err| io_error(&temp, err))?;
        std::fs::rename(&temp, dest).map_err(|err| io_error(dest, err))
    }
}

fn io_error(path: &std::path::Path, err: std::io::Error) -> ApiError {
    ApiError::Other(format!("{}: {err}", path.display()))
}
