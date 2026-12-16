//! Unified isomorphic kernel runtime: one [`KernelRuntime`] boots either as
//! a Center (daemon, when `KernelConfig::remote_url` is `None`) or as a Peer
//! (client, when `KernelConfig::remote_url` is `Some(url)`).

mod cache;
mod center;
mod peer;
mod sync;

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{broadcast, watch};

use center::{CenterState, global_wasm_runtime, init_boot_modules, start_center};
use peer::{PeerState, start_peer};

pub use peer::MountedModule;
pub use sync::{BundleModulesUpdated, BundleSyncState, SyncReason, SyncedModule};

use crate::auth::ClientCredential;
use crate::bundle::channel::BundleChannel;
use crate::bundle::{BundleReport, LoaderContext, ModuleLoader};
use crate::host::{DEFAULT_PORT, RidePaths, local_url};
use crate::module_channel::{
    ModuleAddress, ModuleDispatchChannel, ModuleStreamSubscription, ScopedHttpReply,
    ScopedHttpRequest, authorize_module_call,
};
use crate::wasm::{Bus, HostExtension, KernelError, NodeRole, Orchestrator};

/// Generic flush channel broadcast to mounted peer and embedded-center modules.
pub const KERNEL_FLUSH_CHANNEL: &str = "kernel::flush";

/// Configuration for booting a [`KernelRuntime`].
///
/// `remote_url` is the sole determinant of node role:
/// - `None` => [`NodeRole::Center`] (serves HTTP/WS, manages disk bundles)
/// - `Some(url)` => [`NodeRole::Peer`] (connects to center, syncs modules into partitioned caches)
#[derive(Clone)]
pub struct KernelConfig {
    pub paths: RidePaths,
    pub remote_url: Option<String>,
    pub bind: SocketAddr,
    pub initial_config: Option<Value>,
    pub remote_secret: Option<String>,
    pub exclusive_lock: bool,
    pub credential: Option<ClientCredential>,
    pub allow_takeover: bool,
    pub extensions: Vec<Arc<dyn HostExtension>>,
}

impl Default for KernelConfig {
    fn default() -> Self {
        Self::center(RidePaths::default().root().to_path_buf())
    }
}

