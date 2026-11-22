//! Booting an engine onto a fresh [`Orchestrator`] and serving it.
//!
//! The two boot functions prepare and mount every module a `bundle.json`
//! declares for their target, in declaration order — the multi-file shape the
//! split bundle needs. [`HostedWasmServer`] is what a caller holds while it
//! runs: dropping it aborts the listener and runs each mounted module's
//! `teardown`, so a stopped daemon leaves the document it reached.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use super::RidePaths;
use super::http::serve_orchestrator_http;
use crate::auth::{AuthGate, ClientCredential};
use crate::wasm::{
    BundleContext, BundleManifest, ModuleManifest, ModuleTarget, Orchestrator, WasmRuntime,
};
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

/// Boots the engine's files onto a fresh [`Orchestrator`], calls the typed
/// `workspace.open` export, and starts serving HTTP + WebSocket on `bind`.
///
/// The open context names the home and, in its `config_json`, carries the
/// daemon's `remote_secret`. That secret is the kernel's — it admits it into
/// the gate and the guest must never see it — so it is lifted out here and
/// stripped from what the guest is handed. [`Daemon::new`] already knows both
/// and goes straight to [`serve_daemon_with_auth`], which is why this entry
/// point (the one every integration test uses) parses them back out.
/// The engine identity carried in a state bag, when the caller put one
/// there. A boot through `Daemon::new` names its engine; a test that boots
/// directly may name one too. Empty means the instance names no engine.
fn engine_identity_from_state(state: &[(String, String)]) -> Option<crate::wasm::EngineIdentity> {
    let read = |key: &str| {
        state
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    };
    Some(crate::wasm::EngineIdentity {
        source: read("engine.source")?,
        path: read("engine.path").unwrap_or_default(),
    })
}

pub async fn serve_wasm_daemon(
    modules: &HashMap<String, Vec<u8>>,
    init: crate::std_bindings::WorkspaceOpenContext,
    bind: SocketAddr,
) -> Result<HostedWasmServer, String> {
    let config: Value =
        serde_json::from_str(&init.config_json).map_err(|err| format!("daemon config: {err}"))?;
    let home = config["home"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| RidePaths::default().root().to_path_buf());
    let remote_secret = config["remote_secret"].as_str().map(str::to_string);
    let engine = engine_identity_from_state(&init.state);
    // The guest no longer receives its config over a channel: it reads
    // `<home>/config.json`. A test that boots directly names the config in
    // this envelope, so write it to the file the guest will open. A daemon
    // booted through `Daemon::new` already has the file and leaves it alone.
    let config_file = home.join("config.json");
    if !config_file.exists() && !config["config"].is_null() {
        if let Some(parent) = config_file.parent() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let mut body =
            serde_json::to_string_pretty(&config["config"]).map_err(|err| err.to_string())?;
        if let Some(secret) = &remote_secret {
            let mut value = config["config"].clone();
            if let Some(object) = value.as_object_mut() {
                object.insert(
                    "remote_secret".into(),
                    serde_json::Value::String(secret.clone()),
                );
            }
            body = serde_json::to_string_pretty(&value).map_err(|err| err.to_string())?;
        }
        std::fs::write(&config_file, body).map_err(|err| err.to_string())?;
    }
    serve_daemon_with_auth(modules, bind, &RidePaths::new(home), remote_secret, engine).await
}

