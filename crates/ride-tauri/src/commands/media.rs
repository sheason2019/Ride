use tauri::State;

use crate::error::Failure;

use super::HostState;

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
