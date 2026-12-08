use std::collections::BTreeMap;
use std::path::Path;

use ride_client::SyncedUiModule;
use ride_kernel::RidePaths;
use tauri::State;

use crate::error::Failure;
use crate::protocol::is_safe_segment;

use super::HostState;
use super::bundles::collect_ui_modules;

pub const MAX_MODULE_STORAGE_BYTES: usize = 5 * 1024 * 1024;

fn forbidden(message: impl Into<String>) -> Failure {
    Failure {
        code: "forbidden".into(),
        message: message.into(),
        status: Some(403),
        detail: None,
    }
}

fn validate_scope(bundle: &str, module: &str) -> Result<(), Failure> {
    if !is_safe_segment(bundle) || !is_safe_segment(module) {
        return Err(Failure::invalid("invalid bundle or module storage scope"));
    }
    Ok(())
}

pub(crate) fn ensure_storage_capability(
    modules: &[SyncedUiModule],
    bundle: &str,
    module: &str,
) -> Result<(), Failure> {
    validate_scope(bundle, module)?;
    let Some(found) = modules
        .iter()
        .find(|entry| entry.bundle == bundle && entry.module == module)
    else {
        return Err(forbidden(format!(
            "ui module `{bundle}::{module}` is not active"
        )));
    };
    let allowed = found
        .ui
        .capabilities
        .iter()
        .any(|cap| cap == "storage:self" || cap == "storage:*");
    if !allowed {
        return Err(forbidden(format!(
            "ui module `{bundle}::{module}` lacks `storage:self` capability"
        )));
    }
    Ok(())
}

fn read_store(path: &Path) -> Result<BTreeMap<String, String>, Failure> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let raw = std::fs::read_to_string(path).map_err(|err| Failure::from(err.to_string()))?;
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_str::<BTreeMap<String, String>>(&raw).map_err(Failure::from)
}

fn write_store_atomic(path: &Path, map: &BTreeMap<String, String>) -> Result<(), Failure> {
    let encoded = serde_json::to_vec(map).map_err(Failure::from)?;
    if encoded.len() > MAX_MODULE_STORAGE_BYTES {
        return Err(Failure::invalid(format!(
            "module storage quota exceeded (limit {} bytes)",
            MAX_MODULE_STORAGE_BYTES
        )));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| Failure::from(err.to_string()))?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, &encoded).map_err(|err| Failure::from(err.to_string()))?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(Failure::from(err.to_string()));
    }
    Ok(())
}

pub(crate) fn storage_get_in(
    paths: &RidePaths,
    bundle: &str,
    module: &str,
    key: &str,
) -> Result<Option<String>, Failure> {
    validate_scope(bundle, module)?;
    if key.is_empty() {
        return Err(Failure::invalid("storage key must not be empty"));
    }
    let path = paths.client_ui_storage(bundle, module);
    Ok(read_store(&path)?.get(key).cloned())
}

pub(crate) fn storage_set_in(
    paths: &RidePaths,
    bundle: &str,
    module: &str,
    key: &str,
    value: &str,
) -> Result<(), Failure> {
    validate_scope(bundle, module)?;
    if key.is_empty() {
        return Err(Failure::invalid("storage key must not be empty"));
    }
    let path = paths.client_ui_storage(bundle, module);
    let mut map = read_store(&path)?;
    map.insert(key.to_string(), value.to_string());
    write_store_atomic(&path, &map)
}

pub(crate) fn storage_remove_in(
    paths: &RidePaths,
    bundle: &str,
    module: &str,
    key: &str,
) -> Result<(), Failure> {
    validate_scope(bundle, module)?;
    if key.is_empty() {
        return Err(Failure::invalid("storage key must not be empty"));
    }
    let path = paths.client_ui_storage(bundle, module);
    if !path.exists() {
        return Ok(());
    }
    let mut map = read_store(&path)?;
    if map.remove(key).is_some() {
        write_store_atomic(&path, &map)?;
    }
    Ok(())
}

pub(crate) fn storage_keys_in(
    paths: &RidePaths,
    bundle: &str,
    module: &str,
) -> Result<Vec<String>, Failure> {
    validate_scope(bundle, module)?;
    let path = paths.client_ui_storage(bundle, module);
    Ok(read_store(&path)?.into_keys().collect())
}

