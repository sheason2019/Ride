//! A started daemon: the claim it holds, the server it serves, and the
//! holder file a caller reads to find its port.
//!
//! The drop order is the whole of the shutdown contract — the server goes
//! before the claim, so a successor booting at that instant waits for the old
//! one to release rather than racing it.

use serde::{Deserialize, Serialize};
use std::fs::File;
use std::net::SocketAddr;
use std::path::Path;

use super::daemon::{DaemonConfig, DaemonError};
use super::lock::{acquire_exclusive_lock, is_file_locked};
use super::{
    DEFAULT_PORT, HostedWasmServer, RidePaths, bundle_engine, local_url, serve_daemon_with_auth,
};
use crate::wasm::Orchestrator;

#[derive(Serialize, Deserialize)]
struct Holder {
    pid: u32,
    url: Option<String>,
}

/// Native daemon process claim and Wasm server host.
pub struct Daemon {
    /// Server handle is declared BEFORE `_claim` so dropping `Daemon` aborts the
    /// HTTP/Wasm server before releasing the `daemon.lock` file lock.
    server: HostedWasmServer,
    _claim: File,
    pub port: u16,
}

impl Daemon {
    pub async fn new(mut config: DaemonConfig) -> Result<Self, DaemonError> {
        let paths = RidePaths::new(config.home.clone());
        let claim = Self::acquire_claim(&paths)?;
        std::fs::create_dir_all(paths.root())?;

        let engine = bundle_engine(Some(paths.root())).map_err(DaemonError::Wasm)?;
        let modules = engine.modules();
        let addr = SocketAddr::new(config.bind, config.port);
        // The guest opens its workspace from `<home>/config.json` in its
        // unparameterised `init()`. Write the config this boot was given there
        // first, keeping the kernel's secret out of what the guest reads, and
        // take the secret for the gate itself.
        let remote_secret = config.remote_secret.take();
        let config_file = paths.root().join("config.json");
        if !config_file.exists() || !config.config.is_null() {
            if let Some(parent) = config_file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut body = serde_json::to_string_pretty(&config.config)
                .map_err(|err| DaemonError::Wasm(err.to_string()))?;
            if let Some(secret) = &remote_secret {
                let mut value = config.config.clone();
                if let Some(object) = value.as_object_mut() {
                    object.insert(
                        "remote_secret".into(),
                        serde_json::Value::String(secret.clone()),
                    );
                }
                body = serde_json::to_string_pretty(&value)
                    .map_err(|err| DaemonError::Wasm(err.to_string()))?;
            }
            std::fs::write(&config_file, body)?;
        }

        let server = serve_daemon_with_auth(modules, addr, &paths, remote_secret)
            .await
            .map_err(|err| {
                if err.starts_with("bind ") {
                    DaemonError::Bind { addr, message: err }
                } else {
                    DaemonError::Wasm(err)
                }
            })?;

        let port = server.port;
        Self::record(&paths.daemon_holder(), Some(&local_url(port)));
        Ok(Self {
            server,
            _claim: claim,
            port,
        })
    }

    pub fn orchestrator(&self) -> &Orchestrator {
        &self.server.orchestrator
    }

    pub fn running_url(paths: &RidePaths) -> Option<String> {
        if is_file_locked(&paths.daemon_lock()) {
            Self::read_holder(&paths.daemon_holder())?.url
        } else {
            None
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
        // The daemon that just let go of the claim may still hold the port for
        // a moment while its server task winds down; wait for it to release
        // before booting a successor, so the retry stays cheap.
        if config.port != 0 {
            let mut waited = std::time::Duration::ZERO;
            while waited < std::time::Duration::from_secs(5) {
                match tokio::net::TcpListener::bind((config.bind, config.port)).await {
                    Ok(probe) => {
                        drop(probe);
                        break;
                    }
                    Err(_) => {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        waited += std::time::Duration::from_millis(50);
                    }
                }
            }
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

    pub(crate) fn last_port(paths: &RidePaths) -> Option<u16> {
        let url = Self::read_holder(&paths.daemon_holder())?.url?;
        url.rsplit_once(':')?.1.parse().ok()
    }

    fn acquire_claim(paths: &RidePaths) -> Result<File, DaemonError> {
        std::fs::create_dir_all(paths.root())?;
        match acquire_exclusive_lock(&paths.daemon_lock())? {
            Ok(claim) => {
                let _ = std::fs::remove_file(paths.daemon_holder());
                Ok(claim)
            }
            Err(()) => {
                let pid = Self::read_holder(&paths.daemon_holder()).map(|h| h.pid);
                Err(DaemonError::AlreadyRunning(pid))
            }
        }
    }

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
