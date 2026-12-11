//! Bundle-agnostic client host runtime for Ride: manages the daemon
//! WebSocket link, bundle/UI synchronization, isolated `(bundle, module)`
//! client WASM sandboxes, and scoped inter-module HTTP/RPC/stream dispatch.

mod runtime;
pub mod storage;
mod sync;
mod sync_cache;

pub use ride_kernel::KernelError;
pub use ride_kernel::module_channel::{
    MODULE_HTTP_CHANNEL, MODULE_RPC_CHANNEL, MODULE_STREAM_CHANNEL, ModuleAddress,
    ModuleDispatchChannel, ModuleStreamSubscription, ScopedHttpReply, ScopedHttpRequest,
    ScopedStreamEvent,
};
pub use runtime::{
    CLIENT_FLUSH_CHANNEL, ClientModuleRuntime, MountedClientModule, authorize_module_call,
    authorize_module_call_with_tui, capability_matches,
};
pub use sync::{
    BundleModulesUpdated, BundleSyncState, SyncReason, SyncedClientModule, SyncedTuiModule,
    SyncedUiModule,
};

use ride_kernel::auth::ClientCredential;
use ride_kernel::bundle::channel::BundleChannel;
use ride_kernel::bundle::{BundleReport, BundleView};
use ride_kernel::host::{
    DEFAULT_PORT, Daemon, RidePaths, boot_client_orchestrator, boot_thin_client_orchestrator,
    local_url,
};
use ride_kernel::{Bus, Orchestrator};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::{broadcast, watch};

fn block_on_here<F: std::future::Future>(future: F) -> F::Output {
    futures::executor::block_on(tokio::task::coop::unconstrained(future))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Syncing,
    Connected {
        module_count: usize,
        client_module_count: usize,
        ui_module_count: usize,
    },
    Error {
        message: String,
    },
}

impl ConnectionState {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }
}

enum BootMode {
    Files { url: String, paths: RidePaths },
    Token { url: String, token: Arc<str> },
}

impl BootMode {
    fn parts(&self) -> (RidePaths, String, ClientCredential, bool, &str) {
        match self {
            Self::Files { url, paths } => (
                paths.clone(),
                url.clone(),
                ClientCredential::key(paths).expect("this home's signing key opens"),
                true,
                url,
            ),
            Self::Token { url, token } => (
                RidePaths::default(),
                url.clone(),
                ClientCredential::Token(Arc::clone(token)),
                false,
                url,
            ),
        }
    }
}

pub(crate) struct ClientInner {
    pub(crate) url: String,
    pub(crate) paths: RidePaths,
    pub(crate) credential: ClientCredential,
    pub(crate) override_dir: Option<PathBuf>,
    pub(crate) orchestrator: Orchestrator,
    pub(crate) bus: Bus,
    pub(crate) runtime: ClientModuleRuntime,
    pub(crate) connection_state: watch::Sender<ConnectionState>,
    pub(crate) sync_state: watch::Sender<BundleSyncState>,
    pub(crate) client_modules: watch::Receiver<Vec<SyncedClientModule>>,
    pub(crate) client_modules_tx: watch::Sender<Vec<SyncedClientModule>>,
    pub(crate) ui_modules: watch::Receiver<Vec<SyncedUiModule>>,
    pub(crate) ui_modules_tx: watch::Sender<Vec<SyncedUiModule>>,
    pub(crate) tui_modules: watch::Receiver<Vec<SyncedTuiModule>>,
    pub(crate) tui_modules_tx: watch::Sender<Vec<SyncedTuiModule>>,
    pub(crate) applied_generation: AtomicU64,
    pub(crate) modules_updated_tx: broadcast::Sender<BundleModulesUpdated>,
    pub(crate) sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) _sync_abort: AbortGuard,
}

pub(crate) struct AbortGuard(tokio::task::AbortHandle);

impl Drop for AbortGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        if let Some(connections) = self.orchestrator.connections() {
            connections.shutdown();
        }
    }
}

#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<ClientInner>,
}

fn env_override_dir() -> Option<PathBuf> {
    std::env::var_os("RIDE_BUNDLE_DIR").map(PathBuf::from)
}

