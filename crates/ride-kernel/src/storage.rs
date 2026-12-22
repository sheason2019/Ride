//! Scoped module atomic file write helper and storage capability checks.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::KernelError;
use crate::bundle::{CanonicalId, valid_host_module_id};
use crate::runtime::SyncedModule;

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
    KernelError::Forbidden(message.into())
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
    fn capability_check_enforces_forbidden_for_modules() {
        let modules = vec![
            test_mod("local/with-cap", vec!["storage:self"]),
            test_mod("local/without-cap", vec!["agent.read"]),
            test_mod("local/wildcard-cap", vec!["storage:*"]),
            test_mod("local/rpc-only", vec!["rpc:self"]),
        ];
        assert!(ensure_module_storage_capability(&modules, "local/with-cap").is_ok());
        assert!(ensure_module_storage_capability(&modules, "local/wildcard-cap").is_ok());

        let denied = ensure_module_storage_capability(&modules, "local/without-cap").unwrap_err();
        assert_eq!(denied.code(), "forbidden");

        let denied2 = ensure_module_storage_capability(&modules, "local/rpc-only").unwrap_err();
        assert_eq!(denied2.code(), "forbidden");

        let unknown = ensure_module_storage_capability(&modules, "local/other").unwrap_err();
        assert_eq!(unknown.code(), "forbidden");
    }
}
