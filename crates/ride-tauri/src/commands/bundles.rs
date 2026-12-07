use ride_client::BundleSyncState;
use ride_kernel::bundle::{BundleReport, BundleView};
use serde_json::{Value, json};
use tauri::State;
use tauri::ipc::Channel;

use crate::error::Failure;

use super::HostState;

#[tauri::command]
pub fn seed_bundled_assets(asset_dir: String) -> Result<(), Failure> {
    let paths = ride_kernel::RidePaths::default();
    ride_kernel::bundle::seed_bundle_from_dir(&paths, std::path::Path::new(&asset_dir)).map_err(
        |message| Failure {
            code: "bundle_seed".into(),
            message,
            status: None,
            detail: None,
        },
    )
}

#[tauri::command]
pub async fn sync_bundles(
    state: State<'_, HostState>,
    on_progress: Channel<BundleSyncState>,
) -> Result<bool, Failure> {
    let client = state.client()?;
    let mut rx = client.sync_state();
    let _ = on_progress.send(rx.borrow().clone());
    let forward = tauri::async_runtime::spawn(async move {
        while rx.changed().await.is_ok() {
            let next = rx.borrow_and_update().clone();
            if on_progress.send(next).is_err() {
                break;
            }
        }
    });
    let result = client.sync_bundles().await.map_err(Failure::from);
    forward.abort();
    result
}

#[tauri::command]
pub async fn bundles_list(state: State<'_, HostState>) -> Result<Vec<BundleView>, Failure> {
    state.client()?.bundles().await.map_err(Failure::from)
}

#[tauri::command]
pub async fn bundle_install_bytes(
    state: State<'_, HostState>,
    bytes: Vec<u8>,
    approve: Vec<String>,
) -> Result<BundleReport, Failure> {
    state
        .client()?
        .bundles_install(bytes, &approve)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn bundle_install_path(
    state: State<'_, HostState>,
    path: String,
    approve: Vec<String>,
) -> Result<BundleReport, Failure> {
    let bytes = std::fs::read(&path)
        .map_err(|err| Failure::invalid(format!("cannot read bundle `{path}`: {err}")))?;
    state
        .client()?
        .bundles_install(bytes, &approve)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn bundle_install_url(
    state: State<'_, HostState>,
    spec: String,
    approve: Vec<String>,
) -> Result<BundleReport, Failure> {
    state
        .client()?
        .bundles_install_url(&spec, &approve)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn bundle_upgrade(
    state: State<'_, HostState>,
    name: String,
    approve: Vec<String>,
) -> Result<BundleReport, Failure> {
    state
        .client()?
        .bundles_upgrade(&name, &approve)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn bundle_set_enabled(
    state: State<'_, HostState>,
    name: String,
    enabled: bool,
    approve: Vec<String>,
) -> Result<BundleReport, Failure> {
    state
        .client()?
        .bundles_set_enabled(&name, enabled, &approve)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn bundle_remove(
    state: State<'_, HostState>,
    name: String,
    purge: bool,
) -> Result<Value, Failure> {
    state
        .client()?
        .bundles_remove(&name, purge)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn bundle_version(state: State<'_, HostState>) -> Result<Value, Failure> {
    let daemon = state.client()?.version().await.ok();
    Ok(json!({
        "client": ride_kernel::BUILD_INFO,
        "daemon": daemon,
    }))
}
