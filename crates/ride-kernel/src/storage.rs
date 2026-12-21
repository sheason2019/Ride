//! Scoped module atomic key-value storage with capability checks and a
//! 5 MiB per-module quota, shared across Tauri and TUI host shells.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::KernelError;
use crate::bundle::{CanonicalId, valid_host_module_id};
use crate::host::RidePaths;
use crate::runtime::SyncedModule;

/// Maximum serialized JSON payload size (5 MiB) for one module KV store.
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

fn validate_module_id(module_id: &str) -> Result<(), KernelError> {
    if CanonicalId::parse(module_id).is_err() && !valid_host_module_id(module_id) {
        return Err(KernelError::invalid("invalid module storage scope"));
    }
    Ok(())
}

fn forbidden(message: impl Into<String>) -> KernelError {
    KernelError::Http {
        status: 403,
        message: message.into(),
    }
}

fn ensure_caps(capabilities: Option<&[String]>, module_id: &str) -> Result<(), KernelError> {
    validate_module_id(module_id)?;
    let Some(caps) = capabilities else {
        return Err(forbidden(format!("module `{module_id}` is not active")));
    };
    let allowed = caps
        .iter()
        .any(|cap| cap == "storage:self" || cap == "storage:*");
    if !allowed {
        return Err(forbidden(format!(
            "module `{module_id}` lacks `storage:self` capability"
        )));
    }
    Ok(())
}

pub fn ensure_module_storage_capability(
    modules: &[SyncedModule],
    module_id: &str,
) -> Result<(), KernelError> {
    let caps = modules
        .iter()
        .find(|entry| entry.id == module_id)
        .map(|entry| entry.capabilities.as_slice());
    ensure_caps(caps, module_id)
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

pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp.{}.{seq}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn write_store_atomic(path: &Path, map: &BTreeMap<String, String>) -> Result<(), KernelError> {
    let encoded = serde_json::to_vec(map).map_err(|err| KernelError::invalid(err.to_string()))?;
    if encoded.len() > MAX_MODULE_STORAGE_BYTES {
        return Err(KernelError::invalid(format!(
            "module storage quota exceeded (limit {MAX_MODULE_STORAGE_BYTES} bytes)"
        )));
    }
    write_bytes_atomic(path, &encoded).map_err(|err| KernelError::internal(err.to_string()))
}

pub fn storage_get(
    paths: &RidePaths,
    module_id: &str,
    key: &str,
) -> Result<Option<String>, KernelError> {
    validate_module_id(module_id)?;
    if key.is_empty() {
        return Err(KernelError::invalid("storage key must not be empty"));
    }
    let _guard = STORAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = paths.module_storage_file(module_id);
    Ok(read_store(&path)?.get(key).cloned())
}

pub fn storage_set(
    paths: &RidePaths,
    module_id: &str,
    key: &str,
    value: &str,
) -> Result<(), KernelError> {
    validate_module_id(module_id)?;
    if key.is_empty() {
        return Err(KernelError::invalid("storage key must not be empty"));
    }
    let _guard = STORAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = paths.module_storage_file(module_id);
    let mut map = read_store(&path)?;
    map.insert(key.to_string(), value.to_string());
    write_store_atomic(&path, &map)
}

pub fn storage_remove(paths: &RidePaths, module_id: &str, key: &str) -> Result<(), KernelError> {
    validate_module_id(module_id)?;
    if key.is_empty() {
        return Err(KernelError::invalid("storage key must not be empty"));
    }
    let _guard = STORAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = paths.module_storage_file(module_id);
    if !path.exists() {
        return Ok(());
    }
    let mut map = read_store(&path)?;
    if map.remove(key).is_some() {
        write_store_atomic(&path, &map)?;
    }
    Ok(())
}

pub fn storage_keys(paths: &RidePaths, module_id: &str) -> Result<Vec<String>, KernelError> {
    validate_module_id(module_id)?;
    let _guard = STORAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = paths.module_storage_file(module_id);
    Ok(read_store(&path)?.into_keys().collect())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::bundle::storage_key;

    fn test_mod(id: &str, capabilities: Vec<&str>) -> SyncedModule {
        SyncedModule {
            id: id.to_string(),
            storage_key: storage_key(id),
            version: "0.4.0".to_string(),
            provides: Vec::new(),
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
            test_mod("local/with-cap", vec!["storage:self"]),
            test_mod("local/without-cap", vec!["agent.read"]),
            test_mod("local/wildcard-cap", vec!["storage:*"]),
            test_mod("local/rpc-only", vec!["module_rpc:self"]),
        ];
        assert!(ensure_module_storage_capability(&modules, "local/with-cap").is_ok());
        assert!(ensure_module_storage_capability(&modules, "local/wildcard-cap").is_ok());

        let denied = ensure_module_storage_capability(&modules, "local/without-cap").unwrap_err();
        assert_eq!(denied.status(), Some(403));

        let denied2 = ensure_module_storage_capability(&modules, "local/rpc-only").unwrap_err();
        assert_eq!(denied2.status(), Some(403));

        let unknown = ensure_module_storage_capability(&modules, "local/other").unwrap_err();
        assert_eq!(unknown.status(), Some(403));
    }

    #[test]
    fn storage_isolates_modules_and_avoids_name_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());

        storage_set(&paths, "ghcr.io/alice/provider", "k", "alice").unwrap();
        storage_set(&paths, "ghcr.io/bob/provider", "k", "bob").unwrap();
        storage_set(&paths, "local/a_b", "other", "local").unwrap();

        assert_eq!(
            storage_get(&paths, "ghcr.io/alice/provider", "k")
                .unwrap()
                .as_deref(),
            Some("alice")
        );
        assert_eq!(
            storage_get(&paths, "ghcr.io/bob/provider", "k")
                .unwrap()
                .as_deref(),
            Some("bob")
        );
        assert_eq!(
            storage_get(&paths, "ghcr.io/alice/provider", "other").unwrap(),
            None
        );
        assert_eq!(
            storage_keys(&paths, "ghcr.io/alice/provider").unwrap(),
            vec!["k".to_string()]
        );

        storage_remove(&paths, "ghcr.io/alice/provider", "k").unwrap();
        assert_eq!(
            storage_get(&paths, "ghcr.io/alice/provider", "k").unwrap(),
            None
        );
        assert_eq!(
            storage_get(&paths, "ghcr.io/bob/provider", "k")
                .unwrap()
                .as_deref(),
            Some("bob")
        );
    }

    #[test]
    fn storage_enforces_5mib_quota_and_rejects_invalid_ids() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());

        let oversized = "x".repeat(MAX_MODULE_STORAGE_BYTES + 1);
        let err = storage_set(&paths, "local/mod-a", "big", &oversized).unwrap_err();
        assert_eq!(err.code(), "invalid_request");

        assert!(storage_set(&paths, "../evil", "k", "v").is_err());
        assert!(storage_set(&paths, "bare-name", "k", "v").is_err());
        assert!(storage_set(&paths, "local/mod-a", "", "v").is_err());
    }
}
