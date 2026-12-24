//! Center (daemon) runtime startup, lock claim, Zenoh router serving,
//! embedded daemon management, and boot-time module isolation.

use std::collections::HashSet;
use std::fs::File;
use std::sync::{Arc, Mutex, OnceLock};

use super::{
    BootSession, KernelBootError, KernelConfig, KernelRuntime, KernelRuntimeInner, RuntimeMode,
    boot_orchestrator,
};
use crate::auth::AuthGate;
use crate::host::lock::{acquire_exclusive_lock, read_holder, record_holder};
pub(crate) use crate::host::lock::{last_daemon_port, running_daemon_url};
use crate::host::{DEFAULT_PORT, RidePaths};
use crate::shared_config::write_disk_object_atomic;
use crate::wasm::{ModuleKey, NodeRole, Orchestrator, WasmRuntime};
use crate::zenoh_net::ZenohCenter;

static EMBEDDED_RUNTIME: Mutex<Option<KernelRuntime>> = Mutex::new(None);

pub(crate) struct CenterState {
    pub(crate) port: Option<u16>,
    pub(crate) connectable_url: String,
    /// Router handle is declared BEFORE `_claim` so dropping `CenterState`
    /// shuts down the Zenoh router before releasing the `daemon.lock` file lock.
    pub(crate) center: Arc<ZenohCenter>,
    pub(crate) _claim: Option<File>,
}

pub(crate) fn global_wasm_runtime() -> Result<&'static WasmRuntime, String> {
    static GLOBAL_WASM: OnceLock<Result<WasmRuntime, String>> = OnceLock::new();
    GLOBAL_WASM
        .get_or_init(WasmRuntime::new)
        .as_ref()
        .map_err(Clone::clone)
}