impl Client {
    fn boot(mode: BootMode, override_dir: Option<PathBuf>) -> Self {
        let (paths, raw_url, credential, takeover, endpoint) = mode.parts();
        let orchestrator = if let Some(dir) = override_dir.as_deref() {
            block_on_here(boot_client_orchestrator(
                &paths,
                credential.clone(),
                takeover,
                Some(endpoint.to_string()),
                Some(dir),
            ))
            .expect("client orchestrator boots")
        } else {
            block_on_here(boot_thin_client_orchestrator(
                &paths,
                credential.clone(),
                takeover,
                Some(endpoint.to_string()),
            ))
            .expect("client orchestrator boots")
        };
        let bus = orchestrator.bus();
        let (initial_clients, initial_uis, initial_tuis, initial_conn, initial_sync) =
            if let Some(dir) = override_dir.as_deref() {
                let (clients, uis, tuis) = sync::modules_from_override_dir(dir, &paths, &bus);
                let client_count = clients.len();
                let ui_count = uis.len();
                let module_count = bus.mounted_modules().len().max(client_count);
                (
                    clients,
                    uis,
                    tuis,
                    ConnectionState::Connected {
                        module_count,
                        client_module_count: client_count,
                        ui_module_count: ui_count,
                    },
                    BundleSyncState::Ready {
                        module_count,
                        client_module_count: client_count,
                        ui_module_count: ui_count,
                    },
                )
            } else {
                (
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    ConnectionState::Connecting,
                    BundleSyncState::Connecting,
                )
            };
        let (connection_state, _) = watch::channel(initial_conn);
        let (sync_state, _) = watch::channel(initial_sync);
        let (client_modules_tx, client_modules) = watch::channel(initial_clients);
        let (ui_modules_tx, ui_modules) = watch::channel(initial_uis);
        let (tui_modules_tx, tui_modules) = watch::channel(initial_tuis);
        let (modules_updated_tx, _) = broadcast::channel(32);
        let inner = Arc::new_cyclic(|weak| {
            let sync_abort = sync::spawn_sync_loop(weak.clone());
            ClientInner {
                url: raw_url,
                paths,
                credential,
                override_dir,
                orchestrator,
                bus,
                runtime: ClientModuleRuntime::new(),
                connection_state,
                sync_state,
                client_modules,
                client_modules_tx,
                ui_modules,
                ui_modules_tx,
                tui_modules,
                tui_modules_tx,
                applied_generation: AtomicU64::new(0),
                modules_updated_tx,
                sync_lock: Arc::new(tokio::sync::Mutex::new(())),
                _sync_abort: sync_abort,
            }
        });
        Self { inner }
    }

    pub fn connect(url: Option<String>) -> Self {
        let paths = RidePaths::default();
        let resolved = url
            .or_else(|| Daemon::running_url(&paths))
            .unwrap_or_else(|| local_url(DEFAULT_PORT));
        Self::with_files(paths, resolved)
    }

    pub fn new(base_url: impl Into<String>) -> Self {
        Self::with_files(RidePaths::default(), base_url)
    }

    pub fn with_files(paths: RidePaths, base_url: impl Into<String>) -> Self {
        Self::boot(
            BootMode::Files {
                url: base_url.into(),
                paths,
            },
            env_override_dir(),
        )
    }

    pub fn with_syncing_files(paths: RidePaths, base_url: impl Into<String>) -> Self {
        Self::boot(
            BootMode::Files {
                url: base_url.into(),
                paths,
            },
            None,
        )
    }

    pub fn with_token(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::boot(
            BootMode::Token {
                url: base_url.into(),
                token: Arc::from(token.into()),
            },
            env_override_dir(),
        )
    }

    pub fn url(&self) -> &str {
        &self.inner.url
    }

    pub fn is_override_mode(&self) -> bool {
        self.inner.override_dir.is_some()
    }

    pub fn applied_generation(&self) -> u64 {
        self.inner.applied_generation.load(Ordering::Acquire)
    }

    pub fn modules_updated(&self) -> broadcast::Receiver<BundleModulesUpdated> {
        self.inner.modules_updated_tx.subscribe()
    }

    pub fn connection_state(&self) -> watch::Receiver<ConnectionState> {
        self.inner.connection_state.subscribe()
    }

    pub fn current_connection_state(&self) -> ConnectionState {
        self.inner.connection_state.borrow().clone()
    }

