//! Booting an engine onto a fresh [`Orchestrator`] and serving it.
//!
//! The two boot functions prepare and mount every module a `bundle.json`
//! declares for their target, in declaration order — the multi-file shape the
//! split bundle needs. [`HostedWasmServer`] is what a caller holds while it
//! runs: dropping it aborts the listener and runs each mounted module's
//! `teardown`, so a stopped daemon leaves the document it reached.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use super::RidePaths;
use super::http::serve_orchestrator_http;
use crate::auth::{AuthGate, ClientCredential};
use crate::wasm::{ModuleTarget, Orchestrator, WasmRuntime};
use serde_json::Value;

/// A running Wasm-backed daemon instance hosted by [`Orchestrator`] and Axum.
pub struct HostedWasmServer {
    pub port: u16,
    pub orchestrator: Orchestrator,
    server: tokio::task::AbortHandle,
}

impl Drop for HostedWasmServer {
    fn drop(&mut self) {
        self.server.abort();
        // A graceful close is a retirement, not just an abort: the goodbye a
        // swap would run — each module's `teardown`, whose retire flushes
        // what the conversations still owe the disk — runs here too, so a
        // stopped daemon leaves the document it reached, and the next one
        // reads it. Spawned because Drop cannot await; the task owns the
        // orchestrator, so the stores outlive the goodbye instead of the
        // goodbye being lost with them. Outside a runtime there is nothing
        // to spawn on, and the store drops exactly as before.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let orchestrator = self.orchestrator.clone();
            runtime.spawn(async move {
                let modules = orchestrator.bus().running_modules();
                futures::future::join_all(modules.iter().map(|module| module.teardown())).await;
                drop(orchestrator);
            });
        }
    }
}

/// Boots a daemon on `bind` serving `paths`. Every module comes from a bundle
/// on disk: either the development override directory `engine_dir` (which holds
/// `bundle.json` + wasm, all permissions approved) or the installed bundles under
/// `<home>/bundles/`. A home with no bundles boots fine — the native HTTP doors
/// stay up so a caller can install one.
pub async fn serve_wasm_daemon(
    engine_dir: Option<&std::path::Path>,
    config_json: Option<&str>,
    bind: SocketAddr,
) -> Result<HostedWasmServer, String> {
    let home = config_json
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| value["home"].as_str().map(PathBuf::from))
        .unwrap_or_else(|| RidePaths::default().root().to_path_buf());
    let remote_secret = config_json
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| value["remote_secret"].as_str().map(str::to_string));
    // A direct boot names its workspace config in the envelope; write it to
    // `<home>/config.json`, the file the guest reads in its own `init`.
    if let Some(raw) = config_json
        && let Some(value) = serde_json::from_str::<Value>(raw).ok()
        && !value["config"].is_null()
    {
        let config_file = home.join("config.json");
        if !config_file.exists() {
            if let Some(parent) = config_file.parent() {
                std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
            }
            let mut body =
                serde_json::to_string_pretty(&value["config"]).map_err(|err| err.to_string())?;
            if let Some(secret) = &remote_secret {
                let mut object = value["config"].clone();
                if let Some(map) = object.as_object_mut() {
                    map.insert(
                        "remote_secret".into(),
                        serde_json::Value::String(secret.clone()),
                    );
                }
                body = serde_json::to_string_pretty(&object).map_err(|err| err.to_string())?;
            }
            std::fs::write(&config_file, body).map_err(|err| err.to_string())?;
        }
    }
    serve_daemon_with_auth(bind, &RidePaths::new(home), remote_secret, engine_dir).await
}

/// The boot both entry points end in: the home and the secret are settled,
/// and the modules on disk are mounted. Each mounted module then runs its
/// `init` hook before the HTTP gateway starts answering.
pub(crate) async fn serve_daemon_with_auth(
    bind: SocketAddr,
    paths: &RidePaths,
    remote_secret: Option<String>,
    engine_dir: Option<&std::path::Path>,
) -> Result<HostedWasmServer, String> {
    let auth = AuthGate::open(paths).map_err(|err| err.to_string())?;
    auth.admit(remote_secret).map_err(|err| err.to_string())?;
    let orchestrator = boot_wasm_orchestrator(paths, engine_dir)?;
    orchestrator
        .bus()
        .init_all()
        .await
        .map_err(|e| e.to_string())?;
    let (bound, server) = serve_orchestrator_http(orchestrator.clone(), bind, auth)
        .await
        .map_err(|e| format!("bind {bind}: {e}"))?;
    Ok(HostedWasmServer {
        port: bound.port(),
        orchestrator,
        server,
    })
}

