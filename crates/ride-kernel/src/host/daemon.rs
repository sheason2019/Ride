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

use super::{DEFAULT_PORT, RidePaths};
use crate::wasm::BusError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonConfig {
    pub home: PathBuf,
    /// A workspace config a caller supplies for a fresh boot. `None` means
    /// "leave the file on disk alone" — the normal case, where the guest reads
    /// `<home>/config.json` itself. The kernel carries no business schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
    /// A bundle directory to mount directly instead of the installed bundles:
    /// the development override. `None` in production, where bundles are on disk.
    #[serde(skip)]
    pub bundle_dir: Option<PathBuf>,
    pub bind: std::net::IpAddr,
    pub port: u16,
    /// The secret a remote caller proves itself with. Absent from what a guest
    /// is handed: the gate admits it, and no module may see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_secret: Option<String>,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            home: RidePaths::default().root().to_path_buf(),
            config: None,
            bundle_dir: None,
            bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            port: DEFAULT_PORT,
            remote_secret: None,
        }
    }
}

impl DaemonConfig {
    /// Read only `remote_secret` from `<home>/config.json`, when the file
    /// exists. The kernel neither writes a default nor carries a workspace
    /// config schema — the guest reads that file in its own `init`.
    pub fn load(home: PathBuf) -> Result<Self, DaemonError> {
        let paths = RidePaths::new(home.clone());
        let path = paths.config();
        let remote_secret = match std::fs::read_to_string(&path) {
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => return Err(DaemonError::Io(err)),
            Ok(raw) => {
                let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                let val: Value =
                    serde_json::from_str(stripped).map_err(|e| DaemonError::ConfigParse {
                        path: path.clone(),
                        message: e.to_string(),
                    })?;
                val.as_object()
                    .and_then(|obj| obj.get("remote_secret"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            }
        };
        Ok(Self {
            home,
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