    pub fn connection_ready(&self) -> bool {
        self.inner.connection_state.borrow().is_ready()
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

    pub fn runtime(&self) -> &ClientModuleRuntime {
        &self.inner.runtime
    }

    /// Returns the isolated host sandbox directory for `(bundle, module)`.
    pub fn module_sandbox_for(&self, bundle: &str, module: &str) -> PathBuf {
        self.inner
            .runtime
            .sandbox_for(self.bus(), self.paths(), bundle, module)
    }

    pub fn reconnect(&self) {
        if let Some(connections) = self.inner.orchestrator.connections() {
            connections.reconnect();
        }
    }

    pub async fn flush(&self) {
        self.inner.runtime.flush(self.bus()).await;
    }

    pub(crate) fn bundle_channel(&self) -> BundleChannel {
        self.orchestrator()
            .bundle_channel()
            .expect("a client orchestrator carries the bundle channel")
    }

    pub fn module_dispatch_channel(&self) -> ModuleDispatchChannel {
        self.orchestrator()
            .module_dispatch_channel()
            .expect("a client orchestrator carries the module dispatch channel")
    }

    /// Dispatches a capability-checked scoped HTTP call from `caller` to `target`.
    pub async fn ext_http(
        &self,
        caller: &ModuleAddress,
        target: &ModuleAddress,
        request: ScopedHttpRequest,
    ) -> Result<ScopedHttpReply, KernelError> {
        authorize_module_call_with_tui(
            caller,
            target,
            "ext_http",
            &self.current_ui_modules(),
            &self.current_tui_modules(),
            &self.current_client_modules(),
        )?;
        self.module_dispatch_channel()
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
        authorize_module_call_with_tui(
            caller,
            target,
            "module_rpc",
            &self.current_ui_modules(),
            &self.current_tui_modules(),
            &self.current_client_modules(),
        )?;
        self.module_dispatch_channel()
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
        authorize_module_call_with_tui(
            caller,
            target,
            "module_stream",
            &self.current_ui_modules(),
            &self.current_tui_modules(),
            &self.current_client_modules(),
        )?;
        self.module_dispatch_channel()
            .subscribe_module_stream(caller, target, channel, filter)
            .await
    }

    pub fn bundles_stream(&self) -> watch::Receiver<Option<Vec<BundleView>>> {
        self.bundle_channel().watch()
    }

    pub async fn version(&self) -> Result<Value, KernelError> {
        self.bundle_channel().version().await
    }

    pub async fn bundles(&self) -> Result<Vec<BundleView>, KernelError> {
        self.bundle_channel().list().await
    }

    pub async fn bundles_install(
        &self,
        archive: Vec<u8>,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let report = self.bundle_channel().install(archive, approve).await?;
        if report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_inspect_remote(
        &self,
        spec: &str,
    ) -> Result<ride_kernel::bundle::RemoteBundlePreview, KernelError> {
        self.bundle_channel().inspect_remote(spec).await
    }

    pub async fn bundles_install_url(
        &self,
        spec: &str,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let report = self.bundle_channel().install_url(spec, approve).await?;
        if report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_install_path(
        &self,
        path: &str,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let report = self.bundle_channel().install_path(path, approve).await?;
        if report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_upgrade(
        &self,
        name: &str,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let report = self.bundle_channel().upgrade(name, approve).await?;
        if report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_rollback(&self, name: &str) -> Result<BundleReport, KernelError> {
        let report = self.bundle_channel().rollback(name).await?;
        if report.enabled {
            let _ = self.sync_bundles().await;
        }
        Ok(report)
    }

    pub async fn bundles_gc(&self) -> Result<ride_kernel::bundle::GcReport, KernelError> {
        self.bundle_channel().gc().await
    }

    pub async fn bundles_set_enabled(
        &self,
        name: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let report = self
            .bundle_channel()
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
    ) -> Result<BundleReport, KernelError> {
        let report = self
            .bundle_channel()
            .set_module_enabled(name, module, enabled)
            .await?;
        let _ = self.sync_bundles().await;
        Ok(report)
    }

    pub async fn bundles_remove(&self, name: &str, purge: bool) -> Result<Value, KernelError> {
        let value = self.bundle_channel().remove(name, purge).await?;
        let _ = self.sync_bundles().await;
        Ok(value)
    }

    pub async fn probe(url: &str, token: Option<&str>) -> Result<(), KernelError> {
        ride_kernel::http_client::probe(url, token).await
    }

    pub async fn login(url: &str, secret: &str) -> Result<String, KernelError> {
        ride_kernel::http_client::login(url, secret).await
    }

    pub fn token_new(home: &Path) -> Result<(), KernelError> {
        ride_kernel::auth::TokenIssuer::new(&RidePaths::new(home).jwt_key())
            .map(drop)
            .map_err(|e| KernelError::Unauthorized(e.to_string()))
    }

    pub fn token_issue(home: &Path, ttl: u64) -> Result<String, KernelError> {
        ride_kernel::auth::TokenIssuer::load(&RidePaths::new(home).jwt_key())
            .and_then(|i| i.issue_access(std::time::Duration::from_secs(ttl)))
            .map_err(|e| KernelError::Unauthorized(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_kernel::wasm::wasm_executor;

    fn hello_fixture_wasm() -> Vec<u8> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../ride-kernel/tests/fixtures/hello-bundle");
        let artifact = dir.join("target/wasm32-wasip2/release/hello_bundle.wasm");
        let sources = [
            dir.join("src/lib.rs"),
            dir.join("wit/kernel.wit"),
            dir.join("Cargo.toml"),
        ];
        let stale = match std::fs::metadata(&artifact) {
            Ok(meta) => {
                let built = meta.modified().expect("artifact mtime");
                sources.iter().any(|source| {
                    std::fs::metadata(source)
                        .and_then(|meta| meta.modified())
                        .is_ok_and(|edited| edited > built)
                })
            }
            Err(_) => true,
        };
        if stale {
            let output = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip2"])
                .output()
                .expect("cargo runs for hello-bundle fixture");
            assert!(
                output.status.success(),
                "hello-bundle fixture failed to build:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::read(&artifact).expect("hello-bundle wasm reads")
    }

    #[test]
    fn client_boots_without_panic_when_home_has_no_bundles() {
        let _rt = wasm_executor().enter();
        let dir = std::env::temp_dir().join(format!("ride-client-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp home");
        let client = Client::with_files(RidePaths::new(&dir), "http://127.0.0.1:1");
        if std::env::var_os("RIDE_BUNDLE_DIR").is_none() {
            assert!(!client.connection_ready());
            assert!(client.current_client_modules().is_empty());
        }
        drop(client);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blob_cache_verifies_sha256_and_evicts_corrupt_entries() {
        let dir = std::env::temp_dir().join(format!(
            "ride-blob-cache-{}-{}",
            std::process::id(),
            ride_kernel::bundle::sha256_hex(b"seed")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let payload = b"wasm-module-bytes";
        let digest = ride_kernel::bundle::sha256_hex(payload);

        sync::write_cached_blob(&dir, &digest, payload).expect("write valid blob");
        assert_eq!(
            sync::read_cached_blob(&dir, &digest).as_deref(),
            Some(&payload[..])
        );

        let path = sync_cache::blob_path(&dir, &digest).expect("valid digest path");
        std::fs::write(&path, b"corrupted").expect("corrupt blob");
        assert_eq!(sync::read_cached_blob(&dir, &digest), None);
        assert!(!path.exists(), "corrupt blob must be evicted from cache");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_client_syncs_empty_daemon_to_connected_state() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("ride-client-empty-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp home");
        let cfg = serde_json::json!({ "home": dir.display().to_string() }).to_string();
        let hosted = ride_kernel::host::serve_wasm_daemon(
            None,
            Some(&cfg),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .await
        .expect("empty daemon starts");
        let client = Client::with_files(
            RidePaths::new(&dir),
            format!("http://127.0.0.1:{}", hosted.port),
        );
        let state = client
            .sync_bundles()
            .await
            .expect("sync against empty daemon");
        assert_eq!(
            state,
            BundleSyncState::Ready {
                module_count: 0,
                client_module_count: 0,
                ui_module_count: 0,
            }
        );
        assert!(client.connection_ready());
        assert_eq!(
            client.current_connection_state(),
            ConnectionState::Connected {
                module_count: 0,
                client_module_count: 0,
                ui_module_count: 0,
            }
        );
        drop(client);
        drop(hosted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_client_reports_sync_error_when_daemon_rejects_auth() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "ride-client-auth-err-{}-{}",
            std::process::id(),
            ride_kernel::bundle::sha256_hex(b"seed")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp home");
        let cfg = serde_json::json!({ "home": dir.display().to_string() }).to_string();
        let hosted = ride_kernel::host::serve_wasm_daemon(
            None,
            Some(&cfg),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .await
        .expect("empty daemon starts");
        let client =
            Client::with_token(format!("http://127.0.0.1:{}", hosted.port), "invalid-token");
        let mut watch = client.sync_state();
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
            client.current_connection_state(),
            ConnectionState::Error { .. }
        ));
        drop(client);
        drop(hosted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_cached_ui_verifies_sha_unpacks_and_blocks_traversal() {
        let tmp = std::env::temp_dir().join(format!("ride-ui-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        fn ui_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
            let mut gz = Vec::new();
            {
                let encoder =
                    flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
                let mut builder = tar::Builder::new(encoder);
                for (name, bytes) in entries {
                    let mut hdr = tar::Header::new_ustar();
                    hdr.set_size(bytes.len() as u64);
                    hdr.set_mode(0o644);
                    hdr.set_mtime(0);
                    hdr.set_cksum();
                    builder.append_data(&mut hdr, *name, *bytes).unwrap();
                }
                builder.finish().unwrap();
            }
            gz
        }

        let good_tar_gz = ui_tar_gz(&[("entry.js", b"export const ok = true;")]);
        let good_sha = ride_kernel::bundle::sha256_hex(&good_tar_gz);

        let dir = sync::write_cached_ui(&tmp, &good_sha, &good_tar_gz).expect("valid ui cache");
        assert!(dir.join("entry.js").is_file());
        assert!(sync::has_cached_ui(&tmp, &good_sha));
        assert!(sync::write_cached_ui(&tmp, &"0".repeat(64), &good_tar_gz).is_err());

        let evil_tar_gz = {
            // `tar::Builder` refuses to write a `..` path, so stamp the
            // traversal name into the header bytes by hand.
            let mut gz = Vec::new();
            {
                let encoder =
                    flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
                let mut builder = tar::Builder::new(encoder);
                let mut hdr = tar::Header::new_ustar();
                hdr.set_size(3);
                hdr.set_mode(0o644);
                hdr.set_mtime(0);
                let path_bytes = b"../escape.js";
                hdr.as_mut_bytes()[..path_bytes.len()].copy_from_slice(path_bytes);
                hdr.set_cksum();
                builder.append(&hdr, &b"bad"[..]).unwrap();
                builder.finish().unwrap();
            }
            gz
        };
        let evil_sha = ride_kernel::bundle::sha256_hex(&evil_tar_gz);
        assert!(sync::write_cached_ui(&tmp, &evil_sha, &evil_tar_gz).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    struct SeededTestEnv {
        daemon_home: PathBuf,
        client_home: PathBuf,
        seed_src: PathBuf,
        client_paths: RidePaths,
        hosted: ride_kernel::host::HostedWasmServer,
    }

    impl Drop for SeededTestEnv {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.daemon_home);
            let _ = std::fs::remove_dir_all(&self.client_home);
            let _ = std::fs::remove_dir_all(&self.seed_src);
        }
    }

    async fn seed_and_serve_bundle(
        prefix: &str,
        bundle_json: serde_json::Value,
        files: &[(&str, &[u8])],
        sandboxes: &[(&str, &str, &str, &[u8])],
    ) -> SeededTestEnv {
        let stamp = format!(
            "{}-{}",
            std::process::id(),
            ride_kernel::bundle::sha256_hex(prefix.as_bytes())
        );
        let daemon_home = std::env::temp_dir().join(format!("ride-daemon-{prefix}-{stamp}"));
        let client_home = std::env::temp_dir().join(format!("ride-client-{prefix}-{stamp}"));
        let seed_src = std::env::temp_dir().join(format!("ride-seed-{prefix}-{stamp}"));
        let _ = std::fs::remove_dir_all(&daemon_home);
        let _ = std::fs::remove_dir_all(&client_home);
        let _ = std::fs::remove_dir_all(&seed_src);
        std::fs::create_dir_all(&daemon_home).unwrap();
        std::fs::create_dir_all(&client_home).unwrap();
        std::fs::create_dir_all(&seed_src).unwrap();

        std::fs::write(seed_src.join("bundle.json"), bundle_json.to_string()).unwrap();
        for (rel, content) in files {
            let dst = seed_src.join(rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(dst, content).unwrap();
        }

        let daemon_paths = RidePaths::new(&daemon_home);
        let client_paths = RidePaths::new(&client_home);
        ride_kernel::bundle::seed_bundle_from_dir(&daemon_paths, &seed_src).expect("seed bundle");

        for (target, bundle, module, content) in sandboxes {
            let root = if *target == "client" {
                &client_paths
            } else {
                &daemon_paths
            };
            let sandbox = root.module_sandbox(bundle, module);
            std::fs::create_dir_all(&sandbox).unwrap();
            std::fs::write(sandbox.join("identity"), content).unwrap();
        }

        let cfg = serde_json::json!({ "home": daemon_home.display().to_string() }).to_string();
        let hosted = ride_kernel::host::serve_wasm_daemon(
            None,
            Some(&cfg),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .await
        .expect("daemon starts");
        std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");
        SeededTestEnv {
            daemon_home,
            client_home,
            seed_src,
            client_paths,
            hosted,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_client_syncs_ui_blob_from_daemon_into_client_cache() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let env = seed_and_serve_bundle(
            "ui",
            serde_json::json!({
                "name": "ui-only-bundle",
                "version": "0.1.0",
                "protocol": "0.1.0",
                "modules": [{
                    "name": "ui-only-mod",
                    "version": "0.1.0",
                    "target": "kernel",
                    "phase": "extension",
                    "ui": {
                        "trust": "trusted",
                        "mode": "esm",
                        "assets": "ui",
                        "entry": "ui/entry.js",
                        "capabilities": ["agent.read"],
                        "routes": [{
                            "path": "/demo",
                            "title": "Demo",
                            "placement": "sidebar"
                        }]
                    }
                }]
            }),
            &[("ui/entry.js", b"export function mount() {}")],
            &[],
        )
        .await;

        let client = Client::with_files(
            env.client_paths.clone(),
            format!("http://127.0.0.1:{}", env.hosted.port),
        );
        let sync_state = client.sync_bundles().await.expect("sync returns ok");
        assert!(client.connection_ready());
        assert_eq!(
            sync_state,
            BundleSyncState::Ready {
                module_count: 1,
                client_module_count: 0,
                ui_module_count: 1,
            }
        );
        let ui_modules = client.current_ui_modules();
        assert_eq!(ui_modules.len(), 1);
        assert_eq!(ui_modules[0].bundle, "ui-only-bundle");
        assert_eq!(ui_modules[0].module, "ui-only-mod");
        let cache_dir = ui_modules[0]
            .cache_dir
            .as_ref()
            .expect("ui cached on client");
        assert!(cache_dir.starts_with(env.client_paths.client_ui_cache()));
        assert!(cache_dir.join("entry.js").is_file());
    }

    fn custom_bundle_manifest_json() -> serde_json::Value {
        serde_json::json!({
            "name": "custom-notes",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [
                {
                    "name": "notes-daemon",
                    "version": "0.1.0",
                    "target": "kernel",
                    "phase": "extension",
                    "wasm": "notes_daemon.wasm",
                    "listens": [MODULE_HTTP_CHANNEL, MODULE_RPC_CHANNEL, "updates"],
                    "emits": [MODULE_STREAM_CHANNEL, "proof"],
                    "ui": {
                        "trust": "sandboxed",
                        "mode": "iframe",
                        "assets": "ui",
                        "entry": "ui/index.html",
                        "capabilities": [
                            "ext_http:notes-daemon",
                            "module_rpc:notes-daemon",
                            "module_stream:notes-daemon"
                        ],
                        "routes": [{
                            "path": "/notes",
                            "title": "Notes",
                            "placement": "sidebar"
                        }]
                    }
                },
                {
                    "name": "notes-client",
                    "version": "0.1.0",
                    "target": "client",
                    "phase": "extension",
                    "wasm": "notes_client.wasm",
                    "listens": [MODULE_HTTP_CHANNEL, CLIENT_FLUSH_CHANNEL],
                    "emits": ["proof"]
                }
            ]
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn custom_bundle_syncs_client_wasm_ui_isolates_sandbox_and_dispatches_scoped_calls() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let wasm = hello_fixture_wasm();
        let env = seed_and_serve_bundle(
            "custom",
            custom_bundle_manifest_json(),
            &[
                ("notes_daemon.wasm", &wasm),
                ("notes_client.wasm", &wasm),
                ("ui/index.html", b"<html>notes</html>"),
            ],
            &[
                ("daemon", "custom-notes", "notes-daemon", b"daemon-notes-id"),
                ("client", "custom-notes", "notes-client", b"client-notes-id"),
            ],
        )
        .await;
        let client_sandbox = env
            .client_paths
            .module_sandbox("custom-notes", "notes-client");

        let client = Client::with_files(
            env.client_paths.clone(),
            format!("http://127.0.0.1:{}", env.hosted.port),
        );
        let sync_state = client.sync_bundles().await.expect("custom bundle syncs");
        assert_eq!(
            sync_state,
            BundleSyncState::Ready {
                module_count: 2,
                client_module_count: 1,
                ui_module_count: 1,
            }
        );
        assert!(client.connection_ready());

        // Isolated per-(bundle, module) sandbox on client.
        assert_eq!(
            client.module_sandbox_for("custom-notes", "notes-client"),
            client_sandbox
        );
        let synced_clients = client.current_client_modules();
        assert_eq!(synced_clients.len(), 1);
        assert_eq!(synced_clients[0].bundle, "custom-notes");
        assert_eq!(synced_clients[0].module, "notes-client");
        assert_eq!(synced_clients[0].sandbox_dir, client_sandbox);

        // Generic flush invokes client-side WASM inside its sandbox.
        client.flush().await;
        assert_eq!(
            std::fs::read_to_string(client_sandbox.join("flushed")).unwrap(),
            "client-notes-id"
        );

        // Scoped ext_http -> daemon module via ModuleDispatchChannel.
        let caller = ModuleAddress::new("custom-notes", "notes-daemon");
        let daemon_target = ModuleAddress::new("custom-notes", "notes-daemon");
        let http_reply = client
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
        assert_eq!(body_json["caller_module"], "notes-daemon");
        assert_eq!(body_json["request"]["path"], "/items");

        // Scoped ext_http -> local client WASM module runs locally inside its sandbox.
        let client_target = ModuleAddress::new("custom-notes", "notes-client");
        let local_reply = client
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
            .expect("scoped ext_http succeeds on client module");
        let local_json: Value = serde_json::from_slice(&local_reply.body).unwrap();
        assert_eq!(local_json["identity"], "client-notes-id");
        assert_eq!(local_json["caller_bundle"], "host");

        // Capability denial when UI module calls undeclared target.
        let denied = client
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
        let rpc_reply = client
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
        let mut sub = client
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

        drop(client);
        drop(env);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thin_client_syncs_tui_wasm_from_daemon_into_blob_cache() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let tui_wasm = b"\x00asm\x01\x00\x00\x00tui-view-blob";
        let expected_sha = ride_kernel::bundle::sha256_hex(tui_wasm);
        let env = seed_and_serve_bundle(
            "tui-sync",
            serde_json::json!({
                "name": "tui-only-bundle",
                "version": "0.1.0",
                "protocol": "0.1.0",
                "modules": [{
                    "name": "tui-view-mod",
                    "version": "0.1.0",
                    "target": "kernel",
                    "phase": "extension",
                    "tui": {
                        "wasm": "tui/view.wasm",
                        "routes": [{
                            "path": "/view",
                            "label": "View",
                            "is_default": true
                        }],
                        "commands": [{
                            "id": "view.open",
                            "label": "Open View",
                            "route_path": "/view"
                        }],
                        "shared_context_topics": ["demo.topic"],
                        "capabilities": ["storage:self"]
                    }
                }]
            }),
            &[("tui/view.wasm", tui_wasm)],
            &[],
        )
        .await;

        let client = Client::with_files(
            env.client_paths.clone(),
            format!("http://127.0.0.1:{}", env.hosted.port),
        );
        let mut rx = client.tui_modules();
        let sync_state = client.sync_bundles().await.expect("sync returns ok");
        assert_eq!(
            sync_state,
            BundleSyncState::Ready {
                module_count: 1,
                client_module_count: 0,
                ui_module_count: 0,
            }
        );

        let tuis = rx.borrow_and_update().clone();
        assert_eq!(tuis.len(), 1);
        assert_eq!(tuis[0].bundle, "tui-only-bundle");
        assert_eq!(tuis[0].module, "tui-view-mod");
        assert_eq!(tuis[0].tui_sha256.as_deref(), Some(expected_sha.as_str()));
        let expected_blob = env
            .client_paths
            .client_blob_cache()
            .join(format!("{expected_sha}.wasm"));
        assert_eq!(tuis[0].wasm_path.as_ref(), Some(&expected_blob));
        assert_eq!(std::fs::read(&expected_blob).unwrap(), tui_wasm);

        // Also verify override dir helper resolves local tui.wasm cleanly.
        let (_, _, override_tuis) =
            sync::modules_from_override_dir(&env.seed_src, &env.client_paths, client.bus());
        assert_eq!(override_tuis.len(), 1);
        assert_eq!(
            override_tuis[0].tui_sha256.as_deref(),
            Some(expected_sha.as_str())
        );
        assert_eq!(
            override_tuis[0].wasm_path,
            Some(env.seed_src.join("tui/view.wasm"))
        );

        drop(client);
        drop(env);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn override_client_merges_local_bundle_with_daemon_sync() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let wasm = hello_fixture_wasm();
        let env = seed_and_serve_bundle(
            "override-merge",
            custom_bundle_manifest_json(),
            &[
                ("notes_daemon.wasm", &wasm),
                ("notes_client.wasm", &wasm),
                ("ui/index.html", b"<html>notes</html>"),
            ],
            &[],
        )
        .await;

        let override_dir = std::env::temp_dir().join(format!(
            "ride-override-{}-{}",
            std::process::id(),
            ride_kernel::bundle::sha256_hex(b"override-merge")
        ));
        let _ = std::fs::remove_dir_all(&override_dir);
        std::fs::create_dir_all(override_dir.join("ui")).unwrap();
        std::fs::write(
            override_dir.join("bundle.json"),
            serde_json::json!({
                "name": "dev-bundle",
                "version": "0.1.0",
                "protocol": "0.1.0",
                "modules": [{
                    "name": "dev-mod",
                    "version": "0.1.0",
                    "ui": {
                        "mode": "esm",
                        "entry": "ui/entry.js",
                        "assets": "ui",
                        "routes": [{ "path": "/dev", "title": "Dev", "placement": "sidebar" }],
                    },
                }],
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            override_dir.join("ui/entry.js"),
            b"export function mount() {}",
        )
        .unwrap();

        let client = Client::boot(
            BootMode::Files {
                url: format!("http://127.0.0.1:{}", env.hosted.port),
                paths: env.client_paths.clone(),
            },
            Some(override_dir.clone()),
        );
        assert!(client.is_override_mode());
        let initial = client.current_ui_modules();
        assert!(
            initial.iter().any(|m| m.bundle == "dev-bundle"),
            "override bundle listed at boot: {initial:?}"
        );

        let state = client
            .sync_bundles()
            .await
            .expect("sync merges daemon bundles into override client");
        assert!(matches!(state, BundleSyncState::Ready { .. }), "{state:?}");
        let merged = client.current_ui_modules();
        assert!(
            merged.iter().any(|m| m.bundle == "dev-bundle"),
            "override bundle survives daemon sync: {merged:?}"
        );
        assert!(
            merged.iter().any(|m| m.bundle == "custom-notes"),
            "daemon bundle synced alongside override: {merged:?}"
        );

        drop(client);
        let _ = std::fs::remove_dir_all(&override_dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn override_client_prefers_local_bundle_over_same_named_daemon_bundle() {
        if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
            return;
        }
        let wasm = hello_fixture_wasm();
        let env = seed_and_serve_bundle(
            "override-same-name",
            custom_bundle_manifest_json(),
            &[
                ("notes_daemon.wasm", &wasm),
                ("notes_client.wasm", &wasm),
                ("ui/index.html", b"<html>notes</html>"),
            ],
            &[],
        )
        .await;

        let override_dir = std::env::temp_dir().join(format!(
            "ride-override-same-{}-{}",
            std::process::id(),
            ride_kernel::bundle::sha256_hex(b"override-same-name")
        ));
        let _ = std::fs::remove_dir_all(&override_dir);
        std::fs::create_dir_all(override_dir.join("ui")).unwrap();
        std::fs::write(
            override_dir.join("bundle.json"),
            serde_json::json!({
                "name": "custom-notes",
                "version": "0.1.0",
                "protocol": "0.1.0",
                "modules": [{
                    "name": "notes-client",
                    "version": "0.1.0",
                    "ui": {
                        "mode": "esm",
                        "entry": "ui/entry.js",
                        "assets": "ui",
                        "routes": [{ "path": "/dev", "title": "Dev", "placement": "sidebar" }],
                    },
                }],
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            override_dir.join("ui/entry.js"),
            b"export function mount() { return 'local-override'; }",
        )
        .unwrap();

        let client = Client::boot(
            BootMode::Files {
                url: format!("http://127.0.0.1:{}", env.hosted.port),
                paths: env.client_paths.clone(),
            },
            Some(override_dir.clone()),
        );
        let state = client
            .sync_bundles()
            .await
            .expect("sync merges override over same-named daemon bundle");
        assert!(
            matches!(state, BundleSyncState::Ready { module_count, .. } if module_count > 0),
            "local-only override must not report module_count 0: {state:?}"
        );
        let customs: Vec<_> = client
            .current_ui_modules()
            .into_iter()
            .filter(|m| m.bundle == "custom-notes")
            .collect();
        assert_eq!(
            customs.len(),
            1,
            "daemon copy filtered, local copy kept: {customs:?}"
        );
        assert_eq!(
            customs[0].cache_dir.as_deref(),
            Some(override_dir.join("ui").as_path()),
            "same-named bundle must resolve to the local override dir"
        );

        // Same daemon generation: editing the override files must still be
        // picked up by a manual sync (no early return on stale pinned sha).
        let sha_before = customs[0].ui_sha256.clone();
        std::fs::write(
            override_dir.join("ui/entry.js"),
            b"export function mount() { return 'local-v2'; }",
        )
        .unwrap();
        client
            .sync_bundles()
            .await
            .expect("manual sync after override edit");
        let refreshed = client
            .current_ui_modules()
            .into_iter()
            .find(|m| m.bundle == "custom-notes")
            .expect("override bundle still listed");
        assert_ne!(
            refreshed.ui_sha256, sha_before,
            "same-generation manual sync must refresh the edited override sha"
        );

        drop(client);
        let _ = std::fs::remove_dir_all(&override_dir);
    }
}
