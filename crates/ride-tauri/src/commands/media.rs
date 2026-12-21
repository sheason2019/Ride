use std::path::PathBuf;

use ride_kernel::{KernelRuntime, ModuleAddress};
use serde_json::{Value, json};
use tauri::http::StatusCode;
use tauri::{Manager, State};

use crate::error::Failure;
use crate::protocol::resolve_confined_file;

use super::HostState;

const CLIENT_INTERFACE: &str = "ghcr.io/sheason2019/ride-api/client";
const CLIENT_RPC_CHANNEL: &str = "ghcr.io/sheason2019/ride-api/client#rpc";

pub(crate) fn find_media_provider(client: &KernelRuntime) -> Result<ModuleAddress, Failure> {
    if let Some(found) = client.current_modules().into_iter().find(|m| {
        m.provides
            .iter()
            .any(|p| p == CLIENT_INTERFACE || p.split('@').next() == Some(CLIENT_INTERFACE))
    }) {
        return Ok(ModuleAddress::new(found.id));
    }
    Err(Failure {
        code: "not_found".into(),
        message: format!("no active module provides `{CLIENT_INTERFACE}`"),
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
            CLIENT_RPC_CHANNEL,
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
pub async fn media_resolve_path(
    app: tauri::AppHandle,
    state: State<'_, HostState>,
    scope: String,
    path: String,
) -> Result<String, Failure> {
    let clean_rel = path
        .strip_prefix("asset:")
        .unwrap_or(&path)
        .trim_start_matches('/');
    let client = state.client()?;
    let resolved = resolve_media_file(&client, &scope, clean_rel).await?;
    app.asset_protocol_scope()
        .allow_file(&resolved)
        .map_err(|err| Failure::internal(err.to_string()))?;
    Ok(resolved.to_string_lossy().into_owned())
}
