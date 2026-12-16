//! Center (daemon) runtime startup, lock claim, HTTP/WebSocket serving,
//! embedded daemon management, and boot-time bundle isolation.

use std::collections::HashSet;
use std::fs::File;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use super::{
    AbortGuard, KernelBootError, KernelConfig, KernelRuntime, KernelRuntimeInner, RuntimeMode,
    boot_orchestrator,
};
use crate::auth::AuthGate;
use crate::host::http::serve_orchestrator_http;
use crate::host::lock::{acquire_exclusive_lock, is_file_locked};
use crate::host::{DEFAULT_PORT, RidePaths, local_url};
use crate::wasm::lifecycle::emit_service_changed;
use crate::wasm::topology::resolve_boot_layers;
use crate::wasm::{ModuleKey, ModuleManifest, NodeRole, Orchestrator, WasmRuntime};

#[derive(Serialize, Deserialize)]
struct Holder {
    pid: u32,
    url: Option<String>,
}

static EMBEDDED_RUNTIME: Mutex<Option<KernelRuntime>> = Mutex::new(None);

pub(crate) struct CenterState {
    pub(crate) port: u16,
    /// Server handle is declared BEFORE `_claim` so dropping `CenterState`
    /// aborts the HTTP/Wasm server before releasing the `daemon.lock` file lock.
    pub(crate) server: AbortGuard,
    pub(crate) _claim: Option<File>,
}

pub(crate) fn global_wasm_runtime() -> Result<&'static WasmRuntime, String> {
    static GLOBAL_WASM: OnceLock<Result<WasmRuntime, String>> = OnceLock::new();
    GLOBAL_WASM
        .get_or_init(WasmRuntime::new)
        .as_ref()
        .map_err(Clone::clone)
}

