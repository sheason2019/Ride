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
        status: None,
        detail: None,
    }
}

#[tauri::command]
pub fn daemons_load(state: State<'_, HostState>) -> Result<DaemonPrefsSnapshot, Failure> {
    load_daemon_prefs(state.paths().root()).map_err(io_failure)
}

#[tauri::command]
pub fn daemon_list(state: State<'_, HostState>) -> Result<Vec<DaemonEntry>, Failure> {
    Ok(list_daemons(state.paths().root()))
}

#[tauri::command]
pub async fn daemon_probe(url: String, token: Option<String>) -> Result<(), Failure> {
    probe(&url, token.as_deref())
        .await
        .map(|_| ())
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn daemon_login(url: String, secret: String) -> Result<String, Failure> {
    login(&url, &secret).await.map_err(Failure::from)
}

#[tauri::command]
pub async fn daemon_connect(
    state: State<'_, HostState>,
    url: Option<String>,
    token: Option<String>,
) -> Result<BootStatus, Failure> {
    let clean_url = url.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let status = connect_client(&state, clean_url.clone(), token.clone()).await?;
    let root = state.paths().root();
    match clean_url {
        Some(remote) => {
            remember_daemon(root, &remote, token.as_deref()).map_err(io_failure)?;
            set_current_daemon(root, &remote).map_err(io_failure)?;
        }
        None => {
            set_current_daemon(root, "").map_err(io_failure)?;
        }
    }
    Ok(status)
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
pub fn daemon_remember(
    state: State<'_, HostState>,
    url: String,
    token: Option<String>,
) -> Result<Vec<DaemonEntry>, Failure> {
    let root = state.paths().root();
    remember_daemon(root, &url, token.as_deref()).map_err(io_failure)?;
    Ok(list_daemons(root))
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

#[tauri::command]
pub fn daemon_url(raw: String) -> Result<String, Failure> {
    ride_kernel::daemon_url(&raw).map_err(Failure::invalid)
}

#[tauri::command]
pub fn daemon_is_loopback(url: String) -> bool {
    ride_kernel::is_loopback(&url)
}

#[tauri::command]
pub fn daemon_token(state: State<'_, HostState>, url: String) -> Result<Option<String>, Failure> {
    Ok(stored_token(state.paths().root(), &url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_url_and_loopback_helpers_work_without_client() {
        assert!(daemon_is_loopback("tcp/127.0.0.1:17433".into()));
        assert!(!daemon_is_loopback("tls/ride.example.com:17433".into()));
        assert_eq!(
            daemon_url("tls/ride.example.com:17433/".into()).unwrap(),
            "tls/ride.example.com:17433"
        );
    }
}
