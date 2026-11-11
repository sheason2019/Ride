//! Daemon lifecycle handle: claims `daemon.lock`, loads `ride_std.wasm` onto
//! `ride-kernel`, opens the workspace inside Wasm, and serves HTTP + WebSocket
//! over the kernel bus.

use crate::daemon::config::RidePaths;
use crate::daemon::http::Failure;
use crate::daemon::{DEFAULT_PORT, DaemonConfig, local_url};
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceOpenInit {
    pub config: DaemonConfig,
    pub machine_code: String,
    pub host_os: String,
    pub host_arch: String,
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

    #[error(transparent)]
    Config(#[from] crate::daemon::config::ConfigError),

    #[error(transparent)]
    Workspace(#[from] crate::runtime::error::RideError),

    #[error(transparent)]
    Credential(#[from] crate::daemon::credential::CredentialError),

    #[error("failed to bind {addr}: {message}")]
    Bind { addr: SocketAddr, message: String },

    #[error("wasm runtime error: {0}")]
    Wasm(String),
}

impl From<DaemonError> for Failure {
    fn from(err: DaemonError) -> Self {
        match err {
            DaemonError::Config(source) => Failure::from(source),
            DaemonError::Workspace(source) => Failure::from(&source),
            DaemonError::Credential(source) => Failure::new("credential", source.to_string()),
            DaemonError::Bind { addr, message } => {
                Failure::new("daemon_bind", message).with_detail(addr.to_string())
            }
            DaemonError::AlreadyRunning(pid) => {
                let message = match pid {
                    Some(pid) => {
                        format!("ride daemon is already running (pid {pid}); stop it first")
                    }
                    None => "ride daemon is already running; stop it first".to_string(),
                };
                let failure = Failure::new("daemon_running", message);
                match pid {
                    Some(pid) => failure.with_detail(pid.to_string()),
                    None => failure,
                }
            }
            DaemonError::Wasm(message) => Failure::new("daemon_wasm", message),
            DaemonError::Io(source) => Failure::new("daemon_io", source.to_string()),
        }
    }
}

pub struct Daemon {
    /// Server handle goes BEFORE `_claim` so Rust's field-drop order aborts the
    /// HTTP/Wasm server before releasing the `daemon.lock` file lock.
    server: Box<dyn Any + Send + Sync>,
    _claim: Box<dyn Any + Send + Sync>,
    pub port: u16,
}

#[derive(Serialize, Deserialize)]
struct Holder {
    pid: u32,
    url: Option<String>,
}

pub fn find_ride_std_wasm(home: &Path) -> Result<Vec<u8>, DaemonError> {
    let mut candidates = Vec::new();
    if let Some(explicit) = std::env::var_os("RIDE_STD_WASM") {
        candidates.push(PathBuf::from(explicit));
    }
    candidates.push(home.join("bundle/kernel/ride_std.wasm"));
    candidates.push(home.join("modules/ride_std.wasm"));
    if let Some(workspace_root) = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
    {
        candidates.push(workspace_root.join("target/wasm32-wasip2/release/ride_std.wasm"));
        candidates.push(workspace_root.join("target/wasm32-wasip2/debug/ride_std.wasm"));
    }
    for path in &candidates {
        if let Ok(bytes) = std::fs::read(path) {
            return Ok(bytes);
        }
    }
    Err(DaemonError::Wasm(format!(
        "ride_std.wasm not found in any candidate path ({candidates:?}); run `cargo build --release -p ride-std --target wasm32-wasip2` first"
    )))
}

impl Daemon {
    pub async fn new(config: DaemonConfig) -> Result<Self, DaemonError> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = config;
            Err(DaemonError::Wasm(
                "Daemon::new is a native host operation".into(),
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let paths = RidePaths::new(config.home.clone());
            let claim = Self::acquire_claim(&paths)?;
            std::fs::create_dir_all(paths.root())?;

            let wasm_bytes = find_ride_std_wasm(paths.root())?;
            let addr = SocketAddr::new(config.bind, config.port);
            let init = WorkspaceOpenInit {
                config,
                machine_code: ride_kernel::host::host_machine_code(),
                host_os: std::env::consts::OS.into(),
                host_arch: std::env::consts::ARCH.into(),
            };
            let init_json =
                serde_json::to_vec(&init).map_err(|e| DaemonError::Wasm(e.to_string()))?;
            let server = ride_kernel::host::serve_wasm_daemon(
                &wasm_bytes,
                ride_kernel::Frame::new("workspace.open", init_json),
                addr,
            )
            .await
            .map_err(|err| {
                if err.starts_with("bind ") {
                    DaemonError::Bind { addr, message: err }
                } else {
                    DaemonError::Wasm(err)
                }
            })?;

            Self::record(&paths.daemon_holder(), Some(&local_url(server.port)));
            Ok(Self {
                port: server.port,
                server: Box::new(server),
                _claim: claim,
            })
        }
    }

    pub fn server_handle(&self) -> &(dyn Any + Send + Sync) {
        &*self.server
    }

    pub fn running_url(paths: &RidePaths) -> Option<String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = paths;
            None
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if ride_kernel::host::is_file_locked(&paths.daemon_lock()) {
                Self::read_holder(&paths.daemon_holder())?.url
            } else {
                None
            }
        }
    }

    pub async fn embedded() -> Result<String, DaemonError> {
        Self::embedded_in(&RidePaths::default()).await
    }

    pub async fn embedded_in(paths: &RidePaths) -> Result<String, DaemonError> {
        static EMBEDDED: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = EMBEDDED.lock().await;
        if let Some(url) = Self::running_url(paths) {
            return Ok(url);
        }
        let mut config = DaemonConfig::load(paths.root().to_path_buf())?;
        if let Some(port) = Self::last_port(paths) {
            config.port = port;
        }
        let started = match Self::new(config.clone()).await {
            Err(DaemonError::Bind { .. }) if config.port != DEFAULT_PORT => {
                Self::new(DaemonConfig {
                    port: DEFAULT_PORT,
                    ..config
                })
                .await
            }
            other => other,
        };
        match started {
            Ok(daemon) => {
                let url = local_url(daemon.port);
                std::mem::forget(daemon);
                Ok(url)
            }
            Err(DaemonError::AlreadyRunning(_)) => {
                if let Some(url) = Self::running_url(paths) {
                    return Ok(url);
                }
                Err(DaemonError::AlreadyRunning(None))
            }
            Err(err) => Err(err),
        }
    }

    fn last_port(paths: &RidePaths) -> Option<u16> {
        let url = Self::read_holder(&paths.daemon_holder())?.url?;
        url.rsplit_once(':')?.1.parse().ok()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn acquire_claim(paths: &RidePaths) -> Result<Box<dyn Any + Send + Sync>, DaemonError> {
        std::fs::create_dir_all(paths.root())?;
        match ride_kernel::host::acquire_exclusive_lock(&paths.daemon_lock())? {
            Ok(claim) => {
                let _ = std::fs::remove_file(paths.daemon_holder());
                Ok(Box::new(claim))
            }
            Err(()) => {
                let pid = Self::read_holder(&paths.daemon_holder()).map(|h| h.pid);
                Err(DaemonError::AlreadyRunning(pid))
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn record(path: &Path, url: Option<&str>) {
        let holder = Holder {
            pid: std::process::id(),
            url: url.map(str::to_string),
        };
        if let Ok(body) = serde_json::to_string(&holder) {
            let _ = std::fs::write(path, body);
        }
    }

    fn read_holder(path: &Path) -> Option<Holder> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }
}
