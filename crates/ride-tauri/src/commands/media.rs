use std::path::{Path, PathBuf};

use ride_client::{Client, MODULE_RPC_CHANNEL, ModuleAddress};
use serde_json::{Value, json};
use tauri::State;
use tauri::http::StatusCode;

use crate::error::Failure;
use crate::protocol::media_proxy::MediaProxyInfo;
use crate::protocol::{is_safe_segment, resolve_confined_file};

use super::HostState;

const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;
const MEDIA_SERVE_CAPABILITY: &str = "media:serve";

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub(crate) fn find_media_provider(client: &Client) -> Result<ModuleAddress, Failure> {
    if let Some(found) = client
        .current_client_modules()
        .into_iter()
        .find(|m| m.capabilities.iter().any(|c| c == MEDIA_SERVE_CAPABILITY))
    {
        return Ok(ModuleAddress::new(found.bundle, found.module));
    }
    if let Some(found) = client.current_ui_modules().into_iter().find(|m| {
        m.ui.capabilities
            .iter()
            .any(|c| c == MEDIA_SERVE_CAPABILITY)
    }) {
        return Ok(ModuleAddress::new(found.bundle, found.module));
    }
    Err(Failure {
        code: "not_found".into(),
        message: "no active module provides media:serve capability".into(),
        status: Some(404),
        detail: None,
    })
}

fn resolve_media_provider(
    client: &Client,
    bundle: Option<&str>,
    module: Option<&str>,
) -> Result<ModuleAddress, Failure> {
    match (
        bundle.map(str::trim).filter(|s| !s.is_empty()),
        module.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(b), Some(m)) => {
            if !is_safe_segment(b) || !is_safe_segment(m) {
                return Err(Failure::invalid("invalid bundle or module scope"));
            }
            Ok(ModuleAddress::new(b, m))
        }
        (None, None) => find_media_provider(client),
        _ => Err(Failure::invalid(
            "bundle and module must both be provided or both omitted",
        )),
    }
}

pub(crate) async fn resolve_media_file(
    client: &Client,
    scope: &str,
    rel: &str,
) -> Result<PathBuf, Failure> {
    let provider = find_media_provider(client)?;
    resolve_media_file_for_provider(client, &provider, scope, rel).await
}

async fn resolve_media_file_for_provider(
    client: &Client,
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
    let sandbox_root = client.module_sandbox_for(&provider.bundle, &provider.module);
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
pub async fn upload_media_bytes(
    state: State<'_, HostState>,
    scope: String,
    bytes: Vec<u8>,
    bundle: Option<String>,
    module: Option<String>,
) -> Result<String, Failure> {
    let client = state.client()?;
    let provider = resolve_media_provider(&client, bundle.as_deref(), module.as_deref())?;
    let reply = client
        .module_rpc(
            &ModuleAddress::host(),
            &provider,
            MODULE_RPC_CHANNEL,
            json!({
                "op": "upload_media_bytes",
                "scope": scope,
                "bytes_base64": encode_base64(&bytes),
            }),
        )
        .await?;
    reply
        .get("handle")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| Failure::internal("media provider did not return handle"))
}

#[tauri::command]
pub async fn upload_media_path(
    state: State<'_, HostState>,
    scope: String,
    path: String,
    bundle: Option<String>,
    module: Option<String>,
) -> Result<String, Failure> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(Failure::invalid("file path is empty"));
    }
    let meta = tokio::fs::metadata(Path::new(trimmed))
        .await
        .map_err(|err| Failure::invalid(format!("cannot read `{trimmed}`: {err}")))?;
    if !meta.is_file() {
        return Err(Failure::invalid(format!(
            "`{trimmed}` is not a regular file"
        )));
    }
    if meta.len() > MAX_UPLOAD_BYTES {
        return Err(Failure::invalid("dropped file exceeds 64 MiB limit"));
    }
    let bytes = tokio::fs::read(trimmed)
        .await
        .map_err(|err| Failure::internal(format!("failed to read `{trimmed}`: {err}")))?;
    upload_media_bytes(state, scope, bytes, bundle, module).await
}

#[tauri::command]
pub fn media_stream_info(state: State<'_, HostState>) -> Option<MediaProxyInfo> {
    state.media_proxy_info()
}

#[tauri::command]
pub async fn media_size(
    state: State<'_, HostState>,
    scope: String,
    path: String,
    bundle: Option<String>,
    module: Option<String>,
) -> Result<Option<(u32, u32)>, Failure> {
    let client = state.client()?;
    let provider = resolve_media_provider(&client, bundle.as_deref(), module.as_deref())?;
    let reply = client
        .module_rpc(
            &ModuleAddress::host(),
            &provider,
            MODULE_RPC_CHANNEL,
            json!({
                "op": "media_size",
                "scope": scope,
                "path": path,
            }),
        )
        .await?;
    serde_json::from_value(reply).map_err(Failure::from)
}

#[tauri::command]
pub async fn media_path(
    state: State<'_, HostState>,
    scope: String,
    path: String,
    bundle: Option<String>,
    module: Option<String>,
) -> Result<String, Failure> {
    let client = state.client()?;
    let provider = resolve_media_provider(&client, bundle.as_deref(), module.as_deref())?;
    let resolved = resolve_media_file_for_provider(&client, &provider, &scope, &path).await?;
    Ok(resolved.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn media_ok(
    state: State<'_, HostState>,
    path: String,
    bundle: Option<String>,
    module: Option<String>,
) -> Result<bool, Failure> {
    let client = state.client()?;
    let provider = resolve_media_provider(&client, bundle.as_deref(), module.as_deref())?;
    let reply = client
        .module_rpc(
            &ModuleAddress::host(),
            &provider,
            MODULE_RPC_CHANNEL,
            json!({
                "op": "media_ok",
                "path": path,
            }),
        )
        .await?;
    Ok(reply.as_bool().unwrap_or(false))
}
