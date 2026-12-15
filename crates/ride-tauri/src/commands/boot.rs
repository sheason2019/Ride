use std::sync::Arc;

use ride_client::Client;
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
pub fn boot_status(state: State<'_, HostState>) -> BootStatus {
    state.boot_status_snapshot()
}

pub async fn connect_client(
    state: &HostState,
    url: Option<String>,
    token: Option<String>,
) -> Result<BootStatus, Failure> {
    let base = match url {
        Some(url) if !url.trim().is_empty() => url.trim().to_string(),
        _ => ride_kernel::Daemon::embedded().await?,
    };
    let registry = Arc::new(TauriRouteRegistry::new());
    let ext = Arc::new(TauriHostExtension::new(Arc::clone(&registry)));
    let client = tokio::task::spawn_blocking(move || match token {
        Some(token) if !token.trim().is_empty() => {
            Client::with_token_and_extensions(base, token, vec![ext])
        }
        _ => Client::connect_with_extensions(Some(base), vec![ext]),
    })
    .await
    .map_err(|err| Failure::internal(err.to_string()))?;

    state.replace_client(client, registry);
    Ok(state.boot_status_snapshot())
}

#[tauri::command]
pub async fn boot_start(
    state: State<'_, HostState>,
    url: Option<String>,
    token: Option<String>,
) -> Result<BootStatus, Failure> {
    connect_client(&state, url, token).await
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
pub fn declare_machine(identifier: String) {
    ride_kernel::declare_machine(identifier);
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
