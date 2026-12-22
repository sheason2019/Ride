use std::collections::BTreeMap;
use std::sync::Arc;

use ride_kernel::auth::{client_connect_id, load_daemon_prefs};
use ride_kernel::{
    CanonicalId, KernelConfig, KernelRuntime, SharedStateMap, authorize_state_patch,
};
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::{Channel, Response};
use tauri::{State, WebviewWindow};
use tokio::sync::watch;

use crate::error::Failure;
use crate::events::spawn_host_event_stream;
use crate::ext_host::{TauriHostExtension, TauriRouteRegistry};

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
        && let Some(cid) = KernelRuntime::embedded_orchestrator().map(|o| o.connect_id())
    {
        cid
    } else {
        client_connect_id(state.paths().root())
    };
    let registry = Arc::new(TauriRouteRegistry::new());
    let ext = Arc::new(TauriHostExtension::new(Arc::clone(&registry)));
    let mut cfg = KernelConfig::peer(base)
        .with_paths(state.paths().clone())
        .with_shared_state(Arc::clone(state.shared_state()))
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

fn daemon_target(state: &HostState) -> Result<(Option<String>, Option<String>), Failure> {
    let prefs = load_daemon_prefs(state.paths().root()).map_err(|err| Failure {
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
        return state.boot_status_snapshot();
    }
    let _guard = state.lock_boot().await;
    if state.is_boot_attempted() {
        return state.boot_status_snapshot();
    }
    let outcome = match daemon_target(state) {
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
    let (url, token) = daemon_target(&state)?;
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
    let handles = spawn_host_event_stream(
        client,
        registry,
        Arc::clone(state.shared_state()),
        on_event,
        stop_rx,
    );
    state.set_event_stream(stop_tx, handles);
    Ok(())
}

#[tauri::command]
pub fn state_load(state: State<'_, HostState>) -> SharedStateMap {
    state.shared_state().snapshot()
}

const SHELL_STATE_CAPS: &[&str] = &[
    "state:theme",
    "state:locale",
    "state:glass_tier",
    "state:ride-std.active-agent",
];

#[tauri::command]
pub async fn state_patch(
    state: State<'_, HostState>,
    patch: BTreeMap<String, Value>,
    caller: Option<String>,
) -> Result<SharedStateMap, Failure> {
    match caller.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("shell") => {
            let shell_caps: Vec<String> =
                SHELL_STATE_CAPS.iter().map(|s| (*s).to_string()).collect();
            authorize_state_patch(Some(&shell_caps), "shell/ui", &patch).map_err(Failure::from)?;
        }
        Some(raw_caller) if raw_caller.starts_with("shell/") => {
            let shell_caps: Vec<String> =
                SHELL_STATE_CAPS.iter().map(|s| (*s).to_string()).collect();
            authorize_state_patch(Some(&shell_caps), raw_caller, &patch).map_err(Failure::from)?;
        }
        Some(raw_caller) if raw_caller == "host" || raw_caller.starts_with("host/") => {
            return Err(Failure::from(ride_kernel::KernelError::Forbidden(
                "webview callers cannot impersonate kernel host principal".into(),
            )));
        }
        Some(raw_caller) => {
            CanonicalId::parse(raw_caller).map_err(Failure::invalid)?;
            let client = state.client()?;
            let modules = client.current_modules();
            let caps = modules
                .iter()
                .find(|m| m.id == raw_caller)
                .map(|m| m.capabilities.as_slice());
            authorize_state_patch(caps, raw_caller, &patch).map_err(Failure::from)?;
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