/// Runs each cold-booted module's `start(ctx)` in cross-bundle `requires` DAG
/// layer order (parallel within each layer). An error in a native module
/// aborts the boot; an error in an installed disk bundle isolates only that
/// bundle (unmounts its modules and records `last_error` when `persist_errors`
/// is true). Modules whose `requires` cannot be satisfied enter `waiting`
/// without crashing the daemon.
pub(crate) async fn init_boot_modules(
    orchestrator: &Orchestrator,
    persist_errors: bool,
) -> Result<(), String> {
    let bus = orchestrator.bus();
    let loader = persist_errors.then(|| bus.loader()).flatten();
    let mut failed_bundles: HashSet<String> = HashSet::new();
    let mut ok_bundles: HashSet<String> = HashSet::new();

    let plan = loop {
        let running = bus.running_module_keys();
        let manifests: Vec<(ModuleKey, ModuleManifest)> = running
            .iter()
            .map(|(k, m)| (k.clone(), m.manifest()))
            .collect();
        let refs: Vec<(ModuleKey, &ModuleManifest)> =
            manifests.iter().map(|(k, m)| (k.clone(), m)).collect();
        match resolve_boot_layers(&refs) {
            Ok(plan) => break plan,
            Err(cycle_err) => {
                // Find the first non-native bundle referenced in the cycle and isolate it.
                let offender = manifests.iter().find_map(|(key, _)| {
                    (key.bundle != "host" && cycle_err.contains(&key.to_string()))
                        .then(|| key.bundle.clone())
                });
                let Some(b) = offender else {
                    return Err(cycle_err);
                };
                if !persist_errors {
                    return Err(cycle_err);
                }
                eprintln!("bundle `{b}` isolated during boot: {cycle_err}");
                failed_bundles.insert(b.clone());
                let siblings: Vec<String> = running
                    .iter()
                    .filter(|(k, _)| k.bundle == b)
                    .map(|(k, _)| k.module.clone())
                    .collect();
                for sibling in siblings {
                    let _ = bus.unmount_key(&b, &sibling).await;
                }
                if let Some(loader) = &loader {
                    loader.record_bundle_error(&b, Some(cycle_err));
                }
            }
        }
    };

    for waiting in plan.waiting {
        let key = ModuleKey::new(&waiting.bundle, &waiting.module);
        bus.move_to_waiting(&key, waiting.missing_requires);
    }

    for layer in plan.layers {
        let mut to_start = Vec::new();
        for key in layer {
            if key.bundle != "host" && failed_bundles.contains(&key.bundle) {
                continue;
            }
            let Some((_, module)) = bus
                .running_module_keys()
                .into_iter()
                .find(|(k, _)| k == &key)
            else {
                continue;
            };
            let manifest = module.manifest();
            let missing = bus.missing_requires_for(&key, &manifest.requires);
            if !missing.is_empty() {
                bus.move_to_waiting(&key, missing);
                continue;
            }
            to_start.push((key, manifest, module));
        }

        let results =
            futures::future::join_all(to_start.into_iter().map(|(key, manifest, module)| {
                let bus_ref = &bus;
                async move {
                    let res = module.start(bus_ref).await;
                    (key, manifest, res)
                }
            }))
            .await;

        for (key, manifest, res) in results {
            match res {
                Ok(()) => {
                    bus.mark_started(&key);
                    emit_service_changed(&bus, &key, &manifest, "ready").await;
                    if key.bundle != "host" && !failed_bundles.contains(&key.bundle) {
                        ok_bundles.insert(key.bundle);
                    }
                }
                Err(err) => {
                    let msg = format!("module `{}` start failed: {err}", key.module);
                    if key.bundle == "host" || !persist_errors {
                        return Err(msg);
                    }
                    eprintln!("bundle `{}` isolated during boot: {msg}", key.bundle);
                    failed_bundles.insert(key.bundle.clone());
                    ok_bundles.remove(&key.bundle);
                    let siblings: Vec<String> = bus
                        .running_module_keys()
                        .into_iter()
                        .filter(|(k, _)| k.bundle == key.bundle)
                        .map(|(k, _)| k.module)
                        .collect();
                    for sibling in siblings {
                        let _ = bus.unmount_key(&key.bundle, &sibling).await;
                    }
                    if let Some(loader) = &loader {
                        loader.record_bundle_error(&key.bundle, Some(msg));
                    }
                }
            }
        }
    }

    if let Some(loader) = &loader {
        for b in ok_bundles {
            loader.record_bundle_error(&b, None);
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
            std::fs::write(
                &config_file,
                serde_json::to_string_pretty(&value)
                    .map_err(|err| KernelBootError::Wasm(err.to_string()))?,
            )?;
        }
    }

    let auth =
        AuthGate::open(&config.paths).map_err(|err| KernelBootError::Wasm(err.to_string()))?;
    auth.admit(remote_secret)
        .map_err(|err| KernelBootError::Wasm(err.to_string()))?;
    let orchestrator = boot_orchestrator(&config.paths, NodeRole::Center, None, config.extensions)
        .await
        .map_err(KernelBootError::Wasm)?;

    let (bound, server) = serve_orchestrator_http(orchestrator.clone(), config.bind, auth)
        .await
        .map_err(|e| KernelBootError::Bind {
            addr: config.bind,
            message: format!("bind {}: {e}", config.bind),
        })?;
    let port = bound.port();
    let url = local_url(port);
    if config.exclusive_lock {
        record_holder(&config.paths.daemon_holder(), Some(&url));
    }
    let bus = orchestrator.bus();
    Ok(KernelRuntime {
        inner: Arc::new(KernelRuntimeInner {
            role: NodeRole::Center,
            url,
            paths: config.paths,
            orchestrator,
            bus,
            mode: RuntimeMode::Center(CenterState {
                port,
                server: AbortGuard(server),
                _claim: claim,
            }),
        }),
    })
}

pub(crate) fn running_daemon_url(paths: &RidePaths) -> Option<String> {
    if is_file_locked(&paths.daemon_lock()) {
        read_holder(&paths.daemon_holder())?.url
    } else {
        None
    }
}

