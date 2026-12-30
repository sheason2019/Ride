//! Central runtime startup, lock claim, MQ hub serving,
//! embedded central management, and boot-time module isolation.

use std::collections::HashSet;
use std::fs::File;
use std::sync::{Arc, Mutex, OnceLock};

use super::{
    AbortGuard, BootSession, KernelBootError, KernelConfig, KernelRuntime, KernelRuntimeInner,
    RuntimeMode, boot_orchestrator,
};
use crate::auth::AuthGate;
use crate::host::lock::{acquire_exclusive_lock, read_holder, record_holder};
pub(crate) use crate::host::lock::{last_central_port, running_central_url};
use crate::host::{DEFAULT_PORT, RidePaths};
use crate::mq::MqCentral;
use crate::shared_config::write_disk_object_atomic;
use crate::wasm::{ModuleKey, NodeRole, Orchestrator, WasmRuntime};

static EMBEDDED_RUNTIME: Mutex<Option<KernelRuntime>> = Mutex::new(None);

pub(crate) struct CentralState {
    pub(crate) port: Option<u16>,
    pub(crate) connectable_url: String,
    /// Periodic 5-second resource sampler aborted on Central shutdown.
    pub(crate) resource_log_abort: AbortGuard,
    /// Hub handle is declared BEFORE `_claim` so dropping `CentralState`
    /// shuts down the MQ hub before releasing the `central.lock` file lock.
    pub(crate) central: Arc<MqCentral>,
    pub(crate) _claim: Option<File>,
}

fn spawn_central_resource_logger(
    bus: crate::wasm::Bus,
    paths: RidePaths,
    log: Arc<crate::wasm::ResourceLogStore>,
) -> AbortGuard {
    let handle = tokio::spawn(async move {
        let interval = crate::wasm::RESOURCE_LOG_INTERVAL;
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let Ok(snap) =
                crate::module::install_helpers::collect_bus_resource_snapshot(&bus, paths.clone())
                    .await
            else {
                continue;
            };
            let log_bg = Arc::clone(&log);
            let _ = tokio::task::spawn_blocking(move || {
                let entry =
                    crate::wasm::ResourceLogEntry::from_snapshot(snap, Some("central".to_string()));
                if let Err(err) = log_bg.append(entry) {
                    eprintln!("central: failed to append resource log: {err}");
                }
            })
            .await;
        }
    });
    AbortGuard(handle.abort_handle())
}

pub(crate) fn global_wasm_runtime() -> Result<&'static WasmRuntime, String> {
    static GLOBAL_WASM: OnceLock<Result<WasmRuntime, String>> = OnceLock::new();
    GLOBAL_WASM
        .get_or_init(WasmRuntime::new)
        .as_ref()
        .map_err(Clone::clone)
}

/// Runs each cold-booted module's `start(ctx)` in topological mount order,
/// syncing each module's subscriptions before starting dependents. An error in
/// a native module aborts the boot; an error in an installed disk module
/// isolates only that module (unmounts its modules and records `last_error`
/// when `persist_errors` is true).
pub(crate) async fn init_boot_modules(
    orchestrator: &Orchestrator,
    persist_errors: bool,
) -> Result<(), String> {
    let bus = orchestrator.bus();
    let loader = persist_errors
        .then(|| crate::module::bus_loader(&bus))
        .flatten();
    let mut failed_modules: HashSet<String> = HashSet::new();
    let mut ok_modules: HashSet<String> = HashSet::new();

    let to_start: Vec<(ModuleKey, u64, _)> = bus.running_module_keys();
    for (key, instance_id, module) in to_start {
        let scoped = bus.scoped_for_module(
            &key,
            Some(instance_id),
            module.manifest().compiled_asyncapi(),
            &module.grants(),
        );
        match module.start(&scoped).await {
            Ok(()) => {
                bus.sync_module_subscriptions_async(&key).await;
                if !key.is_host() && !failed_modules.contains(key.as_str()) {
                    ok_modules.insert(key.as_str().to_string());
                }
            }
            Err(err) => {
                let msg = format!("module `{}` start failed: {err}", key.as_str());
                if key.is_host() || !persist_errors {
                    return Err(msg);
                }
                let id = key.as_str().to_string();
                eprintln!("module `{id}` isolated during boot: {msg}");
                failed_modules.insert(id.clone());
                ok_modules.remove(&id);
                let _ = bus.unmount(&id).await;
                if let Some(loader) = &loader {
                    loader.record_module_error(&id, Some(msg));
                }
            }
        }
    }

    if let Some(loader) = &loader {
        for id in ok_modules {
            loader.record_module_error(&id, None);
        }
    }
    Ok(())
}

