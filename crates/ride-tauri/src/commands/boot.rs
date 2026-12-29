use std::collections::BTreeMap;
use std::sync::Arc;

use ride_kernel::auth::{load_central_prefs, peer_connect_id};
use ride_kernel::{KernelConfig, KernelRuntime, SharedStateMap};
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::{State, WebviewWindow};
use tokio::sync::watch;

use crate::error::Failure;
use crate::events::spawn_host_event_stream;

use super::{BootStatus, HostState};

#[derive(Debug, Clone, Serialize)]
pub struct SystemInsets {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
    pub ime: f64,
}

#[tauri::command]
pub async fn boot_status(state: State<'_, HostState>) -> Result<BootStatus, Failure> {
    Ok(ensure_booted(&state).await)
}

async fn resolve_target(
    url: Option<String>,
    token: Option<String>,
) -> Result<(String, Option<String>), Failure> {
    let base = match url {
        Some(url) if !url.trim().is_empty() => url.trim().to_string(),
        _ => KernelRuntime::ensure_embedded().await?,
    };
    let clean_token = token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    Ok((base, clean_token))
}

async fn connect_peer_locked(
    state: &HostState,
    url: Option<String>,
    token: Option<String>,
) -> Result<BootStatus, Failure> {
    let (base, clean_token) = resolve_target(url, token).await?;
    state.shutdown_peer();
    let connect_id = if ride_kernel::locator_is_loopback(&base)
        && let Some(cid) = KernelRuntime::embedded_orchestrator().map(|o| o.connect_id())
    {
        cid
    } else {
        peer_connect_id(state.paths().root())
    };
    let mut cfg = KernelConfig::peer(base)
        .with_paths(state.paths().clone())
        .with_shared_state(Arc::clone(state.shared_state()))
        .with_connect_id(connect_id)
        .with_shell_name("tauri");
    if let Some(app_handle) = state.app_handle() {
        cfg = cfg.with_shell_stats_hook(Arc::new(move || {
            let app = app_handle.clone();
            Box::pin(async move { crate::shell_stats::collect_webview_shell_stats(&app).await })
        }));
    }
    if let Some(ref token) = clean_token {
        cfg = cfg.with_token(token);
    }
    let peer = KernelRuntime::start(cfg).await?;

    state.replace_peer(peer);
    Ok(state.boot_status().await)
}

pub async fn connect_peer(
    state: &HostState,
    url: Option<String>,
    token: Option<String>,
) -> Result<BootStatus, Failure> {
    let _guard = state.lock_boot().await;
    connect_peer_locked(state, url, token).await
}

fn central_target(state: &HostState) -> Result<(Option<String>, Option<String>), Failure> {
    let prefs = load_central_prefs(state.paths().root()).map_err(|err| Failure {
        code: "pref_io".into(),
        message: err.to_string(),
        detail: None,
    })?;
    let url = (!prefs.current.trim().is_empty()).then_some(prefs.current);
    let token = (!prefs.token.trim().is_empty()).then_some(prefs.token);
    Ok((url, token))
}

pub async fn ensure_booted(state: &HostState) -> BootStatus {
    if state.is_boot_attempted() {
        return state.boot_status().await;
    }
    let _guard = state.lock_boot().await;
    if state.is_boot_attempted() {
        return state.boot_status().await;
    }
    let outcome = match central_target(state) {
        Ok((url, token)) => connect_peer_locked(state, url, token).await,
        Err(err) => Err(err),
    };
    match outcome {
        Ok(status) => status,
        Err(err) => {
            state.record_boot_failure(err);
            state.boot_status_snapshot()
        }
    }
}

pub async fn boot_retry_inner(state: &HostState) -> Result<BootStatus, Failure> {
    let _guard = state.lock_boot().await;
    if state.optional_peer().is_some() {
        return Ok(state.boot_status().await);
    }
    let (url, token) = central_target(state)?;
    match connect_peer_locked(state, url, token).await {
        Ok(status) => Ok(status),
        Err(err) => {
            state.record_boot_failure(err.clone());
            Err(err)
        }
    }
}

#[tauri::command]
pub async fn boot_retry(state: State<'_, HostState>) -> Result<BootStatus, Failure> {
    boot_retry_inner(&state).await
}

