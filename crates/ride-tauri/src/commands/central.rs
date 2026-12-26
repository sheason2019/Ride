use std::collections::BTreeMap;

use ride_kernel::auth::{
    CentralEntry, CentralPrefsSnapshot, forget_central, list_centrals, load_central_prefs,
    remember_central, set_current_central, stored_token,
};
use ride_kernel::{CentralPresence, login, probe};
use tauri::State;
use tauri::ipc::Channel;

use crate::error::Failure;

use super::boot::connect_peer;
use super::{BootStatus, CentralLifecycleNotice, HostState};

fn io_failure(err: std::io::Error) -> Failure {
    Failure {
        code: "pref_io".into(),
        message: err.to_string(),
        detail: None,
    }
}

#[tauri::command]
pub fn centrals_load(state: State<'_, HostState>) -> Result<CentralPrefsSnapshot, Failure> {
    let snapshot = load_central_prefs(state.paths().root()).map_err(io_failure)?;
    state.presence().sync_from_prefs();
    Ok(snapshot)
}

#[tauri::command]
pub async fn subscribe_central_statuses(
    state: State<'_, HostState>,
    on_event: Channel<BTreeMap<String, CentralPresence>>,
) -> Result<(), Failure> {
    state.presence().sync_from_prefs();
    let mut rx = state.presence().subscribe();
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    state.set_presence_stream(stop_tx);
    tauri::async_runtime::spawn(async move {
        loop {
            if *stop_rx.borrow() {
                break;
            }
            let snapshot = rx.borrow_and_update().clone();
            if on_event.send(snapshot).is_err() {
                break;
            }
            tokio::select! {
                _ = stop_rx.changed() => break,
                changed = rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
            }
        }
    });
    Ok(())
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
        state.presence().sync_from_prefs();
        state.notify_central_lifecycle(CentralLifecycleNotice::Switched {
            active_central_key: String::new(),
        });
        return Ok(status);
    }

    let normalized = ride_kernel::normalize_locator(&clean).map_err(Failure::invalid)?;
    let token = match secret.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(secret) => Some(login(&normalized, secret).await?),
        None => stored_token(root, &normalized),
    };

    if !ride_kernel::locator_is_loopback(&normalized) || token.is_some() {
        probe(&normalized, token.as_deref()).await?;
    }

    let status = connect_peer(&state, Some(normalized.clone()), token.clone()).await?;
    remember_central(root, &normalized, token.as_deref()).map_err(io_failure)?;
    set_current_central(root, &normalized).map_err(io_failure)?;
    state.presence().sync_from_prefs();
    state.notify_central_lifecycle(CentralLifecycleNotice::Switched {
        active_central_key: normalized,
    });
    Ok(status)
}

#[tauri::command]
pub fn central_forget(
    state: State<'_, HostState>,
    url: String,
) -> Result<Vec<CentralEntry>, Failure> {
    let root = state.paths().root();
    forget_central(root, &url).map_err(io_failure)?;
    state.presence().sync_from_prefs();
    let forgotten_url =
        ride_kernel::normalize_locator(url.trim()).unwrap_or_else(|_| url.trim().to_string());
    let active_central_key = state.active_central_key()?;
    state.notify_central_lifecycle(CentralLifecycleNotice::Forgotten {
        forgotten_url,
        active_central_key,
    });
    Ok(list_centrals(root))
}
