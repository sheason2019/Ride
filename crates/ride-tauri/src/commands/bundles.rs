use std::collections::HashSet;

use ride_client::SyncedUiModule;
use ride_kernel::bundle::{BundleDirs, BundleReport, BundleState, BundleView};
use ride_kernel::wasm::BundleManifest;
use ride_std_client_adapter::{CompatBundleSyncState, compat_sync_state};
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
    on_progress: Channel<CompatBundleSyncState>,
) -> Result<bool, Failure> {
    let client = state.client()?;
    let mut rx = client.sync_state();
    let engine_rx = client.engine_ready_stream();
    let _ = on_progress.send(compat_sync_state(&rx.borrow(), *engine_rx.borrow()));
    let forward = tauri::async_runtime::spawn(async move {
        while rx.changed().await.is_ok() {
            let next = compat_sync_state(&rx.borrow_and_update(), *engine_rx.borrow());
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
    let daemon = match state.optional_client() {
        Some(client) => client.version().await.ok(),
        None => None,
    };
    Ok(json!({
        "client": ride_kernel::BUILD_INFO,
        "daemon": daemon,
    }))
}

pub(crate) fn collect_ui_modules(client: &ride_std_client_adapter::Client) -> Vec<SyncedUiModule> {
    let mut merged = sanitize_ui_modules(client.current_ui_modules());
    let mut seen: HashSet<(String, String)> = merged
        .iter()
        .map(|item| (item.bundle.clone(), item.module.clone()))
        .collect();
    if let Ok(entries) = std::fs::read_dir(client.paths().root().join("bundles")) {
        for entry in entries.flatten() {
            let bundle_dir = entry.path();
            if !bundle_dir.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let dirs = BundleDirs::new(client.paths(), &name);
            let Ok(Some(bundle_state)) = BundleState::load(&dirs.state()) else {
                continue;
            };
            if !bundle_state.enabled {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(dirs.code().join("bundle.json")) else {
                continue;
            };
            let Ok(manifest) = BundleManifest::parse(&raw) else {
                continue;
            };
            for module in manifest.modules {
                let Some(mut ui) = module.ui else { continue };
                if !seen.insert((manifest.name.clone(), module.name.clone())) {
                    continue;
                }
                if !cfg!(debug_assertions) {
                    ui.dev_url = None;
                }
                let assets_dir = dirs.code().join(ui.normalized_assets());
                merged.push(SyncedUiModule {
                    bundle: manifest.name.clone(),
                    version: manifest.version.clone(),
                    module: module.name,
                    ui,
                    ui_sha256: None,
                    cache_dir: assets_dir.is_dir().then_some(assets_dir),
                });
            }
        }
    }
    merged
}

#[tauri::command]
pub async fn ui_modules_list(state: State<'_, HostState>) -> Result<Vec<SyncedUiModule>, Failure> {
    let Some(client) = state.optional_client() else {
        return Ok(Vec::new());
    };
    Ok(collect_ui_modules(&client))
}

pub(crate) fn sanitize_ui_modules(mut modules: Vec<SyncedUiModule>) -> Vec<SyncedUiModule> {
    if !cfg!(debug_assertions) {
        for item in &mut modules {
            item.ui.dev_url = None;
        }
    }
    modules
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bundle_commands_handle_uninitialized_client_without_panic() {
        let state = HostState::default();
        assert!(state.optional_client().is_none());

        let daemon = state.optional_client().map(|c| c.url().to_string());
        assert!(daemon.is_none());
        assert_eq!(
            state.client().err().map(|e| e.code),
            Some("client_uninitialized".to_string())
        );
    }
}
