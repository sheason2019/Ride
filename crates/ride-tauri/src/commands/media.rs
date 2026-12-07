use std::path::Path;

use tauri::State;

use crate::error::Failure;
use crate::protocol::media_proxy::MediaProxyInfo;

use super::HostState;

const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;

#[tauri::command]
pub async fn upload_media_bytes(
    state: State<'_, HostState>,
    scope: String,
    bytes: Vec<u8>,
) -> Result<String, Failure> {
    state
        .client()?
        .upload_media_bytes(&scope, bytes)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn upload_media_path(
    state: State<'_, HostState>,
    scope: String,
    path: String,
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
    state
        .client()?
        .upload_media_bytes(&scope, bytes)
        .await
        .map_err(Failure::from)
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
) -> Result<Option<(u32, u32)>, Failure> {
    let client = state.client()?;
    tokio::task::spawn_blocking(move || client.media_size(&scope, &path))
        .await
        .map_err(|err| Failure::internal(err.to_string()))
}

#[tauri::command]
pub async fn media_path(
    state: State<'_, HostState>,
    scope: String,
    path: String,
) -> Result<String, Failure> {
    let resolved = state.client()?.media_path(&scope, &path).await?;
    Ok(resolved.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn media_ok(state: State<'_, HostState>, path: String) -> Result<bool, Failure> {
    let client = state.client()?;
    tokio::task::spawn_blocking(move || client.media_ok(&path))
        .await
        .map_err(|err| Failure::internal(err.to_string()))
}
