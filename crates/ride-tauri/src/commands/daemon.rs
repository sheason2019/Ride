use ride_std_client_adapter::Client;
use tauri::State;

use crate::error::Failure;
use crate::prefs::{self, DaemonEntry};

use super::boot::connect_client;
use super::{BootStatus, HostState};

#[tauri::command]
pub fn daemon_list() -> Result<Vec<DaemonEntry>, Failure> {
    prefs::list_daemons()
}

#[tauri::command]
pub async fn daemon_probe(url: String, token: Option<String>) -> Result<(), Failure> {
    Client::probe(&url, token.as_deref())
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn daemon_login(url: String, secret: String) -> Result<String, Failure> {
    Client::login(&url, &secret).await.map_err(Failure::from)
}

#[tauri::command]
pub async fn daemon_connect(
    state: State<'_, HostState>,
    url: Option<String>,
    token: Option<String>,
) -> Result<BootStatus, Failure> {
    let clean_url = url.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let status = connect_client(&state, clean_url.clone(), token.clone()).await?;
    match clean_url {
        Some(remote) => {
            prefs::remember_daemon(&remote, token.as_deref())?;
            prefs::save_pref("daemon_current", &remote)?;
        }
        None => {
            prefs::save_pref("daemon_current", "")?;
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
    let clean = url.trim().to_string();
    if clean.is_empty() {
        let status = connect_client(&state, None, None).await?;
        prefs::save_pref("daemon_current", "")?;
        return Ok(status);
    }

    let normalized = ride_kernel::daemon_url(&clean).map_err(Failure::invalid)?;
    let token = match secret.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(secret) => Some(Client::login(&normalized, secret).await?),
        None => prefs::token_for(&normalized)?,
    };

    if !ride_kernel::is_loopback(&normalized) || token.is_some() {
        Client::probe(&normalized, token.as_deref()).await?;
    }

    let status = connect_client(&state, Some(normalized.clone()), token.clone()).await?;
    prefs::remember_daemon(&normalized, token.as_deref())?;
    prefs::save_pref("daemon_current", &normalized)?;
    Ok(status)
}

#[tauri::command]
pub fn daemon_reconnect(state: State<'_, HostState>) -> Result<(), Failure> {
    state.client()?.reconnect();
    Ok(())
}

#[tauri::command]
pub fn daemon_remember(url: String, token: Option<String>) -> Result<Vec<DaemonEntry>, Failure> {
    prefs::remember_daemon(&url, token.as_deref())
}

#[tauri::command]
pub fn daemon_forget(url: String) -> Result<Vec<DaemonEntry>, Failure> {
    prefs::forget_daemon(&url)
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
pub fn daemon_token(url: String) -> Result<Option<String>, Failure> {
    prefs::token_for(&url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_url_and_loopback_helpers_work_without_client() {
        assert!(daemon_is_loopback("http://127.0.0.1:17433".into()));
        assert!(!daemon_is_loopback("https://ride.example.com".into()));
        assert_eq!(
            daemon_url("https://ride.example.com/".into()).unwrap(),
            "https://ride.example.com"
        );
    }
}