impl KernelConfig {
    /// Configuration for a Center (daemon) node serving `home`.
    pub fn center(home: impl Into<PathBuf>) -> Self {
        Self {
            paths: RidePaths::new(home),
            remote_url: None,
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_PORT),
            initial_config: None,
            remote_secret: None,
            exclusive_lock: false,
            credential: None,
            allow_takeover: false,
            extensions: Vec::new(),
        }
    }

    /// Reads only `remote_secret` from `<home>/config.json`, when present.
    pub fn center_from_home(home: PathBuf) -> Result<Self, KernelBootError> {
        let paths = RidePaths::new(home.clone());
        let path = paths.config();
        let remote_secret = match std::fs::read_to_string(&path) {
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => return Err(KernelBootError::Io(err)),
            Ok(raw) => {
                let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                let val: Value =
                    serde_json::from_str(stripped).map_err(|e| KernelBootError::ConfigParse {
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
        let mut cfg = Self::center(home);
        cfg.remote_secret = remote_secret;
        Ok(cfg)
    }

    /// Configuration for a Peer (client) node connecting to `remote_url`.
    pub fn peer(remote_url: impl Into<String>) -> Self {
        Self {
            paths: RidePaths::default(),
            remote_url: Some(remote_url.into()),
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_PORT),
            initial_config: None,
            remote_secret: None,
            exclusive_lock: false,
            credential: None,
            allow_takeover: true,
            extensions: Vec::new(),
        }
    }

    /// Peer configuration resolving a running local daemon URL when `url` is omitted.
    pub fn peer_local(paths: RidePaths, url: Option<String>) -> Self {
        let resolved = url
            .or_else(|| KernelRuntime::running_daemon_url(&paths))
            .unwrap_or_else(|| local_url(DEFAULT_PORT));
        Self::peer(resolved).with_paths(paths)
    }

    /// Runtime role derived solely from whether `remote_url` is set.
    pub fn role(&self) -> NodeRole {
        if self.remote_url.is_some() {
            NodeRole::Peer
        } else {
            NodeRole::Center
        }
    }

    pub fn with_paths(mut self, paths: RidePaths) -> Self {
        self.paths = paths;
        self
    }

    pub fn with_bind(mut self, bind: SocketAddr) -> Self {
        self.bind = bind;
        self
    }

    pub fn with_port(mut self, port: u16) -> Self {
        self.bind.set_port(port);
        self
    }

    pub fn with_initial_config(mut self, config: Value) -> Self {
        self.initial_config = Some(config);
        self
    }

    pub fn with_remote_secret(mut self, secret: impl Into<String>) -> Self {
        self.remote_secret = Some(secret.into());
        self
    }

    pub fn with_exclusive_lock(mut self, exclusive: bool) -> Self {
        self.exclusive_lock = exclusive;
        self
    }

    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.credential = Some(ClientCredential::Token(Arc::from(token.into())));
        self.allow_takeover = false;
        self
    }

    pub fn with_credential(mut self, credential: ClientCredential) -> Self {
        self.credential = Some(credential);
        self
    }

    pub fn with_takeover(mut self, allow: bool) -> Self {
        self.allow_takeover = allow;
        self
    }

    pub fn with_extensions(mut self, extensions: Vec<Arc<dyn HostExtension>>) -> Self {
        self.extensions = extensions;
        self
    }
}

#[derive(Debug, thiserror::Error)]
pub enum KernelBootError {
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

    #[error("peer auth error: {0}")]
    Auth(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Syncing,
    Connected { module_count: usize },
    Error { message: String },
}

impl ConnectionState {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }
}

pub(crate) struct AbortGuard(pub(crate) tokio::task::AbortHandle);

impl Drop for AbortGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) enum RuntimeMode {
    Center(CenterState),
    Peer(PeerState),
}

pub(crate) struct KernelRuntimeInner {
    pub(crate) role: NodeRole,
    pub(crate) url: String,
    pub(crate) paths: RidePaths,
    pub(crate) orchestrator: Orchestrator,
    pub(crate) bus: Bus,
    pub(crate) mode: RuntimeMode,
}

impl Drop for KernelRuntimeInner {
    fn drop(&mut self) {
        match &self.mode {
            RuntimeMode::Center(center) => {
                center.server.0.abort();
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    let orchestrator = self.orchestrator.clone();
                    runtime.spawn(async move {
                        let modules = orchestrator.bus().running_modules();
                        futures::future::join_all(modules.iter().map(|m| m.teardown())).await;
                        drop(orchestrator);
                    });
                }
            }
            RuntimeMode::Peer(_) => {
                if let Some(connections) = self.orchestrator.connections() {
                    connections.shutdown();
                }
            }
        }
    }
}

/// Unified isomorphic kernel runtime handle (Center or Peer).
#[derive(Clone)]
pub struct KernelRuntime {
    pub(crate) inner: Arc<KernelRuntimeInner>,
}

pub(crate) async fn boot_orchestrator(
    paths: &RidePaths,
    role: NodeRole,
    peer_auth: Option<(ClientCredential, bool)>,
    extensions: Vec<Arc<dyn HostExtension>>,
) -> Result<Orchestrator, String> {
    let wasm = global_wasm_runtime()?.clone().with_extensions(extensions);
    let mut loader_ctx = LoaderContext::new(wasm, paths.clone(), role);
    if let Some((cred, allow_takeover)) = &peer_auth {
        loader_ctx = loader_ctx.with_client(cred.clone(), *allow_takeover);
    }
    let loader = Arc::new(ModuleLoader::new(loader_ctx));
    let orchestrator = Orchestrator::for_role(role).with_loader(loader.clone());
    match peer_auth {
        Some((cred, allow_takeover)) => {
            orchestrator.init_connections(Some(cred), allow_takeover.then(|| paths.clone()));
            init_boot_modules(&orchestrator, false).await?;
        }
        None => {
            orchestrator.init_connections(None, None);
            if let Err(err) = loader.mount_installed(&orchestrator) {
                eprintln!("warning: {err}");
            }
            init_boot_modules(&orchestrator, true).await?;
        }
    }
    Ok(orchestrator)
}

