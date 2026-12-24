//! Unified isomorphic kernel runtime: one [`KernelRuntime`] boots either as
//! a Center (daemon, when `KernelConfig::remote_url` is `None`) or as a Peer
//! (client, when `KernelConfig::remote_url` is `Some(url)`).

mod center;
mod peer;
mod sync;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{broadcast, watch};

use center::{CenterState, global_wasm_runtime, init_boot_modules, start_center};
use peer::{PeerState, start_peer};

pub use crate::foundation::SyncedModule;
pub use peer::MountedModule;
pub use sync::{ModuleSyncState, ModulesUpdated, SyncReason};

use crate::auth::ClientCredential;
use crate::host::{DEFAULT_PORT, RidePaths, local_url};
use crate::module::channel::ModuleChannel;
use crate::module::{LoaderContext, ModuleLoader, ModuleReport, ModuleRpcExt};
use crate::module_channel::{ModuleAddress, ModuleStreamSubscription, authorize_module_call};
use crate::wasm::{Bus, HostExtension, KernelError, NodeRole, Orchestrator};

/// Generic flush channel broadcast to mounted peer and embedded-center modules.
pub use crate::foundation::KERNEL_FLUSH_CHANNEL;

/// Configuration for booting a [`KernelRuntime`].
///
/// `remote_url` is the sole determinant of node role:
/// - `None` => [`NodeRole::Center`] (serves Zenoh router, manages disk modules)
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
    pub connect_id: Option<String>,
    pub extensions: Vec<Arc<dyn HostExtension>>,
    pub shared_state: Option<Arc<crate::shared_state::SharedStateStore>>,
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
            connect_id: None,
            extensions: Vec::new(),
            shared_state: None,
        }
    }

    /// Reads only `remote_secret` from `<home>/config.json`, when present.
    pub fn center_from_home(home: PathBuf) -> Result<Self, KernelBootError> {
        let paths = RidePaths::new(home.clone());
        let path = paths.config();
        let obj = crate::shared_config::read_disk_object(&path).map_err(|message| {
            KernelBootError::ConfigParse {
                path: path.clone(),
                message,
            }
        })?;
        let remote_secret = obj
            .get("remote_secret")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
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
            connect_id: None,
            extensions: Vec::new(),
            shared_state: None,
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

    pub fn with_shared_state(
        mut self,
        shared_state: Arc<crate::shared_state::SharedStateStore>,
    ) -> Self {
        self.shared_state = Some(shared_state);
        self
    }

    pub fn with_connect_id(mut self, connect_id: impl Into<String>) -> Self {
        let cid = connect_id.into().trim().to_string();
        self.connect_id = (!cid.is_empty()).then_some(cid);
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
    pub(crate) shared_state: Option<Arc<crate::shared_state::SharedStateStore>>,
    pub(crate) mode: RuntimeMode,
}

impl Drop for KernelRuntimeInner {
    fn drop(&mut self) {
        match &self.mode {
            RuntimeMode::Center(center) => {
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    let center = Arc::clone(&center.center);
                    let orchestrator = self.orchestrator.clone();
                    runtime.spawn(async move {
                        center.shutdown().await;
                        let modules = orchestrator.bus().running_modules();
                        futures::future::join_all(modules.iter().map(|m| m.teardown())).await;
                        drop(orchestrator);
                    });
                }
            }
            RuntimeMode::Peer(peer_state) => {
                if let Some(peer) = peer_state.zpeer.get().cloned()
                    && let Ok(runtime) = tokio::runtime::Handle::try_current()
                {
                    runtime.spawn(async move {
                        peer.shutdown().await;
                    });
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

pub(crate) struct BootSession {
    pub(crate) session: zenoh::Session,
    pub(crate) node_seg: String,
    pub(crate) connect_id: String,
    pub(crate) network_attached: bool,
}

pub(crate) async fn boot_orchestrator(
    paths: &RidePaths,
    role: NodeRole,
    peer_auth: Option<(ClientCredential, bool)>,
    boot_session: BootSession,
    extensions: Vec<Arc<dyn HostExtension>>,
    shared_state: Option<Arc<crate::shared_state::SharedStateStore>>,
    center_auth: Option<crate::auth::AuthGate>,
) -> Result<Orchestrator, String> {
    let wasm = global_wasm_runtime()?
        .clone()
        .with_cache_dir_override(paths.cwasm_cache())
        .with_extensions(extensions);
    let mut loader_ctx = LoaderContext::new(wasm, paths.clone(), role);
    if let Some(auth) = &center_auth {
        loader_ctx = loader_ctx.with_asset_ticket(auth.asset_ticket());
    }
    let loader = Arc::new(ModuleLoader::new(loader_ctx));
    let orchestrator = Orchestrator::with_session(
        role,
        boot_session.session,
        boot_session.node_seg,
        boot_session.connect_id,
        boot_session.network_attached,
    );
    crate::module::mount_module_loader(&orchestrator, loader.clone());
    match peer_auth {
        Some(_) => {
            let store = shared_state
                .or_else(|| crate::shared_state::SharedStateStore::open(paths.state_file()).ok());
            if let Some(store) = store {
                crate::shared_state::mount_shared_state(&orchestrator, store);
            }
            init_boot_modules(&orchestrator, false).await?;
        }
        None => {
            let cfg_store = crate::shared_config::SharedConfigStore::new(paths.config());
            if let Some(auth) = center_auth {
                cfg_store.set_on_reload(move |map| {
                    let secret = map
                        .get("remote_secret")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if let Err(err) = auth.admit(secret) {
                        eprintln!("warning: failed to refresh auth secret on reload: {err}");
                    }
                });
            }
            crate::shared_config::mount_shared_config(&orchestrator, cfg_store);
            if let Some(store) = shared_state {
                crate::shared_state::mount_shared_state(&orchestrator, store);
            }
            let loader_bg = Arc::clone(&loader);
            let orch_bg = orchestrator.clone();
            match tokio::task::spawn_blocking(move || loader_bg.mount_installed(&orch_bg)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => eprintln!("warning: {err}"),
                Err(err) => return Err(format!("module mount worker failed: {err}")),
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
            RuntimeMode::Center(center) => center.port,
            RuntimeMode::Peer(_) => None,
        }
    }

    pub fn url(&self) -> &str {
        &self.inner.url
    }

    /// Returns the client-dialable HTTP(S) URL for this runtime (mapping wildcard
    /// center binds like `0.0.0.0` to loopback `127.0.0.1` / `[::1]`).
    pub fn connectable_url(&self) -> &str {
        match &self.inner.mode {
            RuntimeMode::Center(center) => &center.connectable_url,
            RuntimeMode::Peer(_) => &self.inner.url,
        }
    }

    pub fn orchestrator(&self) -> &Orchestrator {
        &self.inner.orchestrator
    }

    pub fn bus(&self) -> &Bus {
        &self.inner.bus
    }

    pub fn shared_state(&self) -> Option<&Arc<crate::shared_state::SharedStateStore>> {
        self.inner.shared_state.as_ref()
    }

    pub fn shutdown(&self) {
        if let RuntimeMode::Peer(peer) = &self.inner.mode
            && let Some(guard) = peer.sync_abort.get()
        {
            guard.0.abort();
        }
        let zpeer = self.peer_zpeer();
        let center = match &self.inner.mode {
            RuntimeMode::Center(c) => Some(Arc::clone(&c.center)),
            RuntimeMode::Peer(_) => None,
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let orch = self.inner.orchestrator.clone();
            runtime.spawn(async move {
                for id in orch.mounted_modules() {
                    if !id.starts_with("host/") {
                        let _ = orch.unmount_module(&id).await;
                    }
                }
                if let Some(p) = zpeer {
                    p.shutdown().await;
                }
                if let Some(c) = center {
                    c.shutdown().await;
                }
            });
        }
    }

    pub fn paths(&self) -> &RidePaths {
        &self.inner.paths
    }

    pub(crate) fn peer_zpeer(&self) -> Option<Arc<crate::zenoh_net::ZenohPeer>> {
        match &self.inner.mode {
            RuntimeMode::Peer(peer) => peer.zpeer.get().cloned(),
            RuntimeMode::Center(_) => None,
        }
    }

    pub(crate) fn peer_state(&self) -> Result<&PeerState, KernelError> {
        match &self.inner.mode {
            RuntimeMode::Peer(peer) => Ok(peer),
            RuntimeMode::Center(_) => Err(KernelError::Unavailable(
                "operation is only available on peer runtime".into(),
            )),
        }
    }

    pub fn applied_generation(&self) -> u64 {
        self.peer_state()
            .map(|p| p.applied_generation.load(Ordering::Acquire))
            .unwrap_or(0)
    }

    pub fn modules_updated(&self) -> broadcast::Receiver<ModulesUpdated> {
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

    /// Returns the isolated host sandbox directory for `id`.
    pub fn module_sandbox_for(&self, id: &str) -> PathBuf {
        self.inner
            .bus
            .module_sandbox_for(id)
            .unwrap_or_else(|| self.inner.paths.module_sandbox(id))
    }

    /// Re-instantiates a synchronized peer module from its partitioned `.wasm` cache.
    pub async fn restart_module(&self, id: &str) -> Result<(), KernelError> {
        let peer = self.peer_state()?;
        let Some(mounted) = peer.mounted_entry(id) else {
            return Err(KernelError::NotFound(format!(
                "module `{id}` is not mounted"
            )));
        };
        let Some(loader) = crate::module::bus_loader(&self.inner.bus) else {
            return Err(KernelError::Transport(
                "client module loader unavailable".into(),
            ));
        };
        peer.load_or_reload(
            &self.inner.bus,
            &self.inner.paths,
            &loader,
            &mounted.peer_entry,
            mounted.assets_base_url,
            None,
        )
        .await?;
        Ok(())
    }

    pub fn reconnect(&self) {
        if let Some(peer) = self.peer_zpeer() {
            peer.reconnect();
        }
    }

    /// Broadcasts a generic flush signal to mounted modules and any embedded center.
    pub async fn flush(&self) {
        flush_bus(&self.inner.bus).await;
        if self.role() == NodeRole::Peer
            && let Some(orch) = Self::embedded_orchestrator()
        {
            flush_bus(&orch.bus()).await;
        }
    }

    pub fn module_channel(&self) -> Result<ModuleChannel, KernelError> {
        let peer = self.peer_state()?;
        Ok(ModuleChannel::new(
            self.inner.bus.clone(),
            Arc::clone(&peer.module_state),
        ))
    }

    /// Dispatches a capability-checked scoped RPC call from `caller` to `target`.
    pub async fn module_rpc(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        channel: &str,
        request: Value,
    ) -> Result<Value, KernelError> {
        authorize_module_call(caller, target, "rpc", &self.current_modules())?;
        let payload =
            serde_json::to_vec(&request).map_err(|err| KernelError::internal(err.to_string()))?;
        let raw = self
            .inner
            .bus
            .request_typed(
                crate::wasm::ModuleKey::new(caller.as_str()),
                Some("local".to_string()),
                channel,
                payload,
                crate::wasm::RequestOptions {
                    node: crate::wasm::RequestNode::Auto,
                    allow_draining: false,
                    target: Some(crate::wasm::ModuleKey::new(target.as_str())),
                    timeout_ms: Some(60_000),
                },
                false,
            )
            .await?;
        if raw.is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_slice(&raw)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&raw).into_owned())))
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
        authorize_module_call(caller, target, "stream", &self.current_modules())?;
        let payload = serde_json::to_vec(&filter.unwrap_or(Value::Null))
            .map_err(|err| KernelError::internal(err.to_string()))?;
        let (responder, stream) = self
            .inner
            .bus
            .request_stream_typed(
                crate::wasm::ModuleKey::new(caller.as_str()),
                Some("local".to_string()),
                channel,
                payload,
                crate::wasm::RequestOptions {
                    node: crate::wasm::RequestNode::Auto,
                    allow_draining: false,
                    target: Some(crate::wasm::ModuleKey::new(target.as_str())),
                    timeout_ms: Some(60_000),
                },
                false,
            )
            .await?;
        Ok(ModuleStreamSubscription::new(
            responder.0,
            channel.to_string(),
            stream,
        ))
    }

    async fn sync_if_enabled(&self, report: ModuleReport) -> ModuleReport {
        if report.enabled {
            let _ = self.sync_modules().await;
        }
        report
    }

    pub async fn modules_install(
        &self,
        archive: Vec<u8>,
        approve: &[String],
    ) -> Result<ModuleReport, KernelError> {
        let report = self.module_channel()?.install(archive, approve).await?;
        Ok(self.sync_if_enabled(report).await)
    }

    pub async fn modules_install_url(
        &self,
        spec: &str,
        approve: &[String],
    ) -> Result<ModuleReport, KernelError> {
        let report = self.module_channel()?.install_url(spec, approve).await?;
        Ok(self.sync_if_enabled(report).await)
    }

    async fn sync_if_batch_enabled(
        &self,
        report: crate::module::BatchInstallReport,
    ) -> crate::module::BatchInstallReport {
        if report
            .results
            .iter()
            .any(|item| item.report.as_ref().is_some_and(|r| r.enabled))
        {
            let _ = self.sync_modules().await;
        }
        report
    }

    pub async fn modules_install_batch(
        &self,
        specs: &[String],
    ) -> Result<crate::module::BatchInstallReport, KernelError> {
        let report = self.module_channel()?.install_batch(specs).await?;
        Ok(self.sync_if_batch_enabled(report).await)
    }

    pub async fn modules_install_path(
        &self,
        path: &str,
        approve: &[String],
    ) -> Result<ModuleReport, KernelError> {
        let report = self.module_channel()?.install_path(path, approve).await?;
        Ok(self.sync_if_enabled(report).await)
    }

    pub async fn candidate_upgrade(
        &self,
        refresh: bool,
    ) -> Result<crate::module::BatchInstallReport, KernelError> {
        let report = self.module_channel()?.candidate_upgrade(refresh).await?;
        Ok(self.sync_if_batch_enabled(report).await)
    }

    pub async fn modules_rollback(&self, id: &str) -> Result<ModuleReport, KernelError> {
        let report = self.module_channel()?.rollback(id).await?;
        Ok(self.sync_if_enabled(report).await)
    }

    pub async fn modules_set_enabled(
        &self,
        id: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<ModuleReport, KernelError> {
        let report = self
            .module_channel()?
            .set_enabled(id, enabled, approve)
            .await?;
        let _ = self.sync_modules().await;
        Ok(report)
    }

    pub async fn modules_remove(&self, id: &str, purge: bool) -> Result<Value, KernelError> {
        let value = self.module_channel()?.remove(id, purge).await?;
        let _ = self.sync_modules().await;
        Ok(value)
    }
}

async fn flush_bus(bus: &crate::wasm::Bus) {
    let _ = bus
        .gather_from(
            crate::wasm::ModuleKey::host("host"),
            Some("host".to_string()),
            KERNEL_FLUSH_CHANNEL,
            b"\"Flush\"".to_vec(),
            crate::wasm::GatherOptions {
                scope: crate::wasm::GatherScope::Local,
                timeout_ms: None,
            },
        )
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wasm::{ModuleContext, ModuleManifest, ModulePermissions, WasmModule, WasmRuntime};
    use std::path::Path;

    fn hello_fixture_wasm() -> Vec<u8> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-module");
        let artifact = dir.join("target/wasm32-wasip3/release/hello_module.wasm");
        if !artifact.is_file() {
            let output = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip3"])
                .output()
                .expect("cargo runs for hello-module fixture");
            assert!(
                output.status.success(),
                "hello-module failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::read(&artifact).expect("hello-module wasm reads")
    }

    fn prepare_center_notes_wasm(sandbox: &Path) -> Arc<WasmModule> {
        let runtime = WasmRuntime::new().expect("wasm runtime");
        let manifest = ModuleManifest::new("local/notes-daemon");
        let ctx = ModuleContext::new(
            "local/notes-daemon",
            sandbox.to_path_buf(),
            ModulePermissions::default(),
        );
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn peer_boots_without_panic_when_home_has_no_modules() {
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
            .sync_modules()
            .await
            .expect("sync against empty daemon");
        assert_eq!(state, ModuleSyncState::Ready { module_count: 0 });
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
        while !matches!(observed, ModuleSyncState::Error { .. }) {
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
        let ModuleSyncState::Error { message } = observed else {
            unreachable!();
        };
        assert!(
            message.contains("unauthorized"),
            "expected unauthorized sync error, got `{message}`"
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

    async fn seed_and_serve_module(
        module_json: serde_json::Value,
        files: &[(&str, &[u8])],
        sandboxes: &[(&str, &str, &[u8])],
    ) -> SeededTestEnv {
        let daemon_home = tempfile::tempdir().unwrap();
        let client_home = tempfile::tempdir().unwrap();
        let seed_src = tempfile::tempdir().unwrap();

        std::fs::write(seed_src.path().join("module.json"), module_json.to_string()).unwrap();
        for (rel, content) in files {
            let dst = seed_src.path().join(rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(dst, content).unwrap();
        }

        let daemon_paths = RidePaths::new(daemon_home.path());
        let client_paths = RidePaths::new(client_home.path());
        crate::module::seed_module_from_dir(&daemon_paths, seed_src.path()).expect("seed module");

        for (target, id, content) in sandboxes {
            let root = if *target == "peer" {
                &client_paths
            } else {
                &daemon_paths
            };
            let sandbox = root.module_sandbox(id);
            std::fs::create_dir_all(&sandbox).unwrap();
            std::fs::write(sandbox.join("identity"), content).unwrap();
        }

        let server = KernelRuntime::start(
            KernelConfig::center(daemon_home.path())
                .with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("daemon starts");
        daemon_paths
            .copy_local_auth_to(&client_paths)
            .expect("copy local auth");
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
        let wasm = crate::module::test_network_listener_wasm();
        let expected_sha = crate::module::sha256_hex(&wasm);
        let env = seed_and_serve_module(
            serde_json::json!({
                "id": "local/assets-mod",
                "version": "0.4.0",
                "protocol": "0.1.2",
                "wasm": "mod.wasm",
                "assets": "ui",
                "capabilities": ["agent.read"]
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
        let sync_state = peer.sync_modules().await.expect("sync returns ok");
        assert!(peer.connection_ready());
        assert_eq!(sync_state, ModuleSyncState::Ready { module_count: 1 });
        let modules = peer.current_modules();
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].id, "local/assets-mod");
        assert_eq!(modules[0].wasm_sha256, expected_sha);
        assert!(
            env.client_paths
                .client_blob_cache()
                .join(&expected_sha)
                .is_file(),
            "peer wasm must be stored in partitioned client_blob_cache"
        );
        let assets_base_url = modules[0]
            .assets_base_url
            .as_ref()
            .expect("assets_base_url populated");
        let resp = reqwest::get(format!("{assets_base_url}/entry.js"))
            .await
            .expect("GET entry.js");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(resp.text().await.unwrap(), "export function mount() {}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn custom_module_syncs_peer_wasm_assets_isolates_sandbox_and_dispatches_scoped_calls() {
        let wasm = hello_fixture_wasm();
        let env = seed_and_serve_module(
            serde_json::json!({
                "id": "local/notes-client",
                "version": "0.4.0",
                "protocol": "0.1.2",
                "wasm": "notes_client.wasm",
                "assets": "ui",
                "capabilities": [
                    "rpc:local/notes-daemon",
                    "stream:local/notes-daemon"
                ],
                "listens": [
                    "local/notes-client#rpc",
                    KERNEL_FLUSH_CHANNEL
                ]
            }),
            &[
                ("notes_client.wasm", &wasm),
                ("ui/index.html", b"<html>notes</html>"),
            ],
            &[
                ("daemon", "local/notes-daemon", b"daemon-notes-id"),
                ("peer", "local/notes-client", b"client-notes-id"),
            ],
        )
        .await;
        let daemon_sandbox =
            RidePaths::new(env.daemon_home.path()).module_sandbox("local/notes-daemon");
        env.server
            .orchestrator()
            .mount_and_start(prepare_center_notes_wasm(&daemon_sandbox))
            .await
            .expect("center notes wasm mounts");

        let client_sandbox = env.client_paths.module_sandbox("local/notes-client");

        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", env.server.port().unwrap()))
                .with_paths(env.client_paths.clone()),
        )
        .await
        .expect("peer starts");
        let sync_state = peer.sync_modules().await.expect("custom module syncs");
        assert_eq!(sync_state, ModuleSyncState::Ready { module_count: 1 });
        assert!(peer.connection_ready());

        // Isolated per-module sandbox on peer.
        assert_eq!(
            peer.module_sandbox_for("local/notes-client"),
            client_sandbox
        );
        let synced = peer.current_modules();
        assert_eq!(synced.len(), 1);
        assert_eq!(synced[0].id, "local/notes-client");
        assert_eq!(synced[0].sandbox_dir, client_sandbox);
        let assets_url = synced[0]
            .assets_base_url
            .as_deref()
            .expect("assets_base_url present");
        let html = reqwest::get(format!("{assets_url}/index.html"))
            .await
            .expect("GET notes index.html");
        assert_eq!(html.status(), reqwest::StatusCode::OK);
        assert_eq!(html.text().await.unwrap(), "<html>notes</html>");

        // Generic flush invokes peer WASM inside its sandbox.
        peer.flush().await;
        assert_eq!(
            std::fs::read_to_string(client_sandbox.join("flushed")).unwrap(),
            "client-notes-id"
        );

        // Scoped module_rpc -> daemon module directly over the Zenoh bus.
        let caller = ModuleAddress::new("local/notes-client");
        let daemon_target = ModuleAddress::new("local/notes-daemon");
        let rpc_reply = peer
            .module_rpc(
                &caller,
                &daemon_target,
                "local/notes-daemon#rpc",
                serde_json::json!({ "ping": 42 }),
            )
            .await
            .expect("scoped module_rpc succeeds");
        assert_eq!(rpc_reply["identity"], "daemon-notes-id");
        assert_eq!(rpc_reply["caller"], "local/notes-client");
        assert_eq!(rpc_reply["request"]["ping"], 42);

        // Capability denial when module calls undeclared target.
        let client_target = ModuleAddress::new("local/notes-client");
        let denied = peer
            .module_rpc(
                &caller,
                &client_target,
                "local/notes-client#rpc",
                serde_json::json!({ "secret": true }),
            )
            .await
            .unwrap_err();
        assert_eq!(denied.code(), "forbidden");

        // Scoped subscribe_module_stream receives chunk directly via bus request_stream.
        let mut sub = peer
            .subscribe_module_stream(&caller, &daemon_target, "local/notes-daemon#updates", None)
            .await
            .expect("subscribe_module_stream succeeds");
        let event = tokio::time::timeout(std::time::Duration::from_secs(3), sub.recv())
            .await
            .expect("stream event arrives")
            .expect("stream stays open");
        assert_eq!(event.id, "local/notes-daemon");
        assert_eq!(event.channel, "local/notes-daemon#updates");
        assert_eq!(event.payload["identity"], "daemon-notes-id");
        drop(sub);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn peer_drop_triggers_zenoh_shutdown() {
        let daemon_home = tempfile::tempdir().unwrap();
        let client_home = tempfile::tempdir().unwrap();
        let daemon_paths = RidePaths::new(daemon_home.path());
        let client_paths = RidePaths::new(client_home.path());
        let server = KernelRuntime::start(
            KernelConfig::center(daemon_home.path())
                .with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("daemon starts");
        daemon_paths
            .copy_local_auth_to(&client_paths)
            .expect("copy local auth");

        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_paths(client_paths),
        )
        .await
        .expect("peer starts");

        let zpeer = match &peer.inner.mode {
            RuntimeMode::Peer(state) => state.zpeer.get().cloned().expect("peer has zpeer"),
            RuntimeMode::Center(_) => unreachable!("expected peer runtime"),
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while !zpeer.is_linked() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(zpeer.is_linked(), "peer should link before drop");

        drop(peer);

        let shutdown_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while zpeer.is_linked() && tokio::time::Instant::now() < shutdown_deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(
            !zpeer.is_linked(),
            "dropping peer runtime should trigger ZenohPeer shutdown"
        );
    }
}
