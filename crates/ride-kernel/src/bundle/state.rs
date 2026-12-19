//! `modules/<storage_key>/state.json`: everything the host remembers about an
//! installed module package that is not in the published artifact.
//!
//! `module.json` is the publisher's metadata. It must stay untouched so an
//! upgrade replaces it cleanly, while `disabled`, approvals, and origin live
//! here above `sandboxes/` where the guest cannot read or alter them.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::wasm::DangerousPermission;

/// The `format` this module reads and writes. A file with another number is
/// from a future or legacy daemon: refused rather than guessed at.
pub const STATE_FORMAT: u32 = 2;

/// Whether a module package is static (OCI/binary) or live-reloaded from a dev server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleKind {
    #[default]
    Static,
    Live,
}

/// Where a module package came from, for listings and upgrades.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BundleSource {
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
    /// Subscribed to a live development server that pushes change signals over WS.
    Live {
        /// Normalized HTTP(S) base URL of the live module server (`/.ride/live.json`, `/.ride/events`).
        url: String,
    },
}

impl BundleSource {
    pub fn module_kind(&self) -> ModuleKind {
        match self {
            Self::Binary | Self::Oci { .. } => ModuleKind::Static,
            Self::Live { .. } => ModuleKind::Live,
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self, Self::Live { .. })
    }

    pub fn live_url(&self) -> Option<&str> {
        match self {
            Self::Live { url } => Some(url.as_str()),
            _ => None,
        }
    }
}

pub(super) fn default_explicit() -> bool {
    true
}

/// Host-side record of one installed OCI module package (`STATE_FORMAT = 2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleState {
    pub format: u32,
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub disabled: bool,
    /// `true` when installed directly by the user; `false` when pulled as a dependency.
    #[serde(default = "default_explicit")]
    pub explicit: bool,
    /// Dangerous permissions approved by the user for this module.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_permissions: Vec<DangerousPermission>,
    #[serde(default)]
    pub source: BundleSource,
    #[serde(default)]
    pub installed_at: String,
    /// Why activation failed when it last tried to start.
    #[serde(default)]
    pub last_error: Option<String>,
}

impl BundleState {
    pub fn new(id: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            format: STATE_FORMAT,
            id: id.into(),
            version: version.into(),
            disabled: false,
            explicit: true,
            approved_permissions: Vec::new(),
            source: BundleSource::default(),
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
            BundleState::load(&path)
                .expect("missing reads as none")
                .is_none()
        );
        let mut state = BundleState::new("local/hello-bundle", "0.4.0");
        state.approved_permissions.push(DangerousPermission::HostFs);
        state.save(&path).expect("state saves");
        let read = BundleState::load(&path)
            .expect("state loads")
            .expect("state exists");
        assert_eq!(read, state);
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_approvals_omit_optional_fields() {
        let dir = scratch("omit-empty");
        let path = dir.join("state.json");
        let state = BundleState::new("local/hello-bundle", "0.4.0");
        state.save(&path).expect("state saves");
        let raw = std::fs::read_to_string(&path).expect("state reads");
        assert!(!raw.contains("approved_permissions"), "{raw}");
        let read = BundleState::load(&path)
            .expect("state loads")
            .expect("state exists");
        assert!(read.approved_permissions.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_oci_source_round_trips_through_state() {
        let dir = scratch("oci-source");
        let path = dir.join("state.json");
        let mut state = BundleState::new("ghcr.io/ride-ai/ride-agent", "0.4.0");
        state.source = BundleSource::Oci {
            reference: "ghcr.io/ride-ai/ride-agent:0.4.0".into(),
            digest: "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                .into(),
            config_digest:
                "sha256:2222222222222222222222222222222222222222222222222222222222222222".into(),
            metadata_digest:
                "sha256:4444444444444444444444444444444444444444444444444444444444444444".into(),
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
        std::fs::write(&path, r#"{"format":3,"id":"local/x","version":"1"}"#).expect("write");
        let err = BundleState::load(&path).expect_err("a legacy format is refused");
        assert!(err.contains("state format 3"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_flag_round_trips_and_legacy_defaults_to_true() {
        let dir = scratch("explicit");
        let path = dir.join("state.json");
        let mut dep_state = BundleState::new("local/dep-mod", "0.1.0");
        dep_state.explicit = false;
        dep_state.save(&path).expect("save dep state");
        let read = BundleState::load(&path)
            .expect("load dep state")
            .expect("state exists");
        assert!(!read.explicit);

        std::fs::write(
            &path,
            r#"{"format":2,"id":"local/legacy-mod","version":"0.1.0"}"#,
        )
        .expect("write legacy");
        let legacy = BundleState::load(&path)
            .expect("load legacy")
            .expect("legacy exists");
        assert!(legacy.explicit);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_source_round_trips_and_derives_module_kind() {
        let dir = scratch("live-source");
        let path = dir.join("state.json");

        let mut state = BundleState::new("local/live-mod", "0.1.0");
        assert_eq!(state.source.module_kind(), ModuleKind::Static);
        state.source = BundleSource::Live {
            url: "http://127.0.0.1:17440".into(),
        };
        assert_eq!(state.source.module_kind(), ModuleKind::Live);
        assert!(state.source.is_live());
        assert_eq!(state.source.live_url(), Some("http://127.0.0.1:17440"));

        state.save(&path).expect("save live state");
        let raw = std::fs::read_to_string(&path).expect("read live state");
        assert!(raw.contains("\"kind\": \"live\""), "{raw}");
        let read = BundleState::load(&path).expect("load").expect("exists");
        assert_eq!(read, state);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