impl KernelRuntime {
    /// Boots a [`KernelRuntime`], acting as Center when `config.remote_url` is
    /// `None` and as Peer when `config.remote_url` is `Some(...)`.
    pub async fn start(mut config: KernelConfig) -> Result<Self, KernelBootError> {
        match config.remote_url.take() {
            None => start_center(config).await,
            Some(remote_url) => start_peer(config, remote_url).await,
        }
    }

    pub fn running_daemon_url(paths: &RidePaths) -> Option<String> {
        center::running_daemon_url(paths)
    }

    pub(crate) fn last_daemon_port(paths: &RidePaths) -> Option<u16> {
        center::last_daemon_port(paths)
    }

    pub async fn ensure_embedded() -> Result<String, KernelBootError> {
        center::ensure_embedded_in(&RidePaths::default()).await
    }

    pub async fn ensure_embedded_in(paths: &RidePaths) -> Result<String, KernelBootError> {
        center::ensure_embedded_in(paths).await
    }

    pub fn embedded_orchestrator() -> Option<Orchestrator> {
        center::embedded_orchestrator()
    }

    pub fn role(&self) -> NodeRole {
        self.inner.role
    }

    pub fn port(&self) -> Option<u16> {
        match &self.inner.mode {
            RuntimeMode::Center(center) => Some(center.port),
            RuntimeMode::Peer(_) => None,
        }
    }

    pub fn url(&self) -> &str {
        &self.inner.url
    }

    pub fn orchestrator(&self) -> &Orchestrator {
        &self.inner.orchestrator
    }

    pub fn bus(&self) -> &Bus {
        &self.inner.bus
    }

    pub fn paths(&self) -> &RidePaths {
        &self.inner.paths
    }

    pub(crate) fn peer_state(&self) -> Result<&PeerState, KernelError> {
        match &self.inner.mode {
            RuntimeMode::Peer(peer) => Ok(peer),
            RuntimeMode::Center(_) => Err(KernelError::Unavailable(
                "operation is only available on peer runtime".into(),
            )),
        }
    }

    pub(crate) fn peer_credential(&self) -> Result<ClientCredential, KernelError> {
        Ok(self.peer_state()?.credential.clone())
    }

    pub fn applied_generation(&self) -> u64 {
        self.peer_state()
            .map(|p| p.applied_generation.load(Ordering::Acquire))
            .unwrap_or(0)
    }

    pub fn modules_updated(&self) -> broadcast::Receiver<BundleModulesUpdated> {
        self.peer_state()
            .expect("modules_updated is only available on peer runtime")
            .modules_updated_tx
            .subscribe()
    }

    pub fn connection_state(&self) -> watch::Receiver<ConnectionState> {
        self.peer_state()
            .expect("connection_state is only available on peer runtime")
            .connection_state
            .subscribe()
    }

    pub fn current_connection_state(&self) -> ConnectionState {
        self.peer_state()
            .map(|p| p.connection_state.borrow().clone())
            .unwrap_or(ConnectionState::Disconnected)
    }

    pub fn connection_ready(&self) -> bool {
        self.peer_state()
            .is_ok_and(|p| p.connection_state.borrow().is_ready())
    }

    /// Returns the isolated host sandbox directory for `(bundle, module)`.
    pub fn module_sandbox_for(&self, bundle: &str, module: &str) -> PathBuf {
        self.inner
            .bus
            .module_sandbox_for(bundle, module)
            .unwrap_or_else(|| self.inner.paths.module_sandbox(bundle, module))
    }

