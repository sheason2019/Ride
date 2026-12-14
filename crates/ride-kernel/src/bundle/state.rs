//! `bundles/<name>/state.json`: everything the host remembers about a bundle
//! that is not in the published artifact.
//!
//! `bundle.json` is the publisher's file. It has to stay byte-identical to
//! what was signed and hashed, and an upgrade replaces it wholesale, so
//! `enabled` cannot live there (a host edit would change the artifact's hash)
//! and would not survive (the replace would drop it). This file is the host's
//! half, and it sits above `data/` — the guest's only preopen is
//! `bundles/<name>/data`, so a bundle can neither read nor rewrite the record
//! of what it was allowed to do.
//!
//! Writing is `temp` + `rename` within the same directory, so a reader either
//! sees the previous file or the next one.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::wasm::DangerousPermission;

/// The `format` this module reads and writes. A file with another number is
/// from a future or legacy daemon: refused rather than guessed at.
pub const STATE_FORMAT: u32 = 2;

/// Where a bundle came from, for the listing and for a later upgrade to know
/// what it is upgrading from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BundleSource {
    /// An OCI archive the caller handed over as bytes: no origin to remember.
    #[default]
    Binary,
    /// Installed from an OCI Image Manifest v1.1 artifact or local OCI Image Layout.
    Oci {
        /// User-facing OCI reference (`ghcr.io/org/pkg:tag`) or local layout source.
        reference: String,
        /// Verified manifest digest (`sha256:<64hex>`).
        digest: String,
        /// Verified config (`bundle.json`) digest (`sha256:<64hex>`).
        config_digest: String,
        /// Previous known-good manifest digest for zero-network rollback.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_good_digest: Option<String>,
    },
}

/// The host's record of one installed bundle.
///
/// A bundle is a distribution unit; activation and dangerous permissions are
/// tracked per module. Each module runs iff its name is not in
/// `disabled_modules` *and* every dangerous permission it declares is approved
/// in `module_approvals`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleState {
    pub format: u32,
    pub name: String,
    pub version: String,
    /// Per-module dangerous permissions a user approved, keyed by module name.
    /// Each entry is a subset of what that module's manifest declares, never a
    /// superset, and cannot be widened without explicit approval.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub module_approvals: BTreeMap<String, Vec<DangerousPermission>>,
    /// The onion position of each module this bundle mounted, keyed by module
    /// name. Kept across disable/enable so re-enabling — and a restart that
    /// mounts every bundle — puts each module back where it was rather than at
    /// the end of the chain. One bundle can bring several modules, so a single
    /// order cannot preserve their relative onion position.
    #[serde(default)]
    pub module_orders: BTreeMap<String, usize>,
    /// Modules of this bundle the user switched off one by one. Orthogonal
    /// to per-module approvals: a module is active only when all of its
    /// declared dangerous permissions are approved *and* its name is not
    /// listed here. No module is exempt from this list on the host's say-so:
    /// the user may disable any single module of any bundle, essential ones
    /// included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_modules: Vec<String>,
    #[serde(default)]
    pub source: BundleSource,
    #[serde(default)]
    pub installed_at: String,
    /// Why this bundle's activation failed when it last tried to start a module.
    /// Cleared on a successful mount or batch disable.
    #[serde(default)]
    pub last_error: Option<String>,
}

impl BundleState {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            format: STATE_FORMAT,
            name: name.into(),
            version: version.into(),
            module_approvals: BTreeMap::new(),
            module_orders: BTreeMap::new(),
            disabled_modules: Vec::new(),
            source: BundleSource::default(),
            installed_at: timestamp(),
            last_error: None,
        }
    }

    /// Read one bundle's state. A missing file is `None` — an install stages
    /// it last, so its absence means "not committed" rather than "broken".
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
                "{}: incompatible state format {}, expected {STATE_FORMAT} (outdated bundle record; remove or reinstall this bundle)",
                path.display(),
                state.format
            ));
        }
        Ok(Some(state))
    }

    /// Write this state, atomically: a fully written temporary file in the
    /// same directory replaces the old one in a single `rename`.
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

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ride-bundle-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn a_state_round_trips_through_its_file() {
        let dir = scratch("round-trip");
        let path = dir.join("state.json");
        assert!(
            BundleState::load(&path)
                .expect("missing reads as none")
                .is_none()
        );
        let mut state = BundleState::new("hello-bundle", "0.2.0");
        state
            .module_approvals
            .insert("a-module".to_string(), vec![DangerousPermission::HostFs]);
        state.module_orders.insert("a-module".to_string(), 7);
        state.save(&path).expect("state saves");
        let read = BundleState::load(&path)
            .expect("state loads")
            .expect("state exists");
        assert_eq!(read, state);
        // The temporary file is gone: a rename, not a copy.
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn module_orders_keep_each_module_position_across_a_restart() {
        let dir = scratch("module-orders");
        let path = dir.join("state.json");
        let mut state = BundleState::new("multi", "0.1.0");
        state.module_orders.insert("first".to_string(), 3);
        state.module_orders.insert("second".to_string(), 7);
        state.save(&path).expect("state saves");
        let read = BundleState::load(&path)
            .expect("state loads")
            .expect("state exists");
        assert_eq!(read.module_orders.get("first"), Some(&3));
        assert_eq!(read.module_orders.get("second"), Some(&7));
        // The reported bundle order is the outermost of its modules.
        assert_eq!(read.module_orders.values().copied().min(), Some(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_module_approvals_and_disabled_modules_omit_optional_fields() {
        let dir = scratch("omit-empty");
        let path = dir.join("state.json");
        let state = BundleState::new("hello-bundle", "0.2.0");
        state.save(&path).expect("state saves");
        let raw = std::fs::read_to_string(&path).expect("state reads");
        assert!(!raw.contains("disabled_modules"), "{raw}");
        assert!(!raw.contains("module_approvals"), "{raw}");
        let read = BundleState::load(&path)
            .expect("state loads")
            .expect("state exists");
        assert!(read.disabled_modules.is_empty());
        assert!(read.module_approvals.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_modules_round_trip_through_state() {
        let dir = scratch("disabled-round-trip");
        let path = dir.join("state.json");
        let mut state = BundleState::new("hello-bundle", "0.2.0");
        state.disabled_modules = vec!["persona".to_string()];
        state.save(&path).expect("state saves");
        let read = BundleState::load(&path)
            .expect("state loads")
            .expect("state exists");
        assert_eq!(read, state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_oci_source_round_trips_through_state() {
        let dir = scratch("oci-source");
        let path = dir.join("state.json");
        let mut state = BundleState::new("ride-std", "0.1.0");
        state.source = BundleSource::Oci {
            reference: "ghcr.io/ride-ai/ride-std:0.1.0".into(),
            digest: "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                .into(),
            config_digest:
                "sha256:2222222222222222222222222222222222222222222222222222222222222222".into(),
            last_good_digest: Some(
                "sha256:3333333333333333333333333333333333333333333333333333333333333333".into(),
            ),
        };
        state.save(&path).expect("state saves");
        let read = BundleState::load(&path)
            .expect("state loads")
            .expect("state exists");
        assert_eq!(read, state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_state_from_another_format_is_refused() {
        let dir = scratch("format");
        let path = dir.join("state.json");
        std::fs::write(&path, r#"{"format":99,"name":"x","version":"1"}"#).expect("write");
        let err = BundleState::load(&path).expect_err("a future format is refused");
        assert!(err.contains("state format 99"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