pub(crate) async fn start_central(
    mut config: KernelConfig,
) -> Result<KernelRuntime, KernelBootError> {
    let claim = if config.exclusive_lock {
        Some(acquire_claim(&config.paths)?)
    } else {
        None
    };
    std::fs::create_dir_all(config.paths.root())?;

    let remote_secret = config.remote_secret.take();
    if let Some(mut value) = config.initial_config.take() {
        let config_file = config.paths.config();
        if !config_file.exists() {
            if let Some(secret) = &remote_secret
                && let Some(map) = value.as_object_mut()
            {
                map.insert(
                    "remote_secret".into(),
                    serde_json::Value::String(secret.clone()),
                );
            }
            let obj = value.as_object().ok_or_else(|| {
                KernelBootError::Wasm("initial_config must be a JSON object".into())
            })?;
            write_disk_object_atomic(&config_file, obj).map_err(KernelBootError::Wasm)?;
        }
    }

    let auth =
        AuthGate::open(&config.paths).map_err(|err| KernelBootError::Wasm(err.to_string()))?;
    auth.admit(remote_secret)
        .map_err(|err| KernelBootError::Wasm(err.to_string()))?;
    let backend = match config.mq_backend.take() {
        Some(b) => b,
        None => {
            crate::mq::default_mq_backend().map_err(|err| KernelBootError::Wasm(err.to_string()))?
        }
    };
    let opened = MqCentral::open_router_with(backend.as_ref(), config.bind, &auth)
        .await
        .map_err(|message| KernelBootError::Bind {
            addr: config.bind,
            message,
        })?;
    let port = opened.port;
    let url = opened.url.clone();
    let connectable_url = opened.connectable_url.clone();
    let connect_id = config
        .connect_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(crate::mq::fresh_connect_id);
    let orchestrator = boot_orchestrator(
        &config.paths,
        NodeRole::Central,
        None,
        BootSession {
            transport: Some(Arc::clone(&opened.transport)),
            node_seg: crate::mq::CENTRAL_NODE_SEG.to_string(),
            connect_id,
        },
        config.extensions,
        config.shared_state.clone(),
        Some(auth.clone()),
    )
    .await
    .map_err(KernelBootError::Wasm)?;

    let blob_orch = orchestrator.clone();
    let central = MqCentral::attach_with_http(orchestrator.clone(), opened, move |sha| {
        let Some(loader) = crate::module::bus_loader(&blob_orch.bus()) else {
            return Err("module loader unavailable".into());
        };
        loader.peer_blob(sha)
    })
    .await
    .map_err(|message| KernelBootError::Bind {
        addr: config.bind,
        message,
    })?;
    if config.exclusive_lock {
        record_holder(&config.paths.central_holder(), Some(&connectable_url));
    }
    let bus = orchestrator.bus();
    let resource_log = crate::module::bus_loader(&bus)
        .map(|l| l.resource_log())
        .unwrap_or_else(|| {
            Arc::new(crate::wasm::ResourceLogStore::new(
                config.paths.resource_log(),
            ))
        });
    let resource_log_abort =
        spawn_central_resource_logger(bus.clone(), config.paths.clone(), resource_log);
    Ok(KernelRuntime {
        inner: Arc::new(KernelRuntimeInner {
            role: NodeRole::Central,
            url,
            paths: config.paths,
            orchestrator,
            bus,
            shared_state: config.shared_state,
            mode: RuntimeMode::Central(CentralState {
                port: Some(port),
                connectable_url,
                resource_log_abort,
                central,
                _claim: claim,
            }),
        }),
    })
}