    /// Re-instantiates a synchronized peer module from its partitioned `.wasm` cache.
    pub async fn restart_module(&self, bundle: &str, module: &str) -> Result<(), KernelError> {
        let peer = self.peer_state()?;
        let Some(mounted) = peer.mounted_entry(bundle, module) else {
            return Err(KernelError::Http {
                status: 404,
                message: format!("module `{bundle}::{module}` is not mounted"),
            });
        };
        let Some(loader) = self.inner.bus.loader() else {
            return Err(KernelError::Transport(
                "client module loader unavailable".into(),
            ));
        };
        let bytes = cache::peer_blob_cas(&self.inner.paths)
            .read_verified(&mounted.wasm_sha256)
            .map_err(KernelError::Transport)?
            .ok_or_else(|| {
                KernelError::Transport(format!(
                    "cached wasm blob `{}` missing for `{bundle}::{module}`",
                    mounted.wasm_sha256
                ))
            })?;
        peer.load_or_reload(
            &self.inner.bus,
            &self.inner.paths,
            &loader,
            &mounted.peer_entry,
            mounted.assets_dir,
            &bytes,
        )
        .await?;
        Ok(())
    }

    pub fn reconnect(&self) {
        if let Some(connections) = self.inner.orchestrator.connections() {
            connections.reconnect();
        }
    }

    /// Broadcasts a generic flush signal to mounted modules and any embedded center.
    pub async fn flush(&self) {
        let _ = self
            .inner
            .bus
            .publish(
                KERNEL_FLUSH_CHANNEL,
                Some("host"),
                b"\"Flush\"".to_vec(),
                None,
            )
            .await;
        if self.role() == NodeRole::Peer
            && let Some(orch) = Self::embedded_orchestrator()
        {
            let _ = orch
                .bus()
                .publish(
                    KERNEL_FLUSH_CHANNEL,
                    Some("host"),
                    b"\"Flush\"".to_vec(),
                    None,
                )
                .await;
        }
    }

    pub fn bundle_channel(&self) -> Result<BundleChannel, KernelError> {
        self.orchestrator().bundle_channel().ok_or_else(|| {
            KernelError::Unavailable("bundle channel is only available on peer runtime".into())
        })
    }

    pub fn module_dispatch_channel(&self) -> Result<ModuleDispatchChannel, KernelError> {
        self.orchestrator()
            .module_dispatch_channel()
            .ok_or_else(|| {
                KernelError::Unavailable(
                    "module dispatch channel is only available on peer runtime".into(),
                )
            })
    }

    /// Dispatches a capability-checked scoped HTTP call from `caller` to `target`.
    pub async fn ext_http(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        request: ScopedHttpRequest,
    ) -> Result<ScopedHttpReply, KernelError> {
        authorize_module_call(caller, target, "ext_http", &self.current_modules())?;
        self.module_dispatch_channel()?
            .ext_http(caller, target, request)
            .await
    }

    /// Dispatches a capability-checked scoped RPC call from `caller` to `target`.
    pub async fn module_rpc(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        channel: &str,
        request: Value,
    ) -> Result<Value, KernelError> {
        authorize_module_call(caller, target, "module_rpc", &self.current_modules())?;
        self.module_dispatch_channel()?
            .module_rpc(caller, target, channel, request)
            .await
    }

    /// Opens a capability-checked scoped event stream subscription from `caller`
    /// to `target`.
    pub async fn subscribe_module_stream(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        channel: &str,
        filter: Option<Value>,
    ) -> Result<ModuleStreamSubscription, KernelError> {
        authorize_module_call(caller, target, "module_stream", &self.current_modules())?;
        self.module_dispatch_channel()?
            .subscribe_module_stream(caller, target, channel, filter)
            .await
    }

