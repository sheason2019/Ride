use ride_kernel::auth::{
    DaemonEntry, DaemonPrefsSnapshot, forget_daemon, list_daemons, load_daemon_prefs,
    remember_daemon, set_current_daemon, stored_token,
};
use ride_kernel::{login, probe};
use tauri::State;

use crate::error::Failure;

use super::boot::connect_client;
use super::{BootStatus, HostState};

fn io_failure(err: std::io::Error) -> Failure {
    Failure {
        code: "pref_io".into(),
        message: err.to_string(),
        detail: None,
    }
}

#[tauri::command]
pub fn daemons_load(state: State<'_, HostState>) -> Result<DaemonPrefsSnapshot, Failure> {
    load_daemon_prefs(state.paths().root()).map_err(io_failure)
}

#[tauri::command]
pub async fn daemon_switch(
    state: State<'_, HostState>,
    url: String,
    secret: Option<String>,
) -> Result<BootStatus, Failure> {
    let root = state.paths().root();
    let clean = url.trim().to_string();
    if clean.is_empty() {
        let status = connect_client(&state, None, None).await?;
        set_current_daemon(root, "").map_err(io_failure)?;
        return Ok(status);
    }

    let normalized = ride_kernel::daemon_url(&clean).map_err(Failure::invalid)?;
    let token = match secret.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(secret) => Some(login(&normalized, secret).await?),
        None => stored_token(root, &normalized),
    };

    if !ride_kernel::is_loopback(&normalized) || token.is_some() {
        probe(&normalized, token.as_deref()).await?;
    }

    let status = connect_client(&state, Some(normalized.clone()), token.clone()).await?;
    remember_daemon(root, &normalized, token.as_deref()).map_err(io_failure)?;
    set_current_daemon(root, &normalized).map_err(io_failure)?;
    Ok(status)
}

#[tauri::command]
pub fn daemon_reconnect(state: State<'_, HostState>) -> Result<(), Failure> {
    state.client()?.reconnect();
    Ok(())
}

#[tauri::command]
pub fn daemon_forget(
    state: State<'_, HostState>,
    url: String,
) -> Result<Vec<DaemonEntry>, Failure> {
    let root = state.paths().root();
    forget_daemon(root, &url).map_err(io_failure)?;
    Ok(list_daemons(root))
}
