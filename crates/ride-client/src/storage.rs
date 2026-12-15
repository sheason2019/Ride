//! Scoped `(bundle, module)` atomic key-value storage with capability checks
//! and a 5 MiB per-module quota, shared across Tauri and TUI host shells.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use ride_kernel::KernelError;
use ride_kernel::host::RidePaths;

use crate::sync::SyncedModule;

/// Maximum serialized JSON payload size (5 MiB) for one `(bundle, module)` KV store.
pub const MAX_MODULE_STORAGE_BYTES: usize = 5 * 1024 * 1024;

static STORAGE_LOCK: Mutex<()> = Mutex::new(());
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns true if `segment` is a single safe path segment without traversal or separators.
pub fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
}

fn validate_scope(bundle: &str, module: &str) -> Result<(), KernelError> {
    if !is_safe_segment(bundle) || !is_safe_segment(module) {
        return Err(KernelError::invalid(
            "invalid bundle or module storage scope",
        ));
    }
    Ok(())
}

fn forbidden(message: impl Into<String>) -> KernelError {
    KernelError::Http {
        status: 403,
        message: message.into(),
    }
}

fn ensure_caps(
    capabilities: Option<&[String]>,
    bundle: &str,
    module: &str,
) -> Result<(), KernelError> {
    validate_scope(bundle, module)?;
    let Some(caps) = capabilities else {
        return Err(forbidden(format!(
            "module `{bundle}::{module}` is not active"
        )));
    };
    let allowed = caps
        .iter()
        .any(|cap| cap == "storage:self" || cap == "storage:*");
    if !allowed {
        return Err(forbidden(format!(
            "module `{bundle}::{module}` lacks `storage:self` capability"
        )));
    }
    Ok(())
}

pub fn ensure_module_storage_capability(
    modules: &[SyncedModule],
    bundle: &str,
    module: &str,
) -> Result<(), KernelError> {
    let caps = modules
        .iter()
        .find(|entry| entry.bundle == bundle && entry.module == module)
        .map(|entry| entry.capabilities.as_slice());
    ensure_caps(caps, bundle, module)
}

fn read_store(path: &Path) -> Result<BTreeMap<String, String>, KernelError> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let raw =
        std::fs::read_to_string(path).map_err(|err| KernelError::internal(err.to_string()))?;
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_str::<BTreeMap<String, String>>(&raw)
        .map_err(|err| KernelError::invalid(err.to_string()))
}

fn write_store_atomic(path: &Path, map: &BTreeMap<String, String>) -> Result<(), KernelError> {
    let encoded = serde_json::to_vec(map).map_err(|err| KernelError::invalid(err.to_string()))?;
    if encoded.len() > MAX_MODULE_STORAGE_BYTES {
        return Err(KernelError::invalid(format!(
            "module storage quota exceeded (limit {MAX_MODULE_STORAGE_BYTES} bytes)"
        )));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| KernelError::internal(err.to_string()))?;
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp.{}.{seq}", std::process::id()));
    std::fs::write(&tmp, &encoded).map_err(|err| KernelError::internal(err.to_string()))?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(KernelError::internal(err.to_string()));
    }
    Ok(())
}

pub fn storage_get(
    paths: &RidePaths,
    bundle: &str,
    module: &str,
    key: &str,
) -> Result<Option<String>, KernelError> {
    validate_scope(bundle, module)?;
    if key.is_empty() {
        return Err(KernelError::invalid("storage key must not be empty"));
    }
    let _guard = STORAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = paths.client_ui_storage(bundle, module);
    Ok(read_store(&path)?.get(key).cloned())
}

pub fn storage_set(
    paths: &RidePaths,
    bundle: &str,
    module: &str,
    key: &str,
    value: &str,
) -> Result<(), KernelError> {
    validate_scope(bundle, module)?;
    if key.is_empty() {
        return Err(KernelError::invalid("storage key must not be empty"));
    }
    let _guard = STORAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = paths.client_ui_storage(bundle, module);
    let mut map = read_store(&path)?;
    map.insert(key.to_string(), value.to_string());
    write_store_atomic(&path, &map)
}