#[tauri::command]
pub async fn module_storage_get(
    state: State<'_, HostState>,
    bundle: String,
    module: String,
    key: String,
) -> Result<Option<String>, Failure> {
    let client = state.client()?;
    let modules = collect_ui_modules(&client);
    ensure_storage_capability(&modules, &bundle, &module)?;
    let _guard = state.storage_guard();
    storage_get_in(client.paths(), &bundle, &module, &key)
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
    ensure_storage_capability(&modules, &bundle, &module)?;
    let _guard = state.storage_guard();
    storage_set_in(client.paths(), &bundle, &module, &key, &value)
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
    ensure_storage_capability(&modules, &bundle, &module)?;
    let _guard = state.storage_guard();
    storage_remove_in(client.paths(), &bundle, &module, &key)
}

#[tauri::command]
pub async fn module_storage_keys(
    state: State<'_, HostState>,
    bundle: String,
    module: String,
) -> Result<Vec<String>, Failure> {
    let client = state.client()?;
    let modules = collect_ui_modules(&client);
    ensure_storage_capability(&modules, &bundle, &module)?;
    let _guard = state.storage_guard();
    storage_keys_in(client.paths(), &bundle, &module)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_kernel::wasm::{ModuleUiManifest, ModuleUiMode, ModuleUiTrust};

    fn synced_module(bundle: &str, module: &str, capabilities: Vec<&str>) -> SyncedUiModule {
        SyncedUiModule {
            bundle: bundle.to_string(),
            version: "0.1.0".to_string(),
            module: module.to_string(),
            ui: ModuleUiManifest {
                trust: ModuleUiTrust::Sandboxed,
                mode: ModuleUiMode::Iframe,
                assets: "ui".to_string(),
                entry: "ui/index.html".to_string(),
                routes: Vec::new(),
                slots: Vec::new(),
                shared_context_topics: Vec::new(),
                capabilities: capabilities.into_iter().map(str::to_string).collect(),
                dev_url: None,
            },
            ui_sha256: None,
            cache_dir: None,
        }
    }

    #[test]
    fn capability_check_requires_active_module_and_storage_self() {
        let modules = vec![
            synced_module("b1", "with-cap", vec!["storage:self"]),
            synced_module("b1", "without-cap", vec!["agent.read"]),
        ];
        assert!(ensure_storage_capability(&modules, "b1", "with-cap").is_ok());

        let missing_cap = ensure_storage_capability(&modules, "b1", "without-cap").unwrap_err();
        assert_eq!(missing_cap.code, "forbidden");

        let unknown = ensure_storage_capability(&modules, "b1", "other").unwrap_err();
        assert_eq!(unknown.code, "forbidden");
    }

    #[test]
    fn storage_isolates_modules_and_avoids_name_collisions() {
        let dir = std::env::temp_dir().join(format!("ride-storage-test-{}", uuid::Uuid::new_v4()));
        let paths = RidePaths::new(&dir);

        storage_set_in(&paths, "a.b", "m.1", "k", "dot").unwrap();
        storage_set_in(&paths, "a_b", "m_1", "k", "underscore").unwrap();
        storage_set_in(&paths, "a.b", "m.2", "other", "sibling").unwrap();

        assert_eq!(
            storage_get_in(&paths, "a.b", "m.1", "k")
                .unwrap()
                .as_deref(),
            Some("dot")
        );
        assert_eq!(
            storage_get_in(&paths, "a_b", "m_1", "k")
                .unwrap()
                .as_deref(),
            Some("underscore")
        );
        assert_eq!(storage_get_in(&paths, "a.b", "m.2", "k").unwrap(), None);
        assert_eq!(
            storage_keys_in(&paths, "a.b", "m.1").unwrap(),
            vec!["k".to_string()]
        );

        storage_remove_in(&paths, "a.b", "m.1", "k").unwrap();
        assert_eq!(storage_get_in(&paths, "a.b", "m.1", "k").unwrap(), None);
        assert_eq!(
            storage_get_in(&paths, "a_b", "m_1", "k")
                .unwrap()
                .as_deref(),
            Some("underscore")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storage_enforces_quota_and_rejects_unsafe_segments() {
        let dir = std::env::temp_dir().join(format!("ride-storage-quota-{}", uuid::Uuid::new_v4()));
        let paths = RidePaths::new(&dir);

        let oversized = "x".repeat(MAX_MODULE_STORAGE_BYTES + 1);
        let err = storage_set_in(&paths, "demo", "mod-a", "big", &oversized).unwrap_err();
        assert_eq!(err.code, "invalid_request");

        assert!(storage_set_in(&paths, "../evil", "mod-a", "k", "v").is_err());
        assert!(storage_set_in(&paths, "demo", "a/b", "k", "v").is_err());
        assert!(storage_set_in(&paths, "demo", "mod-a", "", "v").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