pub(crate) fn last_daemon_port(paths: &RidePaths) -> Option<u16> {
    let url = read_holder(&paths.daemon_holder())?.url?;
    url.rsplit_once(':')?.1.parse().ok()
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
    let started = match KernelRuntime::start(config.clone()).await {
        Err(KernelBootError::Bind { .. }) if config.bind.port() != DEFAULT_PORT => {
            KernelRuntime::start(config.with_port(DEFAULT_PORT)).await
        }
        other => other,
    };
    match started {
        Ok(runtime) => {
            let url = runtime.url().to_string();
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

fn record_holder(path: &Path, url: Option<&str>) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::ClientCredential;
    use crate::wasm::BusModule;
    use std::net::SocketAddr;

    #[tokio::test]
    async fn empty_daemon_accepts_bundle_channel_link() {
        let home = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(home.path());
        let server = KernelRuntime::start(
            KernelConfig::center(home.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("empty daemon starts");
        assert!(
            server.orchestrator().connections().is_some(),
            "daemon connection hub must be open even with zero bundles installed"
        );
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_paths(paths.clone()),
        )
        .await
        .expect("peer boots");
        let bundles = peer
            .bundle_channel()
            .expect("bundle channel")
            .list()
            .await
            .expect("bundle list over empty daemon link");
        assert!(bundles.is_empty());
        drop(peer);
        drop(server);
    }

    struct BundleDistHarness {
        _dir: tempfile::TempDir,
        base_url: String,
        cred: ClientCredential,
        peer: KernelRuntime,
        _server: KernelRuntime,
    }

    async fn start_bundle_dist_harness(
        bundle_name: &str,
        manifest: serde_json::Value,
        files: &[(&str, &[u8])],
    ) -> BundleDistHarness {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        let dirs = crate::bundle::BundleDirs::new(&paths, bundle_name);
        std::fs::create_dir_all(dirs.code()).expect("bundle code dir");
        for (rel, bytes) in files {
            let dst = dirs.code().join(rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).expect("parent dir");
            }
            std::fs::write(dst, bytes).expect("file write");
        }
        std::fs::write(dirs.code().join("bundle.json"), manifest.to_string())
            .expect("manifest write");
        let state = crate::bundle::BundleState::new(bundle_name, "0.1.0");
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
        BundleDistHarness {
            _dir: dir,
            base_url,
            cred,
            peer,
            _server: server,
        }
    }

    #[tokio::test]
    async fn daemon_serves_peer_manifest_and_authenticated_blobs() {
        let wasm_bytes = crate::bundle::test_network_listener_wasm();
        let expected_sha = crate::bundle::sha256_hex(&wasm_bytes);
        let manifest = serde_json::json!({
            "name": "demo-ui",
            "version": "0.3.0",
            "protocol": "0.3.0",
            "modules": [{
                "name": "demo-ui-peer",
                "version": "0.3.0",
                "wasm": "demo_ui.wasm",
                "emits": [],
                "listens": [],
            }]
        });
        let h =
            start_bundle_dist_harness("demo-ui", manifest, &[("demo_ui.wasm", &wasm_bytes)]).await;

        let peer_manifest = h
            .peer
            .bundle_channel()
            .expect("bundle channel")
            .peer_manifest()
            .await
            .expect("peer manifest over daemon link");
        assert_eq!(peer_manifest.modules.len(), 1);
        let entry = &peer_manifest.modules[0];
        assert_eq!(entry.bundle, "demo-ui");
        assert_eq!(entry.manifest.name, "demo-ui-peer");
        assert_eq!(entry.wasm_sha256, expected_sha);
        assert_eq!(entry.wasm_size, wasm_bytes.len() as u64);

        let fetched = crate::http_client::fetch_bundle_blob(&h.base_url, &h.cred, &expected_sha)
            .await
            .expect("authenticated blob fetch");
        assert_eq!(fetched, wasm_bytes);

        let http = crate::socket::http_client_for(&h.base_url);
        let unauth = http
            .get(format!("{}/api/bundles/blobs/{expected_sha}", h.base_url))
            .send()
            .await
            .expect("unauth request");
        assert_eq!(unauth.status(), 401);

        let token = h.cred.token().expect("token");
        let unknown_sha = "0".repeat(64);
        let missing = http
            .get(format!("{}/api/bundles/blobs/{unknown_sha}", h.base_url))
            .header("cookie", format!("{}={token}", crate::auth::SESSION_COOKIE))
            .send()
            .await
            .expect("missing request");
        assert_eq!(missing.status(), 404);

        let bad_sha = http
            .get(format!("{}/api/bundles/blobs/not-a-sha", h.base_url))
            .header("cookie", format!("{}={token}", crate::auth::SESSION_COOKIE))
            .send()
            .await
            .expect("bad sha request");
        assert_eq!(bad_sha.status(), 400);
    }

    #[tokio::test]
    async fn daemon_serves_assets_and_wasm_blobs_over_http_endpoint() {
        let wasm_bytes = crate::bundle::test_network_listener_wasm();
        let expected_sha = crate::bundle::sha256_hex(&wasm_bytes);
        let manifest = serde_json::json!({
            "name": "demo-assets-http",
            "version": "0.3.0",
            "protocol": "0.3.0",
            "modules": [{
                "name": "assets-view-mod",
                "version": "0.3.0",
                "wasm": "view.wasm",
                "assets": "assets",
                "capabilities": ["storage:self"]
            }]
        });
        let h = start_bundle_dist_harness(
            "demo-assets-http",
            manifest,
            &[
                ("view.wasm", &wasm_bytes),
                ("assets/index.html", b"<html/>"),
            ],
        )
        .await;

        let peer_manifest = h
            .peer
            .bundle_channel()
            .expect("bundle channel")
            .peer_manifest()
            .await
            .expect("peer manifest");
        assert_eq!(peer_manifest.modules.len(), 1);
        let entry = &peer_manifest.modules[0];
        assert_eq!(entry.wasm_sha256, expected_sha);
        assert_eq!(entry.wasm_size, wasm_bytes.len() as u64);
        assert!(entry.assets_sha256.is_some());

        let fetched = crate::http_client::fetch_bundle_blob(&h.base_url, &h.cred, &expected_sha)
            .await
            .expect("wasm blob fetch over /api/bundles/blobs/{sha256}");
        assert_eq!(fetched, wasm_bytes);
    }

    struct MockInitModule {
        name: &'static str,
        bundle: Option<&'static str>,
        fail: Option<&'static str>,
    }

    impl BusModule for MockInitModule {
        fn manifest(&self) -> crate::wasm::ModuleManifest {
            crate::wasm::ModuleManifest::new(self.name)
        }

        fn bundle_name(&self) -> Option<&str> {
            self.bundle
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
    async fn daemon_boots_and_accepts_client_link_when_installed_bundle_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        let dirs = crate::bundle::BundleDirs::new(&paths, "broken-std");
        std::fs::create_dir_all(dirs.code()).expect("broken code dir");
        std::fs::write(dirs.code().join("bundle.json"), "{ not json").expect("broken manifest");
        let state = crate::bundle::BundleState::new("broken-std", "0.1.0");
        state.save(&dirs.state()).expect("broken state");

        let server = KernelRuntime::start(
            KernelConfig::center(dir.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        )
        .await
        .expect("daemon still starts when an installed bundle is corrupt");
        let peer = KernelRuntime::start(
            KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
                .with_paths(paths),
        )
        .await
        .expect("peer connects even when an installed bundle is corrupt");
        let channel = peer.bundle_channel().expect("bundle channel");
        let listed = channel.list().await.expect("bundle list");
        let broken = listed
            .iter()
            .find(|b| b.name == "broken-std")
            .expect("broken bundle remains visible for repair");
        assert!(broken.last_error.is_some(), "{broken:?}");

        let peer_manifest = channel
            .peer_manifest()
            .await
            .expect("peer_manifest skips corrupt bundle cleanly");
        assert!(peer_manifest.modules.is_empty());

        drop(peer);
        drop(server);
    }

    #[tokio::test]
    async fn init_boot_modules_isolates_failing_installed_bundle_and_keeps_healthy_bundles() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());

        let healthy_dirs = crate::bundle::BundleDirs::new(&paths, "healthy-bundle");
        let mut healthy_state = crate::bundle::BundleState::new("healthy-bundle", "0.1.0");
        healthy_state.last_error = Some("stale error".into());
        healthy_state
            .save(&healthy_dirs.state())
            .expect("save healthy state");

        let broken_dirs = crate::bundle::BundleDirs::new(&paths, "broken-bundle");
        let broken_state = crate::bundle::BundleState::new("broken-bundle", "0.1.0");
        broken_state
            .save(&broken_dirs.state())
            .expect("save broken state");

        let wasm = global_wasm_runtime().expect("wasm runtime").clone();
        let loader = Arc::new(crate::bundle::ModuleLoader::new(
            crate::bundle::LoaderContext::new(wasm, paths.clone(), NodeRole::Center),
        ));
        let orchestrator = Orchestrator::new().with_loader(loader);
        let bus = orchestrator.bus();

        bus.stage_boot_local(Arc::new(MockInitModule {
            name: "healthy-mod",
            bundle: Some("healthy-bundle"),
            fail: None,
        }))
        .expect("mount healthy");
        bus.stage_boot_local(Arc::new(MockInitModule {
            name: "broken-sibling",
            bundle: Some("broken-bundle"),
            fail: None,
        }))
        .expect("mount broken sibling");
        bus.stage_boot_local(Arc::new(MockInitModule {
            name: "broken-fail",
            bundle: Some("broken-bundle"),
            fail: Some("acl denied"),
        }))
        .expect("mount broken fail");

        init_boot_modules(&orchestrator, true)
            .await
            .expect("failing installed bundle is isolated rather than aborting boot");

        assert!(bus.is_mounted("healthy-bundle", "healthy-mod"));
        assert!(!bus.is_mounted("broken-bundle", "broken-sibling"));
        assert!(!bus.is_mounted("broken-bundle", "broken-fail"));

        let healthy_after = crate::bundle::BundleState::load(&healthy_dirs.state())
            .expect("load healthy")
            .expect("healthy state");
        assert_eq!(healthy_after.last_error, None);

        let broken_after = crate::bundle::BundleState::load(&broken_dirs.state())
            .expect("load broken")
            .expect("broken state");
        let recorded = broken_after.last_error.expect("broken last_error recorded");
        assert!(recorded.contains("broken-fail"), "{recorded}");
        assert!(recorded.contains("acl denied"), "{recorded}");
    }
}