pub(crate) fn global_wasm_runtime() -> Result<&'static WasmRuntime, String> {
    static GLOBAL_WASM: std::sync::OnceLock<Result<WasmRuntime, String>> =
        std::sync::OnceLock::new();
    GLOBAL_WASM
        .get_or_init(WasmRuntime::new)
        .as_ref()
        .map_err(Clone::clone)
}

/// Boots an [`Orchestrator`] whose modules all come from disk: an optional
/// development override directory, or the installed bundles under `<home>/bundles/`.
/// No module name or file name is assumed by the kernel — each bundle's own
/// `bundle.json` declares what it brings.
pub fn boot_wasm_orchestrator(
    paths: &RidePaths,
    engine_dir: Option<&std::path::Path>,
) -> Result<Orchestrator, String> {
    let wasm = global_wasm_runtime()?;
    let loader = Arc::new(crate::bundle::ModuleLoader::new(
        crate::bundle::LoaderContext::new(wasm.clone(), paths.clone(), ModuleTarget::Kernel),
    ));
    let orchestrator = Orchestrator::new().with_loader(loader.clone());
    // The hub exists before any module does: a daemon booted on an empty home
    // with zero installed bundles still has to accept WebSocket links so a
    // client can install its first bundle over `kernel::bundles`.
    orchestrator.init_connections(None, None);
    let mut overridden = Vec::new();
    if let Some(dir) = engine_dir {
        // A development override is one more bundle; installed bundles still
        // mount, except a same-named one the override already replaced.
        overridden.extend(loader.mount_override_dir(&orchestrator, dir)?);
    }
    loader.mount_installed(&orchestrator, &overridden)?;
    Ok(orchestrator)
}

/// Boots a `ModuleTarget::Client` [`Orchestrator`] from disk the same way. The
/// credential rides on every mounted module's context through the loader, and
/// the remote URL drives the one dial this boot performs.
pub async fn boot_client_orchestrator(
    paths: &RidePaths,
    credential: ClientCredential,
    allow_takeover: bool,
    remote_url: Option<String>,
    engine_dir: Option<&std::path::Path>,
) -> Result<Orchestrator, String> {
    boot_client_orchestrator_inner(
        paths,
        credential,
        allow_takeover,
        remote_url,
        engine_dir,
        true,
    )
    .await
}

/// Boots a thin `ModuleTarget::Client` [`Orchestrator`] with only the native
/// kernel bridge and connection hub, ready to pull and mount bundles from its
/// daemon after linking.
pub async fn boot_thin_client_orchestrator(
    paths: &RidePaths,
    credential: ClientCredential,
    allow_takeover: bool,
    remote_url: Option<String>,
) -> Result<Orchestrator, String> {
    boot_client_orchestrator_inner(paths, credential, allow_takeover, remote_url, None, false).await
}

