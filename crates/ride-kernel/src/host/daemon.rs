//! How a daemon runs and which one is running: its config, the errors a boot
//! can fail with, and the handle a started daemon keeps until it stops.
//!
//! The home a daemon serves is a directory. Two processes servicing one home
//! would each swap the engine out from under the other, so [the lock](
//! super::lock) decides who is the daemon; the holder file this module writes
//! is what a caller reads to find the port.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::PathBuf;

use super::engine::Engine;
use super::{DEFAULT_PORT, RidePaths};
use crate::wasm::BusError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonConfig {
    pub home: PathBuf,
    #[serde(default = "default_config_object")]
    pub config: Value,
    pub bind: std::net::IpAddr,
    pub port: u16,
    /// The secret a remote caller proves itself with. Absent from what a guest
    /// is handed: the gate admits it, and no module may see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_secret: Option<String>,
}

fn default_config_object() -> Value {
    serde_json::json!({})
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            home: RidePaths::default().root().to_path_buf(),
            config: default_config_object(),
            bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            port: DEFAULT_PORT,
            remote_secret: None,
        }
    }
}

impl DaemonConfig {
    pub fn load(home: PathBuf) -> Result<Self, DaemonError> {
        let paths = RidePaths::new(home.clone());
        let path = paths.config();
        let (config, remote_secret) = match std::fs::read_to_string(&path) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let default_body = "{\n  \"providers\": {}\n}\n";
                std::fs::create_dir_all(&home)?;
                std::fs::write(&path, default_body)?;
                (serde_json::json!({ "providers": {} }), None)
            }
            Err(err) => return Err(DaemonError::Io(err)),
            Ok(raw) => {
                let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                let mut val: Value =
                    serde_json::from_str(stripped).map_err(|e| DaemonError::ConfigParse {
                        path: path.clone(),
                        message: e.to_string(),
                    })?;
                let secret = val
                    .as_object_mut()
                    .and_then(|obj| obj.remove("remote_secret"))
                    .and_then(|v| v.as_str().map(str::to_string))
                    .filter(|s| !s.is_empty());
                (val, secret)
            }
        };
        Ok(Self {
            home,
            config,
            remote_secret,
            ..Self::default()
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(
        "ride daemon is already running{}; stop it first",
        .0.map(|pid| format!(" (pid {pid})")).unwrap_or_default()
    )]
    AlreadyRunning(Option<u32>),

    #[error("invalid {}: {message}", .path.display())]
    ConfigParse { path: PathBuf, message: String },

    #[error("failed to bind {addr}: {message}")]
    Bind { addr: SocketAddr, message: String },

    #[error("wasm runtime error: {0}")]
    Wasm(String),
}

impl From<DaemonError> for BusError {
    fn from(err: DaemonError) -> Self {
        match err {
            DaemonError::ConfigParse { path, message } => {
                BusError::new("config_parse", message).with_detail(path.display().to_string())
            }
            DaemonError::Bind { addr, message } => {
                BusError::new("daemon_bind", message).with_detail(addr.to_string())
            }
            DaemonError::AlreadyRunning(pid) => {
                let message = format!(
                    "ride daemon is already running{}; stop it first",
                    pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default()
                );
                let failure = BusError::new("daemon_running", message);
                match pid {
                    Some(pid) => failure.with_detail(pid.to_string()),
                    None => failure,
                }
            }
            DaemonError::Wasm(message) => BusError::new("daemon_wasm", message),
            DaemonError::Io(source) => BusError::new("daemon_io", source.to_string()),
        }
    }
}

/// The engine identity carried in an open context's `state` bag, when the
/// caller put one there.
pub(super) fn engine_identity_from_state(
    state: &[(String, String)],
) -> Option<crate::wasm::EngineIdentity> {
    let read = |key: &str| {
        state
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    };
    // The source is what makes an identity: a kernel too old to name one, or a
    // caller that filled no state, leaves it out. Path is optional detail.
    Some(crate::wasm::EngineIdentity {
        source: read("engine.source")?,
        path: read("engine.path").unwrap_or_default(),
    })
}

/// The `(key, value)` pairs that name the engine in the open context, for
/// `engine_identity_from_state` to read back on the far side of the guest
/// boundary. Kept as strings on purpose: the bag is a list of string pairs,
/// and a typed channel would make every future field a WIT contract change.
pub(super) fn engine_state(engine: &Engine) -> Vec<(String, String)> {
    vec![
        ("engine.source".to_string(), engine.source.to_string()),
        ("engine.path".to_string(), engine.path.clone()),
    ]
}
