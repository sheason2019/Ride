use ride_client::storage::{
    ensure_module_storage_capability, storage_get, storage_keys, storage_remove, storage_set,
};
use tauri::State;

use crate::error::Failure;

use super::HostState;

#[tauri::command]
pub async fn module_storage_get(
    state: State<'_, HostState>,
    bundle: String,
    module: String,
    key: String,
) -> Result<Option<String>, Failure> {
    let client = state.client()?;
    let modules = client.current_modules();
    ensure_module_storage_capability(&modules, &bundle, &module)?;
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
    let modules = client.current_modules();
    ensure_module_storage_capability(&modules, &bundle, &module)?;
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
    let modules = client.current_modules();
    ensure_module_storage_capability(&modules, &bundle, &module)?;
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
    let modules = client.current_modules();
    ensure_module_storage_capability(&modules, &bundle, &module)?;
    let _guard = state.storage_guard();
    storage_keys(client.paths(), &bundle, &module).map_err(Failure::from)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use ride_client::SyncedModule;
    use ride_client::storage::MAX_MODULE_STORAGE_BYTES;
    use ride_kernel::RidePaths;

    #[test]
    fn tauri_adapter_maps_shared_storage_errors_to_failure_codes() {
        let dir = std::env::temp_dir().join(format!("ride-tauri-storage-{}", uuid::Uuid::new_v4()));
        let paths = RidePaths::new(&dir);

        let modules = vec![SyncedModule {
            bundle: "b1".to_string(),
            version: "0.2.0".to_string(),
            module: "without-cap".to_string(),
            wasm_sha256: "0".repeat(64),
            assets_sha256: None,
            assets_dir: None,
            capabilities: vec!["agent.read".to_string()],
            sandbox_dir: PathBuf::new(),
        }];

        let denied: Failure = ensure_module_storage_capability(&modules, "b1", "without-cap")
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
