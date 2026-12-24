use ride_kernel::auth::{
    CentralEntry, CentralPrefsSnapshot, forget_central, list_centrals, load_central_prefs,
    remember_central, set_current_central, stored_token,
};
use ride_kernel::{login, probe};
use tauri::State;

use crate::error::Failure;

use super::boot::connect_peer;
use super::{BootStatus, HostState};

fn io_failure(err: std::io::Error) -> Failure {
    Failure {
        code: "pref_io".into(),
        message: err.to_string(),
        detail: None,
    }
}

#[tauri::command]
pub fn centrals_load(state: State<'_, HostState>) -> Result<CentralPrefsSnapshot, Failure> {
    load_central_prefs(state.paths().root()).map_err(io_failure)
}

#[tauri::command]
pub async fn central_switch(
    state: State<'_, HostState>,
    url: String,
    secret: Option<String>,
) -> Result<BootStatus, Failure> {
    let root = state.paths().root();
    let clean = url.trim().to_string();
    if clean.is_empty() {
        let status = connect_peer(&state, None, None).await?;
        set_current_central(root, "").map_err(io_failure)?;
        return Ok(status);
    }

    let normalized = ride_kernel::central_url(&clean).map_err(Failure::invalid)?;
    let token = match secret.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(secret) => Some(login(&normalized, secret).await?),
        None => stored_token(root, &normalized),
    };

    if !ride_kernel::is_loopback(&normalized) || token.is_some() {
        probe(&normalized, token.as_deref()).await?;
    }

    let status = connect_peer(&state, Some(normalized.clone()), token.clone()).await?;
    remember_central(root, &normalized, token.as_deref()).map_err(io_failure)?;
    set_current_central(root, &normalized).map_err(io_failure)?;
    Ok(status)
}

#[tauri::command]
pub fn central_reconnect(state: State<'_, HostState>) -> Result<(), Failure> {
    state.peer()?.reconnect();
    Ok(())
}

#[tauri::command]
pub fn central_forget(
    state: State<'_, HostState>,
    url: String,
) -> Result<Vec<CentralEntry>, Failure> {
    let root = state.paths().root();
    forget_central(root, &url).map_err(io_failure)?;
    Ok(list_centrals(root))
}