pub(crate) fn embedded_orchestrator() -> Option<Orchestrator> {
    EMBEDDED_RUNTIME
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|rt| rt.orchestrator().clone())
}

async fn start_embedded_with_fallback(
    config: KernelConfig,
) -> Result<KernelRuntime, KernelBootError> {
    match start_central(config.clone()).await {
        Err(KernelBootError::Bind { .. }) if config.bind.port() != DEFAULT_PORT => {
            match start_central(config.clone().with_port(DEFAULT_PORT)).await {
                Err(KernelBootError::Bind { .. }) => start_central(config.with_port(0)).await,
                other => other,
            }
        }
        Err(KernelBootError::Bind { .. }) => start_central(config.with_port(0)).await,
        other => other,
    }
}

pub(crate) async fn ensure_embedded_in(paths: &RidePaths) -> Result<String, KernelBootError> {
    static EMBEDDED: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = EMBEDDED.lock().await;
    if let Some(url) = running_central_url(paths) {
        return Ok(url);
    }
    let mut config =
        KernelConfig::central_from_home(paths.root().to_path_buf())?.with_exclusive_lock(true);
    if let Some(port) = last_central_port(paths) {
        config = config.with_port(port);
    }
    // The central that just let go of the claim may still hold the port for a
    // moment while its server task winds down; wait for it to release before
    // booting a successor, so the retry stays cheap.
    if config.bind.port() != 0 {
        let mut waited = std::time::Duration::ZERO;
        while waited < std::time::Duration::from_secs(5) {
            match tokio::net::TcpListener::bind(config.bind).await {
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
    let started = start_embedded_with_fallback(config).await;
    match started {
        Ok(runtime) => {
            let url = runtime.connectable_url().to_string();
            *EMBEDDED_RUNTIME.lock().unwrap_or_else(|e| e.into_inner()) = Some(runtime);
            Ok(url)
        }
        Err(KernelBootError::AlreadyRunning(_)) => {
            if let Some(url) = running_central_url(paths) {
                return Ok(url);
            }
            Err(KernelBootError::AlreadyRunning(None))
        }
        Err(err) => Err(err),
    }
}

fn acquire_claim(paths: &RidePaths) -> Result<File, KernelBootError> {
    std::fs::create_dir_all(paths.root())?;
    match acquire_exclusive_lock(&paths.central_lock())? {
        Ok(claim) => {
            let _ = std::fs::remove_file(paths.central_holder());
            Ok(claim)
        }
        Err(()) => {
            let pid = read_holder(&paths.central_holder()).map(|h| h.pid);
            Err(KernelBootError::AlreadyRunning(pid))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wasm::BusModule;

    struct MockInitModule {
        id: &'static str,
        fail: Option<&'static str>,
    }

    impl BusModule for MockInitModule {
        fn manifest(&self) -> crate::wasm::ModuleManifest {
            crate::wasm::ModuleManifest::new(self.id)
        }

        fn start(
            &self,
            _bus: &crate::wasm::Bus,
        ) -> futures::future::BoxFuture<'_, Result<(), String>> {
            let fail = self.fail;
            Box::pin(async move { fail.map_or(Ok(()), |err| Err(err.to_string())) })
        }
    }

    #[tokio::test]
    async fn init_boot_modules_isolates_failing_installed_module_and_keeps_healthy_modules() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());

        let healthy_dirs = crate::module::ModuleDirs::new(&paths, "local/healthy-module");
        let mut healthy_state = crate::module::ModuleState::new("local/healthy-module", "0.1.0");
        healthy_state.last_error = Some("stale error".into());
        healthy_state
            .save(&healthy_dirs.state())
            .expect("save healthy state");

        let broken_dirs = crate::module::ModuleDirs::new(&paths, "local/broken-module");
        let broken_state = crate::module::ModuleState::new("local/broken-module", "0.1.0");
        broken_state
            .save(&broken_dirs.state())
            .expect("save broken state");

        let wasm = global_wasm_runtime().expect("wasm runtime").clone();
        let loader = Arc::new(crate::module::ModuleLoader::new(
            crate::module::LoaderContext::new(wasm, paths.clone(), NodeRole::Central),
        ));
        let orchestrator = Orchestrator::new();
        crate::module::mount_module_loader(&orchestrator, loader);
        let bus = orchestrator.bus();

        bus.mount_local(Arc::new(MockInitModule {
            id: "local/healthy-module",
            fail: None,
        }))
        .expect("mount healthy");
        bus.mount_local(Arc::new(MockInitModule {
            id: "local/broken-module",
            fail: Some("acl denied"),
        }))
        .expect("mount broken fail");

        init_boot_modules(&orchestrator, true)
            .await
            .expect("failing installed module is isolated rather than aborting boot");

        assert!(bus.is_mounted("local/healthy-module"));
        assert!(!bus.is_mounted("local/broken-module"));

        let healthy_after = crate::module::ModuleState::load(&healthy_dirs.state())
            .expect("load healthy")
            .expect("healthy state");
        assert_eq!(healthy_after.last_error, None);

        let broken_after = crate::module::ModuleState::load(&broken_dirs.state())
            .expect("load broken")
            .expect("broken state");
        let recorded = broken_after.last_error.expect("broken last_error recorded");
        assert!(recorded.contains("local/broken-module"), "{recorded}");
        assert!(recorded.contains("acl denied"), "{recorded}");
    }
}

#[cfg(all(test, feature = "mq-zenoh"))]
mod mq_tests {
    use super::*;
    use crate::auth::PeerCredential;
    use crate::module::ModuleRpcExt;
    use std::net::SocketAddr;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn empty_central_accepts_module_channel_link() {
        let home = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(home.path());
        let server = KernelRuntime::start(
            KernelConfig::central(home.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("empty central starts");
        assert!(
            server.orchestrator().bus().central_link().is_some(),
            "central MQ transport must be open even with zero modules installed"
        );
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_paths(paths.clone()),
        )
        .await
        .expect("peer boots");
        let modules = peer
            .module_channel()
            .expect("module channel")
            .list()
            .await
            .expect("module list over empty central link");
        assert!(modules.is_empty());
        drop(peer);
        drop(server);
    }

    struct ModuleDistHarness {
        _dir: tempfile::TempDir,
        base_url: String,
        cred: PeerCredential,
        peer: KernelRuntime,
        _server: KernelRuntime,
    }

    async fn start_module_dist_harness(
        module_id: &str,
        manifest: serde_json::Value,
        files: &[(&str, &[u8])],
    ) -> ModuleDistHarness {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        let dirs = crate::module::ModuleDirs::new(&paths, module_id);
        std::fs::create_dir_all(dirs.code()).expect("module code dir");
        for (rel, bytes) in files {
            let dst = dirs.code().join(rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).expect("parent dir");
            }
            std::fs::write(dst, bytes).expect("file write");
        }
        std::fs::write(dirs.code().join("module.json"), manifest.to_string())
            .expect("manifest write");
        let state = crate::module::ModuleState::new(module_id, "0.1.0");
        state.save(&dirs.state()).expect("state save");

        let server = KernelRuntime::start(
            KernelConfig::central(dir.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("central starts");
        let base_url = format!("http://127.0.0.1:{}", server.port().unwrap());
        let cred = PeerCredential::key(&paths).expect("key");
        let peer = KernelRuntime::start(
            KernelConfig::peer(base_url.clone())
                .with_paths(paths)
                .with_credential(cred.clone()),
        )
        .await
        .expect("peer boots");
        ModuleDistHarness {
            _dir: dir,
            base_url,
            cred,
            peer,
            _server: server,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn central_serves_peer_manifest_and_authenticated_http_blobs() {
        let wasm_bytes = crate::module::test_network_listener_wasm();
        let expected_sha = crate::module::sha256_hex(&wasm_bytes);
        let manifest = serde_json::json!({
            "id": "local/demo-ui",
            "version": "0.4.0",
            "protocol": "0.1.2",
            "wasm": "demo_ui.wasm",
        });
        let h =
            start_module_dist_harness("local/demo-ui", manifest, &[("demo_ui.wasm", &wasm_bytes)])
                .await;

        let peer_manifest = h
            .peer
            .module_channel()
            .expect("module channel")
            .peer_manifest()
            .await
            .expect("peer manifest over central link");
        assert_eq!(peer_manifest.modules.len(), 1);
        let entry = &peer_manifest.modules[0];
        assert_eq!(entry.id, "local/demo-ui");
        assert_eq!(entry.manifest.id, "local/demo-ui");
        assert_eq!(entry.wasm_sha256, expected_sha);
        assert_eq!(entry.wasm_size, wasm_bytes.len() as u64);

        let fetched = crate::mq::MqClient::new(h.base_url.clone(), h.cred.clone())
            .fetch_blob(&expected_sha)
            .await
            .expect("authenticated http blob fetch");
        assert_eq!(fetched, wasm_bytes);

        let unauth = crate::mq::MqClient::new(
            h.base_url.clone(),
            crate::auth::PeerCredential::Token("invalid-token".into()),
        )
        .fetch_blob(&expected_sha)
        .await
        .expect_err("unauth blob fetch rejected");
        assert!(unauth.is_unauthorized(), "expected 401, got {unauth:?}");

        let wrong_token = crate::auth::derive_remote_token("wrong-secret").unwrap();
        let unauth_valid_fmt = crate::mq::MqClient::new(
            h.base_url.clone(),
            crate::auth::PeerCredential::Token(Arc::from(wrong_token)),
        )
        .fetch_blob(&expected_sha)
        .await
        .expect_err("wrong bearer token rejected");
        assert!(
            unauth_valid_fmt.is_unauthorized(),
            "expected 401, got {unauth_valid_fmt:?}"
        );

        let unknown_sha = "0".repeat(64);
        let missing = crate::mq::MqClient::new(h.base_url.clone(), h.cred.clone())
            .fetch_blob(&unknown_sha)
            .await
            .expect_err("missing blob returns 404");
        assert_eq!(missing.code(), "not_found");

        let bad_sha = crate::mq::MqClient::new(h.base_url.clone(), h.cred.clone())
            .fetch_blob("not-a-sha")
            .await
            .expect_err("bad sha returns invalid_request");
        assert_eq!(bad_sha.code(), "invalid_request");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn central_serves_http_module_over_bearer_origin_and_peer_capability_gateway() {
        let wasm_bytes = crate::module::test_http_echo_wasm();
        let expected_sha = crate::module::sha256_hex(&wasm_bytes);
        let manifest = serde_json::json!({
            "id": "local/demo-assets-http",
            "version": "0.4.0",
            "protocol": "0.1.2",
            "wasm": "view.wasm",
            "assets": "assets"
        });
        let h = start_module_dist_harness(
            "local/demo-assets-http",
            manifest,
            &[
                ("view.wasm", &wasm_bytes),
                ("assets/index.txt", b"hello-mod"),
            ],
        )
        .await;

        let peer_manifest = h
            .peer
            .module_channel()
            .expect("module channel")
            .peer_manifest()
            .await
            .expect("peer manifest");
        assert_eq!(peer_manifest.modules.len(), 1);
        let entry = &peer_manifest.modules[0];
        assert_eq!(entry.wasm_sha256, expected_sha);
        assert!(entry.assets_sha256.is_some());

        let sk = &entry.storage_key;
        let mod_origin =
            crate::locator::module_origin_url(&h.base_url, sk).expect("module origin url");
        assert!(
            mod_origin.starts_with(&format!("http://{sk}.localhost:")),
            "unexpected module origin: {mod_origin}"
        );
        let http = reqwest::Client::new();
        let token = h.cred.bearer_token().expect("bearer token");

        // Unauthenticated Central module request is rejected with 401.
        let unauth = http
            .get(format!("{mod_origin}/asset-text"))
            .send()
            .await
            .expect("unauth GET");
        assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

        // Authenticated Central module request serves its preopened /assets via WASM HTTP handler.
        let resp = http
            .get(format!("{mod_origin}/asset-text"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("GET /asset-text");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(resp.text().await.unwrap(), "hello-mod");

        // Peer SyncedModule carries signed Peer capability gateway URLs.
        h.peer.sync_modules().await.expect("peer sync");
        let synced = h.peer.current_modules();
        assert_eq!(synced.len(), 1);
        let peer_origin = synced[0]
            .peer_origin_url
            .as_deref()
            .expect("peer_origin_url populated");
        assert!(
            peer_origin.starts_with(&format!("http://{sk}-"))
                && peer_origin.contains(".localhost:"),
            "unexpected peer capability origin: {peer_origin}"
        );
        assert_eq!(synced[0].central_origin_url.as_deref(), Some(peer_origin));
        let peer_resp = http
            .get(format!("{peer_origin}/asset-text"))
            .send()
            .await
            .expect("GET peer /asset-text");
        assert_eq!(peer_resp.status(), reqwest::StatusCode::OK);
        assert_eq!(peer_resp.text().await.unwrap(), "hello-mod");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn central_boots_and_accepts_peer_link_when_installed_module_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        let dirs = crate::module::ModuleDirs::new(&paths, "local/broken-std");
        std::fs::create_dir_all(dirs.code()).expect("broken code dir");
        std::fs::write(dirs.code().join("module.json"), "{ not json").expect("broken manifest");
        let state = crate::module::ModuleState::new("local/broken-std", "0.1.0");
        state.save(&dirs.state()).expect("broken state");

        let server = KernelRuntime::start(
            KernelConfig::central(dir.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("central still starts when an installed module is corrupt");
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_paths(paths),
        )
        .await
        .expect("peer connects even when an installed module is corrupt");
        let channel = peer.module_channel().expect("module channel");
        let listed = channel.list().await.expect("module list");
        let broken = listed
            .iter()
            .find(|b| b.id == "local/broken-std")
            .expect("broken module remains visible for repair");
        assert!(broken.last_error.is_some(), "{broken:?}");

        let peer_manifest = channel
            .peer_manifest()
            .await
            .expect("peer_manifest skips corrupt module cleanly");
        assert!(peer_manifest.modules.is_empty());

        drop(peer);
        drop(server);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cold_booted_wasm_module_registers_gather_and_pubsub_subscriptions() {
        let wasm_bytes = crate::module::test_network_listener_wasm();
        let manifest = serde_json::json!({
            "id": "local/demo-ui",
            "version": "0.4.0",
            "protocol": "0.1.2",
            "wasm": "demo_ui.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "demo-ui", "version": "0.4.0" },
                "channels": {
                    "probe": {
                        "address": "test/ext/probe",
                        "x-default-permissions": "allow"
                    }
                },
                "operations": {
                    "gatherProbe": {
                        "action": "send",
                        "channel": { "$ref": "#/channels/probe" },
                        "x-mode": "gather"
                    },
                    "serveProbe": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/probe" },
                        "x-mode": "gather"
                    }
                }
            }
        });
        let h =
            start_module_dist_harness("local/demo-ui", manifest, &[("demo_ui.wasm", &wasm_bytes)])
                .await;

        let local_items = h
            ._server
            .bus()
            .gather_from(
                ModuleKey::host("host"),
                None,
                "test/ext/probe",
                b"cold-boot".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Local,
                    timeout_ms: Some(2_000),
                    trace_id: None,
                },
            )
            .await
            .expect("local gather succeeds");
        assert_eq!(local_items.len(), 1);
        assert_eq!(local_items[0].source.as_str(), "local/demo-ui");
        assert_eq!(
            local_items[0].outcome.as_deref(),
            Ok(&b"caller=host/host;seed=cold-boot"[..])
        );

        if let Some(mq_peer) = h.peer.peer_mq() {
            mq_peer
                .wait_linked(std::time::Duration::from_secs(5))
                .await
                .expect("peer linked");
        }
        let remote_items = h
            .peer
            .bus()
            .gather_from(
                ModuleKey::host("host"),
                None,
                "test/ext/probe",
                b"from-peer".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Central,
                    timeout_ms: Some(2_000),
                    trace_id: None,
                },
            )
            .await
            .expect("remote peer gather succeeds");
        assert_eq!(remote_items.len(), 1);
        assert_eq!(remote_items[0].source.as_str(), "local/demo-ui");
        assert_eq!(
            remote_items[0].outcome.as_deref(),
            Ok(&b"caller=host/host;seed=from-peer"[..])
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wildcard_central_and_ensure_embedded_return_loopback_connectable_url() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let central = start_central(
            KernelConfig::central(home.path())
                .with_bind("0.0.0.0:0".parse().unwrap())
                .with_exclusive_lock(true)
                .with_initial_config(serde_json::json!({})),
        )
        .await
        .expect("wildcard central boots");
        let port = central.port().expect("assigned port");
        assert_eq!(
            central.connectable_url(),
            format!("http://127.0.0.1:{port}")
        );
        assert!(!central.connectable_url().contains("0.0.0.0"));
        assert_eq!(
            running_central_url(&paths).as_deref(),
            Some(central.connectable_url())
        );
        // ensure_embedded_in against the running home returns the loopback URL, never 0.0.0.0.
        let embedded_url = ensure_embedded_in(&paths)
            .await
            .expect("ensure_embedded_in");
        assert_eq!(embedded_url, format!("http://127.0.0.1:{port}"));
        central.shutdown();
        drop(central);

        // Cold-start ensure_embedded_in (binding default wildcard 0.0.0.0) also returns loopback.
        let cold_home = tempfile::tempdir().expect("cold home");
        let cold_paths = RidePaths::new(cold_home.path());
        let cold_url = ensure_embedded_in(&cold_paths)
            .await
            .expect("cold ensure_embedded_in");
        assert!(
            cold_url.starts_with("http://127.0.0.1:"),
            "expected loopback connectable_url on cold start, got {cold_url}"
        );
        assert!(!cold_url.contains("0.0.0.0"));
        if let Some(rt) = EMBEDDED_RUNTIME
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            rt.shutdown();
            drop(rt);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ensure_embedded_in_falls_back_to_ephemeral_port_when_configured_port_is_busy() {
        let _occupier = std::net::TcpListener::bind(("0.0.0.0", DEFAULT_PORT)).ok();
        let home = tempfile::tempdir().expect("home");
        let server = start_embedded_with_fallback(KernelConfig::central(home.path()))
            .await
            .expect("falls back to ephemeral port when DEFAULT_PORT is busy");
        let assigned = server.port().expect("assigned port");
        assert_ne!(assigned, DEFAULT_PORT);
        assert_ne!(assigned, 0);
        server.shutdown();
    }
}
