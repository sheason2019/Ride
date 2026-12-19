use std::sync::Arc;

use ride_kernel::{KernelConfig, KernelRuntime};
use serde::Serialize;
use tauri::ipc::{Channel, Response};
use tauri::{State, WebviewWindow};
use tokio::sync::watch;

use crate::error::Failure;
use crate::events::spawn_host_event_stream;
use crate::ext_host::{TauriHostExtension, TauriRouteRegistry};
use crate::prefs::{self, PrefsSnapshot};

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

async fn connect_client_locked(
    state: &HostState,
    url: Option<String>,
    token: Option<String>,
) -> Result<BootStatus, Failure> {
    let (base, clean_token) = resolve_target(url, token).await?;
    state.shutdown_client();
    let connect_id = if ride_kernel::is_loopback(&base)
        && let Some(cid) = KernelRuntime::embedded_orchestrator()
            .and_then(|o| o.connections())
            .map(|c| c.connect_id().to_string())
    {
        cid
    } else {
        prefs::gui_connect_id()
    };
    let registry = Arc::new(TauriRouteRegistry::new());
    let ext = Arc::new(TauriHostExtension::new(Arc::clone(&registry)));
    let mut cfg = KernelConfig::peer(base)
        .with_connect_id(connect_id)
        .with_extensions(vec![ext]);
    if let Some(ref token) = clean_token {
        cfg = cfg.with_token(token);
    }
    let client = KernelRuntime::start(cfg).await?;

    state.replace_client(client, registry);
    Ok(state.boot_status_snapshot())
}

pub async fn connect_client(
    state: &HostState,
    url: Option<String>,
    token: Option<String>,
) -> Result<BootStatus, Failure> {
    let _guard = state.lock_boot().await;
    connect_client_locked(state, url, token).await
}

fn prefs_target() -> Result<(Option<String>, Option<String>), Failure> {
    let prefs = prefs::load_prefs()?;
    let url = (!prefs.current.trim().is_empty()).then_some(prefs.current);
    let token = (!prefs.token.trim().is_empty()).then_some(prefs.token);
    Ok((url, token))
}

pub async fn ensure_booted(state: &HostState) -> BootStatus {
    if state.is_boot_attempted() {
        return state.boot_status_snapshot();
    }
    let _guard = state.lock_boot().await;
    if state.is_boot_attempted() {
        return state.boot_status_snapshot();
    }
    let outcome = match prefs_target() {
        Ok((url, token)) => connect_client_locked(state, url, token).await,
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

#[tauri::command]
pub async fn boot_retry(state: State<'_, HostState>) -> Result<BootStatus, Failure> {
    let _guard = state.lock_boot().await;
    if state.optional_client().is_some() {
        return Ok(state.boot_status_snapshot());
    }
    let (url, token) = prefs_target()?;
    match connect_client_locked(&state, url, token).await {
        Ok(status) => Ok(status),
        Err(err) => {
            state.record_boot_failure(err.clone());
            Err(err)
        }
    }
}

#[tauri::command]
pub async fn subscribe_host_events(
    state: State<'_, HostState>,
    on_event: Channel<Response>,
) -> Result<(), Failure> {
    let client = state.client()?;
    let registry = state
        .tauri_registry()
        .unwrap_or_else(|| Arc::new(TauriRouteRegistry::new()));
    let (stop_tx, stop_rx) = watch::channel(false);
    let handles = spawn_host_event_stream(client, registry, on_event, stop_rx);
    state.set_event_stream(stop_tx, handles);
    Ok(())
}

#[tauri::command]
pub fn prefs_load() -> Result<PrefsSnapshot, Failure> {
    prefs::load_prefs()
}

#[tauri::command]
pub fn prefs_save(name: String, value: String) -> Result<(), Failure> {
    prefs::save_pref(&name, &value)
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
            other => Err(Failure::invalid(format!("unknown window action `{other}`"))),
        }
    }
    #[cfg(not(desktop))]
    {
        let _ = window;
        match action.as_str() {
            "minimize" | "toggle_maximize" | "close" | "toggle_fullscreen" | "is_fullscreen" => {
                Ok(false)
            }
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
