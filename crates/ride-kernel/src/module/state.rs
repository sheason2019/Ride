//! `modules/<storage_key>/state.json`: everything the host remembers about an
//! installed module package that is not in the published artifact.
//!
//! `module.json` is the publisher's metadata. It must stay untouched so an
//! upgrade replaces it cleanly, while `disabled`, permission grants, and origin
//! live here above `sandboxes/` where the guest cannot read or alter them.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::permissions::PermissionGrants;

/// The `format` this module reads and writes. A file with another number is
/// from a future or legacy central: refused rather than guessed at.
pub const STATE_FORMAT: u32 = 4;

/// Where a module package came from, for listings and upgrades.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModuleSource {
    /// An OCI archive the caller handed over as bytes: no remote origin.
    #[default]
    Binary,
    /// Installed from an OCI Image Manifest v1.1 artifact or local OCI Image Layout.
    Oci {
        /// Canonical user-facing OCI reference (`ghcr.io/org/pkg:tag`) or local layout source.
        reference: String,
        /// Verified manifest digest (`sha256:<64hex>`).
        digest: String,
        /// Verified config (`application/vnd.wasm.config.v0+json`) digest (`sha256:<64hex>`).
        config_digest: String,
        /// Verified Ride module metadata (`application/vnd.ride.module.v1+json`) digest (`sha256:<64hex>`).
        #[serde(default, skip_serializing_if = "String::is_empty")]
        metadata_digest: String,
        /// Previous known-good manifest digest for zero-network rollback.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_good_digest: Option<String>,
    },
}

pub(super) fn default_explicit() -> bool {
    true
}

/// Host-side record of one installed OCI module package (`STATE_FORMAT = 3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleState {
    pub format: u32,
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub disabled: bool,
    /// `true` when installed directly by the user; `false` when pulled as a dependency.
    #[serde(default = "default_explicit")]
    pub explicit: bool,
    /// Persisted user permission decisions keyed by canonical `<origin>:<name>`.
    #[serde(default, skip_serializing_if = "PermissionGrants::is_empty")]
    pub permission_grants: PermissionGrants,
    #[serde(default)]
    pub source: ModuleSource,
    #[serde(default)]
    pub installed_at: String,
    /// Why activation failed when it last tried to start.
    #[serde(default)]
    pub last_error: Option<String>,
}

impl ModuleState {
    pub fn new(id: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            format: STATE_FORMAT,
            id: id.into(),
            version: version.into(),
            disabled: false,
            explicit: true,
            permission_grants: PermissionGrants::new(),
            source: ModuleSource::default(),
            installed_at: timestamp(),
            last_error: None,
        }
    }

    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("{}: {err}", path.display())),
        };
        let state: Self =
            serde_json::from_str(&raw).map_err(|err| format!("{}: {err}", path.display()))?;
        if state.format != STATE_FORMAT {
            return Err(format!(
                "{}: incompatible state format {}, expected {STATE_FORMAT} (outdated module record; remove or reinstall this package)",
                path.display(),
                state.format
            ));
        }
        Ok(Some(state))
    }

    /// Loads an existing state record during install/inspection, discarding
    /// strictly older (`format < STATE_FORMAT`) legacy records so reinstalling
    /// over an outdated record succeeds while I/O errors, corrupt JSON, and
    /// future (`format > STATE_FORMAT`) records still fail closed.
    pub fn load_for_reinstall(path: &Path) -> Result<Option<Self>, String> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("{}: {err}", path.display())),
        };
        let value: serde_json::Value =
            serde_json::from_str(&raw).map_err(|err| format!("{}: {err}", path.display()))?;
        if value
            .get("format")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|fmt| fmt < u64::from(STATE_FORMAT))
        {
            return Ok(None);
        }
        let state: Self =
            serde_json::from_value(value).map_err(|err| format!("{}: {err}", path.display()))?;
        if state.format != STATE_FORMAT {
            return Err(format!(
                "{}: incompatible state format {}, expected {STATE_FORMAT} (unsupported future module record)",
                path.display(),
                state.format
            ));
        }
        Ok(Some(state))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let raw = serde_json::to_string_pretty(self).map_err(|err| err.to_string())?;
        let parent = path
            .parent()
            .ok_or_else(|| format!("{}: state has no parent directory", path.display()))?;
        std::fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, format!("{raw}\n"))
            .map_err(|err| format!("{}: {err}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|err| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {err}", path.display())
        })
    }
}

fn timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foundation::VIRTUAL_HOST_FS;
    use crate::permissions::PermissionDecision;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ride-module-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn a_state_round_trips_through_its_file() {
        let dir = scratch("round-trip");
        let path = dir.join("state.json");
        assert!(
            ModuleState::load(&path)
                .expect("missing reads as none")
                .is_none()
        );
        let mut state = ModuleState::new("local/hello-module", "0.4.0");
        state
            .permission_grants
            .insert(VIRTUAL_HOST_FS.into(), PermissionDecision::Allow);
        state.save(&path).expect("state saves");
        let read = ModuleState::load(&path)
            .expect("state loads")
            .expect("state exists");
        assert_eq!(read, state);
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_grants_omit_optional_fields() {
        let dir = scratch("omit-empty");
        let path = dir.join("state.json");
        let state = ModuleState::new("local/hello-module", "0.4.0");
        state.save(&path).expect("state saves");
        let raw = std::fs::read_to_string(&path).expect("state reads");
        assert!(!raw.contains("permission_grants"), "{raw}");
        let read = ModuleState::load(&path)
            .expect("state loads")
            .expect("state exists");
        assert!(read.permission_grants.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_state_from_another_format_is_refused() {
        let dir = scratch("format");
        let path = dir.join("state.json");
        std::fs::write(&path, r#"{"format":2,"id":"local/x","version":"1"}"#).expect("write");
        let err = ModuleState::load(&path).expect_err("a legacy format is refused");
        assert!(err.contains("state format 2"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_for_reinstall_discards_legacy_and_rejects_future_or_corrupt() {
        let dir = scratch("reinstall");
        let path = dir.join("state.json");

        std::fs::write(
            &path,
            r#"{"format":1,"id":"local/x","version":"1","approved":["host_fs"]}"#,
        )
        .expect("write legacy");
        assert!(
            ModuleState::load_for_reinstall(&path)
                .expect("legacy format resets on reinstall")
                .is_none()
        );

        std::fs::write(&path, r#"{"format":99,"id":"local/x","version":"1"}"#)
            .expect("write future");
        let err = ModuleState::load_for_reinstall(&path).expect_err("future format refused");
        assert!(err.contains("state format 99"), "{err}");

        std::fs::write(&path, "{ not json").expect("write corrupt");
        ModuleState::load_for_reinstall(&path).expect_err("corrupt json refused");

        let current = ModuleState::new("local/x", "1.0.0");
        current.save(&path).expect("save current");
        assert_eq!(
            ModuleState::load_for_reinstall(&path)
                .expect("current format loads")
                .as_ref(),
            Some(&current)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