    pub async fn bundles_install(
        &self,
        archive: Vec<u8>,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        let report = self.bundle_channel()?.install(archive, approve).await?;
        if report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_install_url(
        &self,
        spec: &str,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        let report = self.bundle_channel()?.install_url(spec, approve).await?;
        if report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_install_path(
        &self,
        path: &str,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        let report = self.bundle_channel()?.install_path(path, approve).await?;
        if report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_upgrade(
        &self,
        name: &str,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        let report = self.bundle_channel()?.upgrade(name, approve).await?;
        if report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_rollback(&self, name: &str) -> Result<BundleReport, KernelError> {
        let report = self.bundle_channel()?.rollback(name).await?;
        if report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_set_enabled(
        &self,
        name: &str,
        enabled: bool,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        let report = self
            .bundle_channel()?
            .set_enabled(name, enabled, approve)
            .await?;
        let _ = self.sync_bundles().await;
        Ok(report)
    }

    pub async fn bundles_set_module_enabled(
        &self,
        name: &str,
        module: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let report = self
            .bundle_channel()?
            .set_module_enabled(name, module, enabled, approve)
            .await?;
        let _ = self.sync_bundles().await;
        Ok(report)
    }

    pub async fn bundles_remove(&self, name: &str, purge: bool) -> Result<Value, KernelError> {
        let value = self.bundle_channel()?.remove(name, purge).await?;
        let _ = self.sync_bundles().await;
        Ok(value)
    }

    pub async fn bus_topology(&self) -> Result<crate::wasm::BusTopology, KernelError> {
        self.bundle_channel()?.topology().await
    }

    pub async fn set_bus_order(
        &self,
        channel: &str,
        role: crate::wasm::ListenRole,
        modules: Vec<String>,
    ) -> Result<crate::wasm::BusTopology, KernelError> {
        self.bundle_channel()?
            .set_bus_order(channel, role, modules)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module_channel::{MODULE_HTTP_CHANNEL, MODULE_RPC_CHANNEL, MODULE_STREAM_CHANNEL};
    use crate::wasm::{
        BundleContext, BundlePermissions, ListenRole, ModuleManifest, WasmModule, WasmRuntime,
    };
    use std::path::Path;

    fn hello_fixture_wasm() -> Vec<u8> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-bundle");
        let artifact = dir.join("target/wasm32-wasip2/release/hello_bundle.wasm");
        if !artifact.is_file() {
            let output = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip2"])
                .output()
                .expect("cargo runs for hello-bundle fixture");
            assert!(
                output.status.success(),
                "hello-bundle failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::read(&artifact).expect("hello-bundle wasm reads")
    }

    fn prepare_center_notes_wasm(sandbox: &Path) -> Arc<WasmModule> {
        let runtime = WasmRuntime::new().expect("wasm runtime");
        let manifest = ModuleManifest::new("notes-daemon")
            .with_emit("proof")
            .with_emit("ride:kernel/bus@0.3.0")
            .with_emit(MODULE_STREAM_CHANNEL)
            .with_listen(MODULE_HTTP_CHANNEL, ListenRole::Default)
            .with_listen(MODULE_RPC_CHANNEL, ListenRole::Default)
            .with_listen("updates", ListenRole::Default)
            .with_listen("proof", ListenRole::Default);
        let ctx = BundleContext::new(
            "custom-notes",
            sandbox.to_path_buf(),
            BundlePermissions::default(),
        )
        .with_module_name("notes-daemon");
        Arc::new(
            runtime
                .prepare_module(manifest, ctx, hello_fixture_wasm())
                .expect("prepare center notes-daemon"),
        )
    }

    #[test]
    fn kernel_config_role_depends_solely_on_remote_url() {
        let center = KernelConfig::center("/tmp/center");
        assert_eq!(center.role(), NodeRole::Center);
        let peer = KernelConfig::peer("http://127.0.0.1:17433");
        assert_eq!(peer.role(), NodeRole::Peer);
    }

    #[tokio::test]
    async fn peer_boots_without_panic_when_home_has_no_bundles() {
        let dir = tempfile::tempdir().unwrap();
        let peer = KernelRuntime::start(
            KernelConfig::peer("http://127.0.0.1:1").with_paths(RidePaths::new(dir.path())),
        )
        .await
        .expect("peer boots");
        assert_eq!(peer.role(), NodeRole::Peer);
        assert!(!peer.connection_ready());
        assert!(peer.current_modules().is_empty());
    }

    async fn start_empty_daemon() -> (tempfile::TempDir, KernelRuntime) {
        let dir = tempfile::tempdir().unwrap();
        let server = KernelRuntime::start(
            KernelConfig::center(dir.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("empty daemon starts");
        assert_eq!(server.role(), NodeRole::Center);
        (dir, server)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_peer_syncs_empty_daemon_to_connected_state() {
        let (dir, server) = start_empty_daemon().await;
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_paths(RidePaths::new(dir.path())),
        )
        .await
        .expect("peer starts");
        let state = peer
            .sync_bundles()
            .await
            .expect("sync against empty daemon");
        assert_eq!(state, BundleSyncState::Ready { module_count: 0 });
        assert!(peer.connection_ready());
        assert_eq!(
            peer.current_connection_state(),
            ConnectionState::Connected { module_count: 0 }
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_peer_reports_sync_error_when_daemon_rejects_auth() {
        let (_dir, server) = start_empty_daemon().await;
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_token("invalid-token"),
        )
        .await
        .expect("peer starts");
        let mut watch = peer.sync_state();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut observed = watch.borrow().clone();
        while !matches!(observed, BundleSyncState::Error { .. }) {
            let now = tokio::time::Instant::now();
            assert!(now < deadline, "timed out in sync state {observed:?}");
            let remaining = deadline - now;
            if tokio::time::timeout(remaining, watch.changed())
                .await
                .is_ok()
            {
                observed = watch.borrow_and_update().clone();
            }
        }
        let BundleSyncState::Error { message } = observed else {
            unreachable!();
        };
        assert!(
            message.contains("401"),
            "expected HTTP 401 in sync error, got `{message}`"
        );
        assert!(matches!(
            peer.current_connection_state(),
            ConnectionState::Error { .. }
        ));
    }

    struct SeededTestEnv {
        daemon_home: tempfile::TempDir,
        _client_home: tempfile::TempDir,
        _seed_src: tempfile::TempDir,
        client_paths: RidePaths,
        server: KernelRuntime,
    }

    async fn seed_and_serve_bundle(
        bundle_json: serde_json::Value,
        files: &[(&str, &[u8])],
        sandboxes: &[(&str, &str, &str, &[u8])],
    ) -> SeededTestEnv {
        let daemon_home = tempfile::tempdir().unwrap();
        let client_home = tempfile::tempdir().unwrap();
        let seed_src = tempfile::tempdir().unwrap();

        std::fs::write(seed_src.path().join("bundle.json"), bundle_json.to_string()).unwrap();
        for (rel, content) in files {
            let dst = seed_src.path().join(rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(dst, content).unwrap();
        }

        let daemon_paths = RidePaths::new(daemon_home.path());
        let client_paths = RidePaths::new(client_home.path());
        crate::bundle::seed_bundle_from_dir(&daemon_paths, seed_src.path()).expect("seed bundle");

        for (target, bundle, module, content) in sandboxes {
            let root = if *target == "peer" {
                &client_paths
            } else {
                &daemon_paths
            };
            let sandbox = root.module_sandbox(bundle, module);
            std::fs::create_dir_all(&sandbox).unwrap();
            std::fs::write(sandbox.join("identity"), content).unwrap();
        }

        let server = KernelRuntime::start(
            KernelConfig::center(daemon_home.path())
                .with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("daemon starts");
        std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");
        SeededTestEnv {
            daemon_home,
            _client_home: client_home,
            _seed_src: seed_src,
            client_paths,
            server,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn peer_syncs_wasm_and_assets_from_daemon_into_cache() {
        let wasm = crate::bundle::test_network_listener_wasm();
        let expected_sha = crate::bundle::sha256_hex(&wasm);
        let env = seed_and_serve_bundle(
            serde_json::json!({
                "name": "assets-bundle",
                "version": "0.3.0",
                "protocol": "0.3.0",
                "modules": [{
                    "name": "assets-mod",
                    "version": "0.3.0",
                    "wasm": "mod.wasm",
                    "assets": "ui",
                    "capabilities": ["agent.read"]
                }]
            }),
            &[
                ("mod.wasm", &wasm),
                ("ui/entry.js", b"export function mount() {}"),
            ],
            &[],
        )
        .await;

        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", env.server.port().unwrap()))
                .with_paths(env.client_paths.clone()),
        )
        .await
        .expect("peer starts");
        let sync_state = peer.sync_bundles().await.expect("sync returns ok");
        assert!(peer.connection_ready());
        assert_eq!(sync_state, BundleSyncState::Ready { module_count: 1 });
        let modules = peer.current_modules();
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].bundle, "assets-bundle");
        assert_eq!(modules[0].module, "assets-mod");
        assert_eq!(modules[0].wasm_sha256, expected_sha);
        assert!(
            env.client_paths
                .client_blob_cache()
                .join(&expected_sha)
                .is_file(),
            "peer wasm must be stored in partitioned client_blob_cache"
        );
        let assets_dir = modules[0]
            .assets_dir
            .as_ref()
            .expect("assets cached on peer");
        assert!(assets_dir.starts_with(env.client_paths.client_ui_cache()));
        assert!(assets_dir.join("entry.js").is_file());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn custom_bundle_syncs_peer_wasm_assets_isolates_sandbox_and_dispatches_scoped_calls() {
        let wasm = hello_fixture_wasm();
        let env = seed_and_serve_bundle(
            serde_json::json!({
                "name": "custom-notes",
                "version": "0.3.0",
                "protocol": "0.3.0",
                "modules": [{
                    "name": "notes-client",
                    "version": "0.3.0",
                    "wasm": "notes_client.wasm",
                    "assets": "ui",
                    "capabilities": [
                        "ext_http:notes-daemon",
                        "module_rpc:notes-daemon",
                        "module_stream:notes-daemon"
                    ],
                    "listens": [
                        { "channel": MODULE_HTTP_CHANNEL, "role": "default" },
                        { "channel": KERNEL_FLUSH_CHANNEL, "role": "projector" }
                    ]
                }]
            }),
            &[
                ("notes_client.wasm", &wasm),
                ("ui/index.html", b"<html>notes</html>"),
            ],
            &[
                ("daemon", "custom-notes", "notes-daemon", b"daemon-notes-id"),
                ("peer", "custom-notes", "notes-client", b"client-notes-id"),
            ],
        )
        .await;
        let daemon_sandbox =
            RidePaths::new(env.daemon_home.path()).module_sandbox("custom-notes", "notes-daemon");
        env.server
            .orchestrator()
            .mount_and_start(prepare_center_notes_wasm(&daemon_sandbox))
            .await
            .expect("center notes wasm mounts");

        let client_sandbox = env
            .client_paths
            .module_sandbox("custom-notes", "notes-client");

        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", env.server.port().unwrap()))
                .with_paths(env.client_paths.clone()),
        )
        .await
        .expect("peer starts");
        let sync_state = peer.sync_bundles().await.expect("custom bundle syncs");
        assert_eq!(sync_state, BundleSyncState::Ready { module_count: 1 });
        assert!(peer.connection_ready());

        // Isolated per-(bundle, module) sandbox on peer.
        assert_eq!(
            peer.module_sandbox_for("custom-notes", "notes-client"),
            client_sandbox
        );
        let synced = peer.current_modules();
        assert_eq!(synced.len(), 1);
        assert_eq!(synced[0].bundle, "custom-notes");
        assert_eq!(synced[0].module, "notes-client");
        assert_eq!(synced[0].sandbox_dir, client_sandbox);
        assert!(
            synced[0]
                .assets_dir
                .as_ref()
                .is_some_and(|d| d.join("index.html").is_file())
        );

        // Generic flush invokes peer WASM inside its sandbox.
        peer.flush().await;
        assert_eq!(
            std::fs::read_to_string(client_sandbox.join("flushed")).unwrap(),
            "client-notes-id"
        );

        // Scoped ext_http -> daemon module via ModuleDispatchChannel.
        let caller = ModuleAddress::new("custom-notes", "notes-client");
        let daemon_target = ModuleAddress::new("custom-notes", "notes-daemon");
        let http_reply = peer
            .ext_http(
                &caller,
                &daemon_target,
                ScopedHttpRequest {
                    method: "GET".into(),
                    path: "/items".into(),
                    query: vec![("limit".into(), "10".into())],
                    headers: Vec::new(),
                    body: Vec::new(),
                },
            )
            .await
            .expect("scoped ext_http succeeds on daemon module");
        assert_eq!(http_reply.status, 200);
        let body_json: Value = serde_json::from_slice(&http_reply.body).unwrap();
        assert_eq!(body_json["identity"], "daemon-notes-id");
        assert_eq!(body_json["caller_bundle"], "custom-notes");
        assert_eq!(body_json["caller_module"], "notes-client");
        assert_eq!(body_json["request"]["path"], "/items");

        // Scoped ext_http -> local peer WASM module runs locally inside its sandbox.
        let client_target = ModuleAddress::new("custom-notes", "notes-client");
        let local_reply = peer
            .ext_http(
                &ModuleAddress::host(),
                &client_target,
                ScopedHttpRequest {
                    method: "POST".into(),
                    path: "/local".into(),
                    query: Vec::new(),
                    headers: Vec::new(),
                    body: b"hi".to_vec(),
                },
            )
            .await
            .expect("scoped ext_http succeeds on peer module");
        let local_json: Value = serde_json::from_slice(&local_reply.body).unwrap();
        assert_eq!(local_json["identity"], "client-notes-id");
        assert_eq!(local_json["caller_bundle"], "host");

        // Capability denial when module calls undeclared target.
        let denied = peer
            .ext_http(
                &caller,
                &client_target,
                ScopedHttpRequest {
                    method: "GET".into(),
                    path: "/secret".into(),
                    query: Vec::new(),
                    headers: Vec::new(),
                    body: Vec::new(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(denied.status(), Some(403));

        // Scoped module_rpc -> daemon module.
        let rpc_reply = peer
            .module_rpc(
                &caller,
                &daemon_target,
                MODULE_RPC_CHANNEL,
                serde_json::json!({ "ping": 42 }),
            )
            .await
            .expect("scoped module_rpc succeeds");
        assert_eq!(rpc_reply["identity"], "daemon-notes-id");
        assert_eq!(rpc_reply["request"]["ping"], 42);

        // Scoped subscribe_module_stream receives event emitted on kernel::module_stream.
        let mut sub = peer
            .subscribe_module_stream(&caller, &daemon_target, "updates", None)
            .await
            .expect("subscribe_module_stream succeeds");
        let event = tokio::time::timeout(std::time::Duration::from_secs(3), sub.recv())
            .await
            .expect("stream event arrives")
            .expect("stream stays open");
        assert_eq!(event.bundle, "custom-notes");
        assert_eq!(event.module, "notes-daemon");
        assert_eq!(event.channel, "updates");
        assert_eq!(event.payload["identity"], "daemon-notes-id");
        sub.unsubscribe().await;
    }
}