/// Runs each cold-booted module's `start(ctx)` concurrently. An error in a
/// native module aborts the boot; an error in an installed disk module isolates
/// only that module (unmounts its modules and records `last_error` when
/// `persist_errors` is true).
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

    let to_start: Vec<(ModuleKey, _)> = bus.running_module_keys();
    let results = futures::future::join_all(to_start.into_iter().map(|(key, module)| {
        let bus_ref = &bus;
        async move {
            let scoped = bus_ref.scoped_for_module(&key, &module.manifest().capabilities);
            let res = module.start(&scoped).await;
            (key, res)
        }
    }))
    .await;

    for (key, res) in results {
        match res {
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

pub(crate) async fn start_center(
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
    let opened = ZenohCenter::open_router(config.bind, &auth)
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
        .unwrap_or_else(crate::zenoh_net::fresh_connect_id);
    let orchestrator = boot_orchestrator(
        &config.paths,
        NodeRole::Center,
        None,
        BootSession {
            session: opened.session.clone(),
            node_seg: crate::zenoh_net::protocol::CENTER_NODE_SEG.to_string(),
            connect_id,
            network_attached: true,
        },
        config.extensions,
        config.shared_state.clone(),
        Some(auth.clone()),
    )
    .await
    .map_err(KernelBootError::Wasm)?;

    let blob_orch = orchestrator.clone();
    let assets_orch = orchestrator.clone();
    let center = ZenohCenter::attach_with_http(
        orchestrator.clone(),
        opened,
        move |sha| {
            let Some(loader) = crate::module::bus_loader(&blob_orch.bus()) else {
                return Err("module loader unavailable".into());
            };
            loader.peer_blob(sha)
        },
        move |storage_key| {
            let Some(loader) = crate::module::bus_loader(&assets_orch.bus()) else {
                return Err("module loader unavailable".into());
            };
            loader.peer_assets_root(storage_key)
        },
    )
    .await
    .map_err(|message| KernelBootError::Bind {
        addr: config.bind,
        message,
    })?;
    if config.exclusive_lock {
        record_holder(&config.paths.daemon_holder(), Some(&connectable_url));
    }
    let bus = orchestrator.bus();
    Ok(KernelRuntime {
        inner: Arc::new(KernelRuntimeInner {
            role: NodeRole::Center,
            url,
            paths: config.paths,
            orchestrator,
            bus,
            shared_state: config.shared_state,
            mode: RuntimeMode::Center(CenterState {
                port: Some(port),
                connectable_url,
                center,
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

pub(crate) async fn ensure_embedded_in(paths: &RidePaths) -> Result<String, KernelBootError> {
    static EMBEDDED: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = EMBEDDED.lock().await;
    if let Some(url) = running_daemon_url(paths) {
        return Ok(url);
    }
    let mut config =
        KernelConfig::center_from_home(paths.root().to_path_buf())?.with_exclusive_lock(true);
    if let Some(port) = last_daemon_port(paths) {
        config = config.with_port(port);
    }
    // The daemon that just let go of the claim may still hold the port for a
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
    let started = match start_center(config.clone()).await {
        Err(KernelBootError::Bind { .. }) if config.bind.port() != DEFAULT_PORT => {
            start_center(config.with_port(DEFAULT_PORT)).await
        }
        other => other,
    };
    match started {
        Ok(runtime) => {
            let url = runtime.connectable_url().to_string();
            *EMBEDDED_RUNTIME.lock().unwrap_or_else(|e| e.into_inner()) = Some(runtime);
            Ok(url)
        }
        Err(KernelBootError::AlreadyRunning(_)) => {
            if let Some(url) = running_daemon_url(paths) {
                return Ok(url);
            }
            Err(KernelBootError::AlreadyRunning(None))
        }
        Err(err) => Err(err),
    }
}

fn acquire_claim(paths: &RidePaths) -> Result<File, KernelBootError> {
    std::fs::create_dir_all(paths.root())?;
    match acquire_exclusive_lock(&paths.daemon_lock())? {
        Ok(claim) => {
            let _ = std::fs::remove_file(paths.daemon_holder());
            Ok(claim)
        }
        Err(()) => {
            let pid = read_holder(&paths.daemon_holder()).map(|h| h.pid);
            Err(KernelBootError::AlreadyRunning(pid))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::ClientCredential;
    use crate::module::ModuleRpcExt;
    use crate::wasm::BusModule;
    use std::net::SocketAddr;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn empty_daemon_accepts_module_channel_link() {
        let home = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(home.path());
        let server = KernelRuntime::start(
            KernelConfig::center(home.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("empty daemon starts");
        assert!(
            server.orchestrator().bus().center_link().is_some(),
            "daemon Zenoh router must be open even with zero modules installed"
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
            .expect("module list over empty daemon link");
        assert!(modules.is_empty());
        drop(peer);
        drop(server);
    }

    struct ModuleDistHarness {
        _dir: tempfile::TempDir,
        base_url: String,
        cred: ClientCredential,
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
            KernelConfig::center(dir.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("daemon starts");
        let base_url = format!("http://127.0.0.1:{}", server.port().unwrap());
        let cred = ClientCredential::key(&paths).expect("key");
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
    async fn daemon_serves_peer_manifest_and_authenticated_http_blobs() {
        let wasm_bytes = crate::module::test_network_listener_wasm();
        let expected_sha = crate::module::sha256_hex(&wasm_bytes);
        let manifest = serde_json::json!({
            "id": "local/demo-ui",
            "version": "0.4.0",
            "protocol": "0.1.2",
            "wasm": "demo_ui.wasm",
            "listens": [],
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
            .expect("peer manifest over daemon link");
        assert!(!peer_manifest.asset_ticket.is_empty());
        assert_eq!(peer_manifest.modules.len(), 1);
        let entry = &peer_manifest.modules[0];
        assert_eq!(entry.id, "local/demo-ui");
        assert_eq!(entry.manifest.id, "local/demo-ui");
        assert_eq!(entry.wasm_sha256, expected_sha);
        assert_eq!(entry.wasm_size, wasm_bytes.len() as u64);

        let fetched = crate::zenoh_net::ZenohRpcClient::new(h.base_url.clone(), h.cred.clone())
            .fetch_blob(&expected_sha)
            .await
            .expect("authenticated http blob fetch");
        assert_eq!(fetched, wasm_bytes);

        let unauth = crate::zenoh_net::ZenohRpcClient::new(
            h.base_url.clone(),
            crate::auth::ClientCredential::Token("invalid-token".into()),
        )
        .fetch_blob(&expected_sha)
        .await
        .expect_err("unauth blob fetch rejected");
        assert!(unauth.is_unauthorized(), "expected 401, got {unauth:?}");

        let wrong_token = crate::auth::derive_remote_token("wrong-secret").unwrap();
        let unauth_valid_fmt = crate::zenoh_net::ZenohRpcClient::new(
            h.base_url.clone(),
            crate::auth::ClientCredential::Token(Arc::from(wrong_token)),
        )
        .fetch_blob(&expected_sha)
        .await
        .expect_err("wrong bearer token rejected");
        assert!(
            unauth_valid_fmt.is_unauthorized(),
            "expected 401, got {unauth_valid_fmt:?}"
        );

        let unknown_sha = "0".repeat(64);
        let missing = crate::zenoh_net::ZenohRpcClient::new(h.base_url.clone(), h.cred.clone())
            .fetch_blob(&unknown_sha)
            .await
            .expect_err("missing blob returns 404");
        assert_eq!(missing.code(), "not_found");

        let bad_sha = crate::zenoh_net::ZenohRpcClient::new(h.base_url.clone(), h.cred.clone())
            .fetch_blob("not-a-sha")
            .await
            .expect_err("bad sha returns invalid_request");
        assert_eq!(bad_sha.code(), "invalid_request");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn daemon_serves_ticket_gated_module_assets_over_http_with_csp() {
        let wasm_bytes = crate::module::test_network_listener_wasm();
        let expected_sha = crate::module::sha256_hex(&wasm_bytes);
        let manifest = serde_json::json!({
            "id": "local/demo-assets-http",
            "version": "0.4.0",
            "protocol": "0.1.2",
            "wasm": "view.wasm",
            "assets": "assets",
            "capabilities": ["storage:self"]
        });
        let h = start_module_dist_harness(
            "local/demo-assets-http",
            manifest,
            &[
                ("view.wasm", &wasm_bytes),
                ("assets/index.html", b"<html>hello-mod</html>"),
                ("assets/app.js", b"export const ok = 1;"),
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

        let ticket = &peer_manifest.asset_ticket;
        let sk = &entry.storage_key;
        let http = reqwest::Client::new();

        // Valid ticket serves HTML with strict per-module CSP and wildcard CORS.
        let html_resp = http
            .get(format!("{}/mods/{ticket}/{sk}/index.html", h.base_url))
            .send()
            .await
            .expect("GET index.html");
        assert_eq!(html_resp.status(), reqwest::StatusCode::OK);
        let csp = html_resp
            .headers()
            .get("content-security-policy")
            .expect("CSP header")
            .to_str()
            .unwrap()
            .to_string();
        assert!(csp.contains("default-src 'none'"), "csp={csp}");
        assert!(csp.contains("connect-src 'none'"), "csp={csp}");
        assert!(csp.contains(&format!("/mods/{ticket}/{sk}/")), "csp={csp}");
        assert_eq!(
            html_resp
                .headers()
                .get("access-control-allow-origin")
                .unwrap()
                .to_str()
                .unwrap(),
            "*"
        );
        assert_eq!(html_resp.text().await.unwrap(), "<html>hello-mod</html>");

        // JS subresource served with JS MIME type.
        let js_resp = http
            .get(format!("{}/mods/{ticket}/{sk}/app.js", h.base_url))
            .send()
            .await
            .expect("GET app.js");
        assert_eq!(js_resp.status(), reqwest::StatusCode::OK);
        assert_eq!(
            js_resp
                .headers()
                .get("content-type")
                .unwrap()
                .to_str()
                .unwrap(),
            "text/javascript; charset=utf-8"
        );

        // Wrong ticket rejected with 403.
        let bad_ticket = http
            .get(format!("{}/mods/wrong-ticket/{sk}/index.html", h.base_url))
            .send()
            .await
            .expect("wrong ticket");
        assert_eq!(bad_ticket.status(), reqwest::StatusCode::FORBIDDEN);

        // Path traversal rejected by server confinement (percent-encoded slash prevents client-side URL normalization).
        let traversal = http
            .get(format!(
                "{}/mods/{ticket}/{sk}/%2e%2e%2fmodule.json",
                h.base_url
            ))
            .send()
            .await
            .expect("traversal");
        assert_eq!(traversal.status(), reqwest::StatusCode::FORBIDDEN);

        // Peer SyncedModule carries the exact ticket-gated assets_base_url.
        h.peer.sync_modules().await.expect("peer sync");
        let synced = h.peer.current_modules();
        assert_eq!(synced.len(), 1);
        assert_eq!(
            synced[0].assets_base_url.as_deref(),
            Some(format!("{}/mods/{ticket}/{sk}", h.base_url).as_str())
        );
    }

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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn daemon_boots_and_accepts_client_link_when_installed_module_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        let dirs = crate::module::ModuleDirs::new(&paths, "local/broken-std");
        std::fs::create_dir_all(dirs.code()).expect("broken code dir");
        std::fs::write(dirs.code().join("module.json"), "{ not json").expect("broken manifest");
        let state = crate::module::ModuleState::new("local/broken-std", "0.1.0");
        state.save(&dirs.state()).expect("broken state");

        let server = KernelRuntime::start(
            KernelConfig::center(dir.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("daemon still starts when an installed module is corrupt");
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
            crate::module::LoaderContext::new(wasm, paths.clone(), NodeRole::Center),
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cold_booted_wasm_module_registers_gather_and_pubsub_subscriptions() {
        let wasm_bytes = crate::module::test_network_listener_wasm();
        let manifest = serde_json::json!({
            "id": "local/demo-ui",
            "version": "0.4.0",
            "protocol": "0.1.2",
            "wasm": "demo_ui.wasm",
            "listens": [],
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
                "local/test#probe",
                b"cold-boot".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Local,
                    timeout_ms: Some(2_000),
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

        if let Some(zpeer) = h.peer.peer_zpeer() {
            zpeer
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
                "local/test#probe",
                b"from-peer".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Center,
                    timeout_ms: Some(2_000),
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
    async fn wildcard_center_and_ensure_embedded_return_loopback_connectable_url() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = RidePaths::new(home.path());
        let center = start_center(
            KernelConfig::center(home.path())
                .with_bind("0.0.0.0:0".parse().unwrap())
                .with_exclusive_lock(true)
                .with_initial_config(serde_json::json!({})),
        )
        .await
        .expect("wildcard center boots");
        let port = center.port().expect("assigned port");
        assert_eq!(center.connectable_url(), format!("http://127.0.0.1:{port}"));
        assert!(!center.connectable_url().contains("0.0.0.0"));
        assert_eq!(
            running_daemon_url(&paths).as_deref(),
            Some(center.connectable_url())
        );
        // ensure_embedded_in against the running home returns the loopback URL, never 0.0.0.0.
        let embedded_url = ensure_embedded_in(&paths)
            .await
            .expect("ensure_embedded_in");
        assert_eq!(embedded_url, format!("http://127.0.0.1:{port}"));
        center.shutdown();
        drop(center);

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
}
