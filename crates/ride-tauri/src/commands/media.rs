use std::path::PathBuf;

use ride_kernel::{KernelRuntime, MODULE_RPC_CHANNEL, ModuleAddress};
use serde_json::{Value, json};
use tauri::State;
use tauri::http::StatusCode;

use crate::error::Failure;
use crate::protocol::media_proxy::MediaProxyInfo;
use crate::protocol::resolve_confined_file;

use super::HostState;

const MEDIA_SERVE_CAPABILITY: &str = "media:serve";

pub(crate) fn find_media_provider(client: &KernelRuntime) -> Result<ModuleAddress, Failure> {
    if let Some(found) = client
        .current_modules()
        .into_iter()
        .find(|m| m.capabilities.iter().any(|c| c == MEDIA_SERVE_CAPABILITY))
    {
        return Ok(ModuleAddress::new(found.id));
    }
    Err(Failure {
        code: "not_found".into(),
        message: "no active module provides media:serve capability".into(),
        status: Some(404),
        detail: None,
    })
}

pub(crate) async fn resolve_media_file(
    client: &KernelRuntime,
    scope: &str,
    rel: &str,
) -> Result<PathBuf, Failure> {
    let provider = find_media_provider(client)?;
    resolve_media_file_for_provider(client, &provider, scope, rel).await
}

async fn resolve_media_file_for_provider(
    client: &KernelRuntime,
    provider: &ModuleAddress,
    scope: &str,
    rel: &str,
) -> Result<PathBuf, Failure> {
    let reply = client
        .module_rpc(
            &ModuleAddress::host(),
            provider,
            MODULE_RPC_CHANNEL,
            json!({
                "op": "media_path",
                "scope": scope,
                "path": rel,
            }),
        )
        .await?;
    let sandbox_rel = reply
        .get("sandbox_rel")
        .and_then(Value::as_str)
        .ok_or_else(|| Failure::internal("media provider returned invalid path payload"))?;
    let sandbox_root = client.module_sandbox_for(provider.as_str());
    resolve_confined_file(&sandbox_root, sandbox_rel).map_err(|status| Failure {
        code: if status == StatusCode::FORBIDDEN {
            "forbidden"
        } else {
            "not_found"
        }
        .into(),
        message: "media path denied or missing".into(),
        status: Some(status.as_u16()),
        detail: None,
    })
}

#[tauri::command]
pub fn media_stream_info(state: State<'_, HostState>) -> Option<MediaProxyInfo> {
    state.media_proxy_info()
}