pub fn storage_remove(
    paths: &RidePaths,
    bundle: &str,
    module: &str,
    key: &str,
) -> Result<(), KernelError> {
    validate_scope(bundle, module)?;
    if key.is_empty() {
        return Err(KernelError::invalid("storage key must not be empty"));
    }
    let _guard = STORAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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

pub fn storage_keys(
    paths: &RidePaths,
    bundle: &str,
    module: &str,
) -> Result<Vec<String>, KernelError> {
    validate_scope(bundle, module)?;
    let _guard = STORAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = paths.client_ui_storage(bundle, module);
    Ok(read_store(&path)?.into_keys().collect())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn test_mod(bundle: &str, module: &str, capabilities: Vec<&str>) -> SyncedModule {
        SyncedModule {
            bundle: bundle.to_string(),
            version: "0.2.0".to_string(),
            module: module.to_string(),
            wasm_sha256: "0".repeat(64),
            assets_sha256: None,
            assets_dir: None,
            capabilities: capabilities.into_iter().map(str::to_string).collect(),
            sandbox_dir: PathBuf::new(),
        }
    }

    #[test]
    fn capability_check_enforces_403_for_modules() {
        let modules = vec![
            test_mod("b1", "with-cap", vec!["storage:self"]),
            test_mod("b1", "without-cap", vec!["agent.read"]),
            test_mod("b1", "wildcard-cap", vec!["storage:*"]),
            test_mod("b1", "rpc-only", vec!["module_rpc:self"]),
        ];
        assert!(ensure_module_storage_capability(&modules, "b1", "with-cap").is_ok());
        assert!(ensure_module_storage_capability(&modules, "b1", "wildcard-cap").is_ok());

        let denied = ensure_module_storage_capability(&modules, "b1", "without-cap").unwrap_err();
        assert_eq!(denied.status(), Some(403));

        let denied2 = ensure_module_storage_capability(&modules, "b1", "rpc-only").unwrap_err();
        assert_eq!(denied2.status(), Some(403));

        let unknown = ensure_module_storage_capability(&modules, "b1", "other").unwrap_err();
        assert_eq!(unknown.status(), Some(403));
    }

    #[test]
    fn storage_isolates_modules_and_avoids_name_collisions() {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ride-storage-iso-{}-{seq}", std::process::id()));
        let paths = RidePaths::new(&dir);

        storage_set(&paths, "a.b", "m.1", "k", "dot").unwrap();
        storage_set(&paths, "a_b", "m_1", "k", "underscore").unwrap();
        storage_set(&paths, "a.b", "m.2", "other", "sibling").unwrap();

        assert_eq!(
            storage_get(&paths, "a.b", "m.1", "k").unwrap().as_deref(),
            Some("dot")
        );
        assert_eq!(
            storage_get(&paths, "a_b", "m_1", "k").unwrap().as_deref(),
            Some("underscore")
        );
        assert_eq!(storage_get(&paths, "a.b", "m.2", "k").unwrap(), None);
        assert_eq!(
            storage_keys(&paths, "a.b", "m.1").unwrap(),
            vec!["k".to_string()]
        );

        storage_remove(&paths, "a.b", "m.1", "k").unwrap();
        assert_eq!(storage_get(&paths, "a.b", "m.1", "k").unwrap(), None);
        assert_eq!(
            storage_get(&paths, "a_b", "m_1", "k").unwrap().as_deref(),
            Some("underscore")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storage_enforces_5mib_quota_and_rejects_unsafe_segments() {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ride-storage-quota-{}-{seq}", std::process::id()));
        let paths = RidePaths::new(&dir);

        let oversized = "x".repeat(MAX_MODULE_STORAGE_BYTES + 1);
        let err = storage_set(&paths, "demo", "mod-a", "big", &oversized).unwrap_err();
        assert_eq!(err.code(), "invalid_request");

        assert!(storage_set(&paths, "../evil", "mod-a", "k", "v").is_err());
        assert!(storage_set(&paths, "demo", "a/b", "k", "v").is_err());
        assert!(storage_set(&paths, "demo", "mod-a", "", "v").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
