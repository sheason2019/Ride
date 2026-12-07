use serde_json::{Value, json};
use tauri::State;

use crate::error::Failure;
use crate::events::model_json;

use super::HostState;

#[tauri::command]
pub async fn meta(state: State<'_, HostState>) -> Result<Value, Failure> {
    let client = state.client()?;
    let meta = tokio::task::spawn_blocking(move || client.meta())
        .await
        .map_err(|err| Failure::internal(err.to_string()))?;
    Ok(json!({
        "efforts": meta.efforts,
        "api_types": meta.api_types,
        "default_api_type": meta.default_api_type,
    }))
}

#[tauri::command]
pub async fn get_config(state: State<'_, HostState>) -> Result<Value, Failure> {
    let raw = state.client()?.get_config().await?;
    Ok(serde_json::from_str(&raw)?)
}

#[tauri::command]
pub async fn save_config(state: State<'_, HostState>, patch: Value) -> Result<Vec<Value>, Failure> {
    let models = state.client()?.save_config(&patch.to_string()).await?;
    Ok(models.iter().map(model_json).collect())
}

#[tauri::command]
pub async fn reload_config(state: State<'_, HostState>) -> Result<Value, Failure> {
    let outcome = state.client()?.reload_config().await?;
    let models: Vec<Value> = outcome.models.iter().map(model_json).collect();
    Ok(json!({
        "models": models,
        "summary": outcome.summary,
    }))
}

#[tauri::command]
pub async fn config_issues(state: State<'_, HostState>, raw: String) -> Result<Value, Failure> {
    let client = state.client()?;
    let issues_json = tokio::task::spawn_blocking(move || client.config_issues(&raw))
        .await
        .map_err(|err| Failure::internal(err.to_string()))??;
    Ok(serde_json::from_str(&issues_json)?)
}

#[tauri::command]
pub async fn export_settings(state: State<'_, HostState>) -> Result<String, Failure> {
    state
        .client()?
        .export_settings()
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn import_settings(
    state: State<'_, HostState>,
    raw: String,
) -> Result<Vec<Value>, Failure> {
    let models = state.client()?.import_settings(&raw).await?;
    Ok(models.iter().map(model_json).collect())
}