async fn boot_client_orchestrator_inner(
    paths: &RidePaths,
    credential: ClientCredential,
    allow_takeover: bool,
    remote_url: Option<String>,
    engine_dir: Option<&std::path::Path>,
    mount_installed: bool,
) -> Result<Orchestrator, String> {
    let wasm = global_wasm_runtime()?;
    let loader = Arc::new(crate::bundle::ModuleLoader::new(
        crate::bundle::LoaderContext::new(wasm.clone(), paths.clone(), ModuleTarget::Client)
            .with_client(credential.clone(), allow_takeover),
    ));
    let orchestrator = Orchestrator::for_client().with_loader(loader.clone());
    // The hub exists before any module does: a fresh client with no bundle yet
    // still has to dial its daemon to ask for one.
    let connections =
        orchestrator.init_connections(Some(credential), allow_takeover.then(|| paths.clone()));
    let mut overridden = Vec::new();
    if let Some(dir) = engine_dir {
        overridden.extend(loader.mount_override_dir(&orchestrator, dir)?);
    }
    if mount_installed {
        loader.mount_installed(&orchestrator, &overridden)?;
    }
    // A cold boot runs every module's `init` here, before anyone calls into a
    // slice. The one remote dial belongs here too — not in each instantiation.
    orchestrator
        .bus()
        .init_all()
        .await
        .map_err(|e| e.to_string())?;
    if let Some(url) = remote_url {
        connections.spawn_remote(orchestrator.bus(), url);
    }
    Ok(orchestrator)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn empty_daemon_accepts_bundle_channel_link() {
        let dir = std::env::temp_dir().join(format!(
            "ride-empty-daemon-link-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("temp home");
        let paths = RidePaths::new(&dir);
        let server =
            serve_daemon_with_auth(SocketAddr::from(([127, 0, 0, 1], 0)), &paths, None, None)
                .await
                .expect("empty daemon starts");
        assert!(
            server.orchestrator.connections().is_some(),
            "daemon connection hub must be open even with zero bundles installed"
        );
        let client = boot_client_orchestrator(
            &paths,
            ClientCredential::key(&paths).expect("key"),
            true,
            Some(format!("http://127.0.0.1:{}", server.port)),
            None,
        )
        .await
        .expect("client boots");
        let bundles = client
            .bundle_channel()
            .expect("bundle channel")
            .list()
            .await
            .expect("bundle list over empty daemon link");
        assert!(bundles.is_empty());
        if let Some(connections) = client.connections() {
            connections.shutdown();
        }
        drop(client);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct BundleDistHarness {
        dir: std::path::PathBuf,
        base_url: String,
        cred: ClientCredential,
        client: Orchestrator,
        _server: HostedWasmServer,
    }

    impl Drop for BundleDistHarness {
        fn drop(&mut self) {
            if let Some(connections) = self.client.connections() {
                connections.shutdown();
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn start_bundle_dist_harness(
        bundle_name: &str,
        manifest: serde_json::Value,
        files: &[(&str, &[u8])],
    ) -> BundleDistHarness {
        let dir = std::env::temp_dir().join(format!(
            "ride-{bundle_name}-dist-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("temp home");
        let paths = RidePaths::new(&dir);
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
        let mut state = crate::bundle::BundleState::new(bundle_name, "0.1.0");
        state.enabled = true;
        state.save(&dirs.state()).expect("state save");

        let server =
            serve_daemon_with_auth(SocketAddr::from(([127, 0, 0, 1], 0)), &paths, None, None)
                .await
                .expect("daemon starts");
        let base_url = format!("http://127.0.0.1:{}", server.port);
        let cred = ClientCredential::key(&paths).expect("key");
        let client =
            boot_thin_client_orchestrator(&paths, cred.clone(), true, Some(base_url.clone()))
                .await
                .expect("thin client boots");
        BundleDistHarness {
            dir,
            base_url,
            cred,
            client,
            _server: server,
        }
    }

    #[tokio::test]
    async fn daemon_serves_client_manifest_and_authenticated_blobs() {
        let wasm_bytes = b"\x00asm\x01\x00\x00\x00demo-client-blob".to_vec();
        let expected_sha = crate::bundle::sha256_hex(&wasm_bytes);
        let manifest = serde_json::json!({
            "name": "demo-ui",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "permissions": { "dangerous": [] },
            "modules": [{
                "name": "demo-ui-client",
                "version": "0.1.0",
                "target": "client",
                "phase": "extension",
                "wasm": "demo_ui.wasm",
                "emits": [],
                "accepts": [],
                "listens": [],
            }]
        });
        let h =
            start_bundle_dist_harness("demo-ui", manifest, &[("demo_ui.wasm", &wasm_bytes)]).await;

        let client_manifest = h
            .client
            .bundle_channel()
            .expect("bundle channel")
            .client_manifest()
            .await
            .expect("client manifest over daemon link");
        assert_eq!(client_manifest.modules.len(), 1);
        let entry = &client_manifest.modules[0];
        assert_eq!(entry.bundle, "demo-ui");
        assert_eq!(entry.manifest.name, "demo-ui-client");
        assert_eq!(entry.sha256, expected_sha);
        assert_eq!(entry.size, wasm_bytes.len() as u64);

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
    async fn daemon_serves_tui_wasm_blobs_over_http_endpoint() {
        let tui_bytes = b"\x00asm\x01\x00\x00\x00demo-tui-http".to_vec();
        let expected_sha = crate::bundle::sha256_hex(&tui_bytes);
        let manifest = serde_json::json!({
            "name": "demo-tui-http",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "tui-view-mod",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "tui": {
                    "wasm": "tui/view.wasm",
                    "routes": [{ "path": "/main", "label": "Main", "is_default": true }],
                    "commands": [{ "id": "main.open", "label": "Main", "route_path": "/main" }],
                    "shared_context_topics": ["topic.a"],
                    "capabilities": ["storage:self"]
                }
            }]
        });
        let h =
            start_bundle_dist_harness("demo-tui-http", manifest, &[("tui/view.wasm", &tui_bytes)])
                .await;

        let client_manifest = h
            .client
            .bundle_channel()
            .expect("bundle channel")
            .client_manifest()
            .await
            .expect("client manifest");
        assert_eq!(client_manifest.modules.len(), 1);
        let entry = &client_manifest.modules[0];
        assert_eq!(entry.tui_sha256.as_deref(), Some(expected_sha.as_str()));
        assert_eq!(entry.tui_size, Some(tui_bytes.len() as u64));

        let fetched = crate::http_client::fetch_bundle_blob(&h.base_url, &h.cred, &expected_sha)
            .await
            .expect("tui blob fetch over /api/bundles/blobs/{sha256}");
        assert_eq!(fetched, tui_bytes);
    }
}
