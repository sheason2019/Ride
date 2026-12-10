use ride_client::{BundleSyncState, Client, SyncedUiModule};
use ride_kernel::bundle::{
    BundleCatalogConfig, BundleReport, BundleView, GcReport, RemoteBundlePreview, load_catalog,
};
use serde_json::{Value, json};
use tauri::State;
use tauri::ipc::Channel;

use crate::error::Failure;

use super::HostState;

const DEFAULT_CATALOG_JSON: &str = include_str!("../../../../config/bundle-catalog.default.json");

#[tauri::command]
pub fn bundle_catalog(state: State<'_, HostState>) -> BundleCatalogConfig {
    let paths = state
        .optional_client()
        .map(|c| c.paths().clone())
        .unwrap_or_default();
    load_catalog(&paths, Some(DEFAULT_CATALOG_JSON))
}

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
) -> Result<BundleSyncState, Failure> {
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
    let client = state.client()?;
    let p = std::path::Path::new(&path);
    let not_oci = || {
        Failure::invalid(format!(
            "`{path}` is not an OCI bundle: expected an OCI layout directory or a .oci.tar / .oci.tar.gz file"
        ))
    };
    if p.is_dir() {
        if !ride_kernel::bundle::is_oci_layout_path(p) {
            return Err(not_oci());
        }
        if !ride_kernel::is_loopback(client.url()) {
            return Err(Failure::invalid(
                "remote daemon cannot read a local OCI layout path directly; push to an OCI registry instead",
            ));
        }
        let abs = std::fs::canonicalize(p)
            .map_err(|err| Failure::invalid(format!("cannot resolve OCI path `{path}`: {err}")))?;
        return client
            .bundles_install_path(&abs.to_string_lossy(), &approve)
            .await
            .map_err(Failure::from);
    }
    if ride_kernel::bundle::is_oci_tar_path(p) {
        if ride_kernel::is_loopback(client.url()) {
            let abs = std::fs::canonicalize(p).map_err(|err| {
                Failure::invalid(format!("cannot resolve OCI path `{path}`: {err}"))
            })?;
            return client
                .bundles_install_path(&abs.to_string_lossy(), &approve)
                .await
                .map_err(Failure::from);
        }
        let bytes = std::fs::read(p)
            .map_err(|err| Failure::invalid(format!("cannot read bundle `{path}`: {err}")))?;
        return client
            .bundles_install(bytes, &approve)
            .await
            .map_err(Failure::from);
    }
    if p.exists() {
        return Err(not_oci());
    }
    Err(Failure::invalid(format!(
        "cannot read bundle `{path}`: No such file or directory"
    )))
}

#[tauri::command]
pub async fn bundle_inspect_remote(
    state: State<'_, HostState>,
    spec: String,
) -> Result<RemoteBundlePreview, Failure> {
    state
        .client()?
        .bundles_inspect_remote(&spec)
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
pub async fn bundle_rollback(
    state: State<'_, HostState>,
    name: String,
) -> Result<BundleReport, Failure> {
    state
        .client()?
        .bundles_rollback(&name)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn bundle_gc(state: State<'_, HostState>) -> Result<GcReport, Failure> {
    state.client()?.bundles_gc().await.map_err(Failure::from)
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

pub(crate) fn collect_ui_modules(client: &Client) -> Vec<SyncedUiModule> {
    sanitize_ui_modules(client.current_ui_modules())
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

    #[tokio::test]
    async fn collect_ui_modules_never_falls_back_to_stale_disk_bundles() {
        let home =
            std::env::temp_dir().join(format!("ride-tauri-collect-ui-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let paths = ride_kernel::RidePaths::new(&home);
        // Plant an unmanaged UI folder under <home>/bundles to confirm collect_ui_modules ignores it.
        let disk_ui = home.join("bundles/stale-bundle/code/ui");
        std::fs::create_dir_all(&disk_ui).unwrap();
        std::fs::write(disk_ui.join("entry.js"), "export function mount() {}").unwrap();

        let client = Client::with_syncing_files(paths, "http://127.0.0.1:1".to_string());
        assert!(collect_ui_modules(&client).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