/// The boot both entry points end in: the home and the secret are settled,
/// and the modules on disk are mounted. Each mounted module then runs its
/// `init` hook — the workspace opens itself from the environment the kernel
/// injected — before the HTTP gateway starts answering.
pub(crate) async fn serve_daemon_with_auth(
    modules: &HashMap<String, Vec<u8>>,
    bind: SocketAddr,
    paths: &RidePaths,
    remote_secret: Option<String>,
    engine: Option<crate::wasm::EngineIdentity>,
) -> Result<HostedWasmServer, String> {
    let auth = AuthGate::open(paths).map_err(|err| err.to_string())?;
    auth.admit(remote_secret).map_err(|err| err.to_string())?;
    let orchestrator = boot_wasm_orchestrator(modules, paths, engine)?;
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

const RIDE_STD_BUNDLE: &str = include_str!("../../../ride-std/bundle.json");

pub(crate) fn ride_std_bundle() -> Result<BundleManifest, String> {
    BundleManifest::parse(RIDE_STD_BUNDLE)
}

/// The bytes of the file `module` names, out of what the boot was handed.
pub(crate) fn slice_for<'a>(
    modules: &'a HashMap<String, Vec<u8>>,
    module: &ModuleManifest,
) -> Result<&'a [u8], String> {
    let name = module
        .wasm
        .as_deref()
        .ok_or_else(|| format!("module `{}` names no wasm file", module.name))?;
    modules
        .get(name)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("this boot carries no `{name}` for module `{}`", module.name))
}

/// Boots an [`Orchestrator`] hosting the engine's files with typed host
/// capabilities.
///
/// Every module of the bundle that serves the kernel target is prepared from
/// the file its manifest names and mounted, in declaration order: the boot
/// is already the multi-file shape a split bundle needs.
///
/// `engine` says which engine those bytes are. It travels on the context rather
/// than being looked up again when someone asks, because a swap replaces the
/// engine under a running daemon: the outgoing instance must go on answering
/// with what it is.
pub fn boot_wasm_orchestrator(
    modules: &HashMap<String, Vec<u8>>,
    paths: &RidePaths,
    engine: Option<crate::wasm::EngineIdentity>,
) -> Result<Orchestrator, String> {
    let manifest = ride_std_bundle()?;
    let mut context = BundleContext::new(
        manifest.name.clone(),
        paths.bundle_sandbox(&manifest.name),
        manifest.permissions.clone(),
    )
    .with_paths((*paths).clone());
    if let Some(engine) = engine {
        context = context.with_engine(engine);
    }
    let wasm = global_wasm_runtime()?;
    let loader = Arc::new(crate::bundle::ModuleLoader::new(
        crate::bundle::LoaderContext::new(wasm.clone(), paths.clone(), ModuleTarget::Kernel),
    ));
    let orchestrator = Orchestrator::new().with_loader(loader.clone());
    for module in manifest
        .modules
        .iter()
        .filter(|module| module.target == ModuleTarget::Kernel)
    {
        let bytes = slice_for(modules, module)?;
        let prepared = wasm.prepare_module(module.clone(), context.clone(), bytes)?;
        orchestrator.mount_module(Arc::new(prepared));
    }
    loader.mount_installed(&orchestrator)?;
    Ok(orchestrator)
}

/// Boots a `ModuleTarget::Client` [`Orchestrator`] from the engine's files.
///
/// As on the kernel side, every bundle module serving the client target is
/// prepared and mounted, in declaration order.
pub fn boot_client_orchestrator(
    modules: &HashMap<String, Vec<u8>>,
    paths: &RidePaths,
    credential: ClientCredential,
    allow_takeover: bool,
    remote_url: Option<String>,
) -> Result<Orchestrator, String> {
    let manifest = ride_std_bundle()?;
    let context = BundleContext::new(
        manifest.name.clone(),
        paths.bundle_sandbox(&manifest.name),
        manifest.permissions.clone(),
    )
    .with_client_auth(credential.clone())
    .with_paths(paths.clone())
    .with_embedded_takeover(allow_takeover);
    let context = match remote_url {
        Some(url) => context.with_remote_url(url),
        None => context,
    };
    let wasm = global_wasm_runtime()?;
    // No install surface on the client side: P3 installs code bundles into the
    // daemon, and a client reaches them over its socket. That is also why this
    // boot never scans a `bundles/` directory — and why the one synchronous
    // entry point into the install surface is the kernel boot above.
    let orchestrator = Orchestrator::for_client();
    for module in manifest
        .modules
        .iter()
        .filter(|module| module.target == ModuleTarget::Client)
    {
        let bytes = slice_for(modules, module)?;
        let prepared = wasm.prepare_module(module.clone(), context.clone(), bytes)?;
        orchestrator.mount_module(Arc::new(prepared));
    }
    Ok(orchestrator)
}
