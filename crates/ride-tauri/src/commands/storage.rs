use ride_client::storage::{
    ensure_ui_storage_capability, storage_get, storage_keys, storage_remove, storage_set,
};
use tauri::State;

use crate::error::Failure;

use super::HostState;
use super::bundles::collect_ui_modules;

#[tauri::command]
pub async fn module_storage_get(
    state: State<'_, HostState>,
    bundle: String,
    module: String,
    key: String,
) -> Result<Option<String>, Failure> {
    let client = state.client()?;
    let modules = collect_ui_modules(&client);
    ensure_ui_storage_capability(&modules, &bundle, &module)?;
    let _guard = state.storage_guard();
    storage_get(client.paths(), &bundle, &module, &key).map_err(Failure::from)
}

#[tauri::command]
pub async fn module_storage_set(
    state: State<'_, HostState>,
    bundle: String,
    module: String,
    key: String,
    value: String,
) -> Result<(), Failure> {
    let client = state.client()?;
    let modules = collect_ui_modules(&client);
    ensure_ui_storage_capability(&modules, &bundle, &module)?;
    let _guard = state.storage_guard();
    storage_set(client.paths(), &bundle, &module, &key, &value).map_err(Failure::from)
}

#[tauri::command]
pub async fn module_storage_remove(
    state: State<'_, HostState>,
    bundle: String,
    module: String,
    key: String,
) -> Result<(), Failure> {
    let client = state.client()?;
    let modules = collect_ui_modules(&client);
    ensure_ui_storage_capability(&modules, &bundle, &module)?;
    let _guard = state.storage_guard();
    storage_remove(client.paths(), &bundle, &module, &key).map_err(Failure::from)
}

#[tauri::command]
pub async fn module_storage_keys(
    state: State<'_, HostState>,
    bundle: String,
    module: String,
) -> Result<Vec<String>, Failure> {
    let client = state.client()?;
    let modules = collect_ui_modules(&client);
    ensure_ui_storage_capability(&modules, &bundle, &module)?;
    let _guard = state.storage_guard();
    storage_keys(client.paths(), &bundle, &module).map_err(Failure::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_client::SyncedUiModule;
    use ride_client::storage::MAX_MODULE_STORAGE_BYTES;
    use ride_kernel::RidePaths;
    use ride_kernel::wasm::{ModuleUiManifest, ModuleUiMode, ModuleUiTrust};

    #[test]
    fn tauri_adapter_maps_shared_storage_errors_to_failure_codes() {
        let dir = std::env::temp_dir().join(format!("ride-tauri-storage-{}", uuid::Uuid::new_v4()));
        let paths = RidePaths::new(&dir);

        let modules = vec![SyncedUiModule {
            bundle: "b1".to_string(),
            version: "0.1.0".to_string(),
            module: "without-cap".to_string(),
            ui: ModuleUiManifest {
                trust: ModuleUiTrust::Sandboxed,
                mode: ModuleUiMode::Iframe,
                assets: "ui".to_string(),
                entry: "ui/index.html".to_string(),
                routes: Vec::new(),
                slots: Vec::new(),
                shared_context_topics: Vec::new(),
                capabilities: vec!["agent.read".to_string()],
                dev_url: None,
            },
            ui_sha256: None,
            cache_dir: None,
        }];

        let denied: Failure = ensure_ui_storage_capability(&modules, "b1", "without-cap")
            .unwrap_err()
            .into();
        assert_eq!(denied.code, "forbidden");
        assert_eq!(denied.status, Some(403));

        let oversized = "x".repeat(MAX_MODULE_STORAGE_BYTES + 1);
        let quota: Failure = storage_set(&paths, "b1", "with-cap", "big", &oversized)
            .unwrap_err()
            .into();
        assert_eq!(quota.code, "invalid_request");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