#[tauri::command]
pub async fn subscribe_host_events(
    state: State<'_, HostState>,
    on_event: Channel<Value>,
) -> Result<(), Failure> {
    let peer = state.peer()?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let handles =
        spawn_host_event_stream(peer, Arc::clone(state.shared_state()), on_event, stop_rx);
    state.set_event_stream(stop_tx, handles);
    Ok(())
}

#[tauri::command]
pub fn state_load(state: State<'_, HostState>) -> SharedStateMap {
    state.shared_state().snapshot()
}

const SHELL_STATE_KEYS: &[&str] = &["theme", "locale", "glass_tier", "update_channel"];

pub async fn patch_shell_state(
    state: &HostState,
    patch: BTreeMap<String, Value>,
) -> Result<SharedStateMap, Failure> {
    for key in patch.keys() {
        if !SHELL_STATE_KEYS.contains(&key.as_str()) {
            return Err(Failure::from(ride_kernel::KernelError::Forbidden(format!(
                "shell/ui is not permitted to patch state key `{key}`"
            ))));
        }
    }
    let updated = state
        .shared_state()
        .patch(patch)
        .await
        .map_err(Failure::from)?;
    Ok(updated.state)
}

#[tauri::command]
pub async fn state_patch(
    app: tauri::AppHandle,
    state: State<'_, HostState>,
    patch: BTreeMap<String, Value>,
) -> Result<SharedStateMap, Failure> {
    let locale_patched = patch.contains_key("locale");
    let updated = patch_shell_state(&state, patch).await?;
    #[cfg(desktop)]
    if locale_patched {
        let locale = updated.get("locale").and_then(Value::as_str);
        crate::tray::update_tray_locale(&app, locale);
    }
    #[cfg(not(desktop))]
    let _ = (&app, locale_patched);
    Ok(updated)
}

#[tauri::command]
pub fn window_action(window: WebviewWindow, action: String) -> Result<bool, Failure> {
    #[cfg(desktop)]
    {
        match action.as_str() {
            "minimize" => {
                window.minimize()?;
                Ok(true)
            }
            "toggle_maximize" => {
                let maximized = window.is_maximized()?;
                if maximized {
                    window.unmaximize()?;
                } else {
                    window.maximize()?;
                }
                Ok(!maximized)
            }
            "close" => {
                window.close()?;
                Ok(true)
            }
            "toggle_fullscreen" => {
                let next = !window.is_fullscreen()?;
                window.set_fullscreen(next)?;
                Ok(next)
            }
            "is_fullscreen" => Ok(window.is_fullscreen()?),
            "is_maximized" => Ok(window.is_maximized()?),
            "reveal_traffic_lights" => {
                #[cfg(target_os = "macos")]
                {
                    let win = window.clone();
                    window.run_on_main_thread(move || {
                        crate::vibrancy::fade_in_traffic_lights(&win);
                    })?;
                    Ok(true)
                }
                #[cfg(not(target_os = "macos"))]
                {
                    Ok(false)
                }
            }
            "unmask_traffic_lights" => {
                #[cfg(target_os = "macos")]
                {
                    let win = window.clone();
                    window.run_on_main_thread(move || {
                        crate::vibrancy::restore_traffic_lights_immediately(&win);
                    })?;
                    Ok(true)
                }
                #[cfg(not(target_os = "macos"))]
                {
                    Ok(false)
                }
            }
            other => Err(Failure::invalid(format!("unknown window action `{other}`"))),
        }
    }
    #[cfg(not(desktop))]
    {
        let _ = window;
        match action.as_str() {
            "minimize"
            | "toggle_maximize"
            | "close"
            | "toggle_fullscreen"
            | "is_fullscreen"
            | "is_maximized"
            | "reveal_traffic_lights"
            | "unmask_traffic_lights" => Ok(false),
            other => Err(Failure::invalid(format!("unknown window action `{other}`"))),
        }
    }
}

#[tauri::command]
pub fn window_set_theme(window: WebviewWindow, theme: String) -> Result<(), Failure> {
    #[cfg(desktop)]
    {
        crate::vibrancy::apply_window_theme(&window, Some(&theme))?;
    }
    #[cfg(not(desktop))]
    {
        let _ = (&window, &theme);
    }
    Ok(())
}

#[tauri::command]
pub fn get_system_insets() -> SystemInsets {
    SystemInsets {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
        ime: 0.0,
    }
}
