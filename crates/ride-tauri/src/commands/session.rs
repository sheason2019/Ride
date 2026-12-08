use std::path::PathBuf;

use futures::StreamExt;
use ride_std_client_adapter::view::{MessageDraft, PromptView};
use serde_json::Value;
use tauri::State;
use tauri::ipc::{Channel, Response};
use tokio::sync::watch;

use crate::error::Failure;
use crate::events::{agent_json, live_state_json, spawn_host_event_stream};

use super::HostState;

#[tauri::command]
pub fn subscribe_host_events(
    state: State<'_, HostState>,
    on_event: Channel<Response>,
) -> Result<(), Failure> {
    let client = state.client()?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let handles = spawn_host_event_stream(client, on_event, stop_rx);
    state.set_event_stream(stop_tx, handles);
    Ok(())
}

#[tauri::command]
pub async fn select(state: State<'_, HostState>, agent_id: String) -> Result<(), Failure> {
    let client = state.client()?;
    state.set_selected(Some(agent_id.clone()), false);
    tokio::task::spawn_blocking(move || client.select(&agent_id))
        .await
        .map_err(|err| Failure::internal(err.to_string()))
}

#[tauri::command]
pub async fn unselect(state: State<'_, HostState>) -> Result<(), Failure> {
    let client = state.client()?;
    state.set_selected(None, false);
    tokio::task::spawn_blocking(move || client.unselect())
        .await
        .map_err(|err| Failure::internal(err.to_string()))
}

#[tauri::command]
pub fn selected(state: State<'_, HostState>) -> Option<String> {
    state.selected_id()
}

#[tauri::command]
pub async fn open_sub_agent(
    state: State<'_, HostState>,
    agent_id: String,
) -> Result<Value, Failure> {
    let client = state.client()?;
    let agent = client.get_agent(&agent_id).await?;
    if agent.parent_id.is_none() {
        return Err(Failure::invalid("this agent is not a sub-agent"));
    }
    state.set_selected(Some(agent_id.clone()), true);
    tokio::task::spawn_blocking(move || client.select(&agent_id))
        .await
        .map_err(|err| Failure::internal(err.to_string()))?;
    Ok(agent_json(&agent))
}

#[tauri::command]
pub fn row_count(state: State<'_, HostState>) -> Result<u64, Failure> {
    let client = state.client()?;
    let conversation = client.conversation();
    let held = conversation.borrow();
    Ok(held
        .as_ref()
        .map(|snapshot| snapshot.row_count)
        .unwrap_or(0))
}

#[tauri::command]
pub async fn prompt_at(
    state: State<'_, HostState>,
    agent_id: String,
    index: u64,
) -> Result<Option<PromptView>, Failure> {
    let client = state.client()?;
    tokio::task::spawn_blocking(move || client.prompt_at(&agent_id, index as usize))
        .await
        .map_err(|err| Failure::internal(err.to_string()))
}

#[tauri::command]
pub fn watch_row(
    state: State<'_, HostState>,
    agent_id: String,
    index: u64,
    on_tick: Channel<()>,
) -> Result<(), Failure> {
    let client = state.client()?;
    tauri::async_runtime::spawn(async move {
        let mut ticks = client.watch_row(&agent_id, index as usize);
        while ticks.next().await.is_some() {
            if on_tick.send(()).is_err() {
                break;
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub fn live_state(state: State<'_, HostState>) -> Result<Value, Failure> {
    let client = state.client()?;
    let conversation = client.conversation();
    let held = conversation.borrow();
    Ok(live_state_json(held.as_ref()))
}

#[tauri::command]
pub async fn send_chat(
    state: State<'_, HostState>,
    agent_id: String,
    text: String,
    media_handles: Vec<String>,
) -> Result<(), Failure> {
    let client = state.client()?;
    let media: Vec<PathBuf> = media_handles.into_iter().map(PathBuf::from).collect();
    client
        .send_chat(&agent_id, &text, &media)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn interrupt(state: State<'_, HostState>) -> Result<(), Failure> {
    let client = state.client()?;
    let id = state.require_selected()?;
    client.interrupt(&id).await.map_err(Failure::from)
}

#[tauri::command]
pub async fn compact(state: State<'_, HostState>) -> Result<(), Failure> {
    let client = state.client()?;
    let id = state.require_selected()?;
    client.compact(&id).await.map_err(Failure::from)
}

#[tauri::command]
pub async fn withdraw(state: State<'_, HostState>) -> Result<Option<MessageDraft>, Failure> {
    let client = state.client()?;
    let id = state.require_selected()?;
    client.withdraw(&id).await.map_err(Failure::from)
}

#[tauri::command]
pub async fn run_slash(
    state: State<'_, HostState>,
    agent_id: String,
    line: String,
) -> Result<(), Failure> {
    state
        .client()?
        .run_slash(&agent_id, &line)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn resolve_slash(
    state: State<'_, HostState>,
    line: String,
    selected: u32,
) -> Result<Option<String>, Failure> {
    let client = state.client()?;
    tokio::task::spawn_blocking(move || {
        client
            .resolve_slash(&line, selected as usize)
            .map(|(raw, _)| raw)
    })
    .await
    .map_err(|err| Failure::internal(err.to_string()))
}

#[tauri::command]
pub async fn start_agent(
    state: State<'_, HostState>,
    name: String,
    model: Option<String>,
    effort: Option<String>,
    text: String,
    media_handles: Vec<String>,
) -> Result<Value, Failure> {
    let client = state.client()?;
    let media: Vec<PathBuf> = media_handles.into_iter().map(PathBuf::from).collect();
    let agent = client
        .start_agent(&name, model.as_deref(), effort.as_deref(), &text, &media)
        .await?;
    Ok(agent_json(&agent))
}

#[tauri::command]
pub async fn create_agent(
    state: State<'_, HostState>,
    name: String,
    model: Option<String>,
    effort: Option<String>,
) -> Result<Value, Failure> {
    let client = state.client()?;
    let agent = client
        .create_agent(&name, model.as_deref(), effort.as_deref())
        .await?;
    Ok(agent_json(&agent))
}

#[tauri::command]
pub async fn get_agent(state: State<'_, HostState>, id: String) -> Result<Value, Failure> {
    let agent = state.client()?.get_agent(&id).await?;
    Ok(agent_json(&agent))
}

#[tauri::command]
pub async fn delete_agent(state: State<'_, HostState>, id: String) -> Result<Vec<String>, Failure> {
    state
        .client()?
        .delete_agent(&id)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn set_model(state: State<'_, HostState>, model: String) -> Result<(), Failure> {
    let client = state.client()?;
    let id = state.require_selected()?;
    client.set_model(&id, &model).await.map_err(Failure::from)
}

#[tauri::command]
pub async fn set_effort(
    state: State<'_, HostState>,
    effort: Option<String>,
) -> Result<(), Failure> {
    let client = state.client()?;
    let id = state.require_selected()?;
    client
        .set_effort(&id, effort.as_deref())
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn export_agent(state: State<'_, HostState>, id: String) -> Result<Vec<u8>, Failure> {
    state
        .client()?
        .export_agent(&id)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn import_bundle(state: State<'_, HostState>, bytes: Vec<u8>) -> Result<String, Failure> {
    state
        .client()?
        .import_bundle(bytes)
        .await
        .map_err(Failure::from)
}
