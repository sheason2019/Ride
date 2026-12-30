//! The module table's lifecycle, driven end to end: a real wasm fixture with
//! `init`/`teardown` hooks mounts, swaps, drains, and unmounts while the bus
//! keeps serving. Each instance's identity comes from `/module/identity` in
//! its own sandbox, so old and new instances are distinguishable by the keys
//! they write. Hook proof travels the same way: the hook emits a `proof`
//! chain and a native observer there copies the bytes out through a shared
//! sink before the chain closes.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use ride_kernel::wasm::{Bus, BusModule, Delivery, ModuleKey, RequestOptions};
use ride_kernel::{
    AsyncApiSpec, ModuleContext, ModuleManifest, Orchestrator, PermissionGrants, WasmModule,
    WasmRuntime,
};

fn spec_json(value: serde_json::Value) -> AsyncApiSpec {
    serde_json::from_value(value).expect("valid AsyncApiSpec")
}

fn worker_manifest(name: &str) -> ModuleManifest {
    ModuleManifest::new(name)
        .with_asyncapi(spec_json(serde_json::json!({
            "asyncapi": "3.0.0",
            "info": { "title": name, "version": "0.1.0" },
            "channels": {
                "proof": { "address": "test/ext/proof" },
                "work": { "address": "test/ext/work" },
                "slow": { "address": "test/ext/slow" }
            },
            "operations": {
                "sProof": { "action": "send", "channel": { "$ref": "#/channels/proof" }, "x-mode": "request" },
                "rWork": { "action": "receive", "channel": { "$ref": "#/channels/work" }, "x-mode": "request" },
                "rSlow": { "action": "receive", "channel": { "$ref": "#/channels/slow" }, "x-mode": "request" }
            }
        })))
        .expect("worker asyncapi")
}

fn fixture_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lifecycle-module")
}

/// Build the fixture when its output is missing or older than its sources.
/// Unlike the network-listener fixture these tests do not skip: the lifecycle
/// is this file's whole subject, so a missing toolchain is a failure.
fn fixture_wasm() -> Vec<u8> {
    static WASM: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    WASM.get_or_init(|| {
        let dir = fixture_dir();
        let artifact = dir.join("target/wasm32-wasip3/release/lifecycle_module.wasm");
        let sources = [
            dir.join("src/lib.rs"),
            dir.join("wit/world.wit"),
            dir.join("wit/deps/kernel.wit"),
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
                // Built where it is read: an inherited `CARGO_TARGET_DIR` would
                // put the artifact somewhere this never looks.
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip3"])
                .output()
                .expect("cargo runs for the lifecycle fixture");
            assert!(
                output.status.success(),
                "lifecycle fixture failed to build:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::read(&artifact).expect("the lifecycle fixture wasm reads")
    })
    .clone()
}

/// One prepared instance of the fixture: `identity` lands in its sandbox so
/// the guest knows (and writes) who it is.
struct Instance {
    module: Arc<WasmModule>,
    /// Kept alive so the sandbox directory persists while this instance runs.
    _sandbox: tempfile::TempDir,
}

fn instance(runtime: &WasmRuntime, name: &str, identity: &str) -> Instance {
    let sandbox = tempfile::tempdir().expect("sandbox dir");
    std::fs::write(sandbox.path().join("identity"), identity).expect("identity file");
    let manifest = worker_manifest(name);
    let ctx = ModuleContext::new(
        name,
        sandbox.path().to_path_buf(),
        PermissionGrants::default(),
    );
    let module = runtime
        .prepare_module(manifest, ctx, fixture_wasm())
        .expect("the lifecycle component prepares");
    Instance {
        module: Arc::new(module),
        _sandbox: sandbox,
    }
}

/// A native listener on `proof`: the hook writes its evidence into the chain
/// before emitting, and this observer copies the bytes into a shared sink.
/// The chain id correlates the proof with the instance that emitted it.
struct ProofObserver {
    sink: Arc<Mutex<Vec<String>>>,
}

impl BusModule for ProofObserver {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("local/proof-observer")
            .with_asyncapi(spec_json(serde_json::json!({
                "asyncapi": "3.0.0",
                "info": { "title": "proof-observer", "version": "0.1.0" },
                "channels": {
                    "proof": {
                        "address": "test/ext/proof",
                        "x-default-permissions": "allow"
                    }
                },
                "operations": {
                    "rProof": { "action": "receive", "channel": { "$ref": "#/channels/proof" }, "x-mode": "request" }
                }
            })))
            .expect("proof-observer asyncapi")
    }

    fn subscriptions(&self) -> Vec<String> {
        vec!["test/ext/proof".to_string()]
    }

    fn deliver(&self, _bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        if let Ok(text) = String::from_utf8(delivery.payload)
            && let Some((_, val)) = text.split_once('=')
        {
            self.sink.lock().unwrap().push(val.to_string());
        }
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// Wait until `probe` holds, or fail after 5s: retirement runs as its own
/// task, so its completion is observed, not awaited through the API.
async fn eventually(what: &str, mut probe: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !probe() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn json_field(bytes: &[u8], key: &str) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|v| v.get(key)?.as_str().map(str::to_string))
}

async fn call(bus: &Bus, channel: &str, payload: impl Into<Vec<u8>>) -> Result<Vec<u8>, String> {
    bus.request_from(
        ModuleKey::host("host"),
        Some("peer".to_string()),
        channel,
        payload.into(),
        RequestOptions::default(),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_swap_routes_new_calls_to_the_new_instance() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount(old.module.clone()).await.unwrap();
    let bus = orch.bus();

    let reply = call(&bus, "test/ext/work", Vec::new()).await.unwrap();
    assert_eq!(json_field(&reply, "who").as_deref(), Some("old"));

    let new = instance(&runtime, "local/worker", "new");
    orch.swap("local/worker", new.module.clone())
        .await
        .expect("swap succeeds");
    assert!(
        old.module.is_finished(),
        "old instance must finish tearing down before swap exposes replacement"
    );

    let reply = call(&bus, "test/ext/work", Vec::new()).await.unwrap();
    assert_eq!(json_field(&reply, "who").as_deref(), Some("new"));
    assert_eq!(json_field(&reply, "done:new").as_deref(), Some("yes"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_init_keeps_the_old_instance_serving() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount(old.module.clone()).await.unwrap();
    let bus = orch.bus();

    let bad = instance(&runtime, "local/worker", "fail-init");
    let err = orch
        .swap("local/worker", bad.module.clone())
        .await
        .expect_err("init refuses the replacement");
    assert!(
        err.contains("start") || err.contains("init"),
        "error names the probe: {err}"
    );

    let reply = call(&bus, "test/ext/work", Vec::new()).await.unwrap();
    assert_eq!(json_field(&reply, "who").as_deref(), Some("old"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_chain_finishes_before_the_old_instance_retires() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount(old.module.clone()).await.unwrap();
    let bus = orch.bus();

    // Pin the timing: the slow handler sleeps 400ms mid-call.
    let inflight = {
        let bus = bus.clone();
        tokio::spawn(async move { call(&bus, "test/ext/slow", Vec::new()).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;

    let new = instance(&runtime, "local/worker", "new");
    orch.swap("local/worker", new.module.clone())
        .await
        .expect("swap succeeds while the old call runs");

    // New calls go to the new instance immediately.
    let reply = call(&bus, "test/ext/work", Vec::new()).await.unwrap();
    assert_eq!(json_field(&reply, "who").as_deref(), Some("new"));

    // The in-flight call completes on the OLD instance, unharmed.
    let reply = inflight.await.unwrap().expect("the slow call finishes");
    assert_eq!(json_field(&reply, "started").as_deref(), Some("old"));
    assert_eq!(
        json_field(&reply, "done:old").as_deref(),
        Some("yes"),
        "the old call ran to its end"
    );

    // Only after that does the old instance retire.
    eventually("old actor ends after its call", || old.module.is_finished()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn init_and_teardown_run_and_leave_proof() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount(old.module.clone()).await.unwrap();

    let sink: Arc<Mutex<Vec<String>>> = Arc::default();
    orch.mount_local(Arc::new(ProofObserver { sink: sink.clone() }))
        .unwrap();
    call(&orch.bus(), "test/ext/work", Vec::new())
        .await
        .unwrap();

    let new = instance(&runtime, "local/worker", "new");
    orch.swap("local/worker", new.module.clone())
        .await
        .expect("swap succeeds");
    eventually("old instance retired", || old.module.is_finished()).await;

    let seen = sink.lock().unwrap();
    let old_pos = seen
        .iter()
        .position(|kv| kv == "old")
        .unwrap_or_else(|| panic!("teardown proof missing, saw: {seen:?}"));
    let new_pos = seen
        .iter()
        .position(|kv| kv == "new")
        .unwrap_or_else(|| panic!("init proof missing or wrong, saw: {seen:?}"));
    assert!(
        old_pos < new_pos,
        "old instance must finish teardown before new instance runs start(), saw: {seen:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unmounted_module_answers_not_found() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount(old.module.clone()).await.unwrap();
    let bus = orch.bus();
    call(&bus, "test/ext/work", Vec::new()).await.unwrap();

    orch.unmount("local/worker").await.expect("unmount");
    let err = call(&bus, "test/ext/work", Vec::new())
        .await
        .expect_err("no listener remains");
    assert!(err.contains("no listener"), "{err}");
    eventually("unmounted instance retired", || old.module.is_finished()).await;
}

/// A replacement whose `init` parks on a gate after the real hook ran: while
/// it is stuck the name is Installing, and reentry must be refused at once.
struct InitBlocker {
    inner: Arc<WasmModule>,
    gate: Arc<tokio::sync::Notify>,
    entered: Arc<Mutex<bool>>,
}

impl BusModule for InitBlocker {
    fn manifest(&self) -> ModuleManifest {
        self.inner.manifest()
    }
    fn subscriptions(&self) -> Vec<String> {
        self.inner.subscriptions()
    }
    fn grants(&self) -> PermissionGrants {
        self.inner.grants()
    }
    fn start(&self, bus: &Bus) -> BoxFuture<'_, Result<(), String>> {
        let inner = self.inner.clone();
        let gate = self.gate.clone();
        let entered = self.entered.clone();
        let bus = bus.clone();
        Box::pin(async move {
            let out = inner.start(&bus).await;
            *entered.lock().unwrap() = true;
            gate.notified().await;
            out
        })
    }
    fn deliver(&self, bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        self.inner.deliver(bus, delivery)
    }
    fn teardown(&self) -> BoxFuture<'_, Option<Result<(), String>>> {
        self.inner.teardown()
    }
    fn drain(&self) -> BoxFuture<'_, ()> {
        self.inner.drain()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_swap_during_init_is_refused() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount(old.module.clone()).await.unwrap();

    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(Mutex::new(false));
    let blocker = Arc::new(InitBlocker {
        inner: instance(&runtime, "local/worker", "blocked").module,
        gate: gate.clone(),
        entered: entered.clone(),
    });
    let orch2 = orch.clone();
    let first = tokio::spawn(async move { orch2.swap("local/worker", blocker).await });
    eventually("first swap reached its init", || *entered.lock().unwrap()).await;

    let probe = instance(&runtime, "local/worker", "probe");
    let err = orch
        .swap("local/worker", probe.module.clone())
        .await
        .expect_err("reentrant swap is refused");
    assert!(err.contains("installing"), "{err}");
    let err = orch
        .unmount("local/worker")
        .await
        .expect_err("reentrant unmount is refused");
    assert!(err.contains("installing"), "{err}");

    gate.notify_waiters();
    first.await.unwrap().expect("first swap finishes");
    // And after it settles the name is free again.
    eventually("old instance retired", || old.module.is_finished()).await;
    orch.unmount("local/worker")
        .await
        .expect("unmount after settle");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_module_without_hooks_swaps_as_before() {
    // The network-listener fixture exports no lifecycle hooks.
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/network-listener");
    let artifact = dir.join("target/wasm32-wasip3/release/network_listener.wasm");
    if !artifact.is_file() {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            // Built where it is read: an inherited `CARGO_TARGET_DIR` would
            // put the artifact somewhere this never looks.
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip3"])
            .output()
            .expect("cargo runs");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let bytes = std::fs::read(&artifact).unwrap();
    let runtime = WasmRuntime::new().unwrap();
    let prepare = |name: &str| {
        Arc::new(
            runtime
                .prepare_module(
                    ModuleManifest::new(name)
                        .with_asyncapi(spec_json(serde_json::json!({
                            "asyncapi": "3.0.0",
                            "info": { "title": name, "version": "0.1.0" },
                            "channels": {
                                "probe": { "address": "test/ext/probe" }
                            },
                            "operations": {
                                "rProbe": { "action": "receive", "channel": { "$ref": "#/channels/probe" }, "x-mode": "request" }
                            }
                        })))
                        .expect("hookless asyncapi"),
                    ModuleContext::new(
                        "local/hookless",
                        std::env::temp_dir(),
                        PermissionGrants::default(),
                    ),
                    &bytes,
                )
                .expect("hookless component prepares"),
        )
    };
    let old = prepare("local/hookless");
    let orch = Orchestrator::new();
    orch.mount(old.clone()).await.unwrap();
    let bus = orch.bus();
    let reply = call(&bus, "test/ext/probe", "seed").await.unwrap();
    assert!(String::from_utf8_lossy(&reply).contains("seed=seed"));

    let new = prepare("local/hookless");
    orch.swap("local/hookless", new)
        .await
        .expect("hookless swap");
    let reply = call(&bus, "test/ext/probe", "again").await.unwrap();
    assert!(String::from_utf8_lossy(&reply).contains("seed=again"));
    eventually("hookless old retired", || old.is_finished()).await;
}

/// Wraps a real `WasmModule` so both `drain()` and `teardown()` hang forever,
/// forcing `retire_instance` to hit `DRAIN_TIMEOUT` + `TEARDOWN_TIMEOUT` and
/// invoke `abort_actor().await` before starting the replacement.
struct HangingRetire {
    inner: Arc<WasmModule>,
}

impl BusModule for HangingRetire {
    fn manifest(&self) -> ModuleManifest {
        self.inner.manifest()
    }
    fn subscriptions(&self) -> Vec<String> {
        self.inner.subscriptions()
    }
    fn grants(&self) -> PermissionGrants {
        self.inner.grants()
    }
    fn start(&self, bus: &Bus) -> BoxFuture<'_, Result<(), String>> {
        self.inner.start(bus)
    }
    fn deliver(&self, bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        self.inner.deliver(bus, delivery)
    }
    fn drain(&self) -> BoxFuture<'_, ()> {
        Box::pin(std::future::pending())
    }
    fn teardown(&self) -> BoxFuture<'_, Option<Result<(), String>>> {
        Box::pin(std::future::pending())
    }
    fn abort_actor(&self) -> BoxFuture<'_, ()> {
        self.inner.abort_actor()
    }
}

/// Asserts that `old` has already finished (Store dropped) before `inner.start()` runs.
struct AssertRetiredBeforeStart {
    inner: Arc<WasmModule>,
    old: Arc<WasmModule>,
    observed_old_finished: Arc<Mutex<Option<bool>>>,
}

impl BusModule for AssertRetiredBeforeStart {
    fn manifest(&self) -> ModuleManifest {
        self.inner.manifest()
    }
    fn subscriptions(&self) -> Vec<String> {
        self.inner.subscriptions()
    }
    fn grants(&self) -> PermissionGrants {
        self.inner.grants()
    }
    fn start(&self, bus: &Bus) -> BoxFuture<'_, Result<(), String>> {
        *self.observed_old_finished.lock().unwrap() = Some(self.old.is_finished());
        self.inner.start(bus)
    }
    fn deliver(&self, bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        self.inner.deliver(bus, delivery)
    }
    fn drain(&self) -> BoxFuture<'_, ()> {
        self.inner.drain()
    }
    fn teardown(&self) -> BoxFuture<'_, Option<Result<(), String>>> {
        self.inner.teardown()
    }
    fn abort_actor(&self) -> BoxFuture<'_, ()> {
        self.inner.abort_actor()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn swap_aborts_stuck_outgoing_actor_and_drops_store_before_starting_replacement() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    let hanging = Arc::new(HangingRetire {
        inner: old.module.clone(),
    });
    orch.mount(hanging).await.unwrap();
    let bus = orch.bus();

    let reply = call(&bus, "test/ext/work", Vec::new()).await.unwrap();
    assert_eq!(json_field(&reply, "who").as_deref(), Some("old"));

    let new = instance(&runtime, "local/worker", "new");
    let observed_old_finished = Arc::new(Mutex::new(None));
    let guarded_new = Arc::new(AssertRetiredBeforeStart {
        inner: new.module.clone(),
        old: old.module.clone(),
        observed_old_finished: observed_old_finished.clone(),
    });
    orch.swap("local/worker", guarded_new)
        .await
        .expect("swap aborts stuck actor and mounts replacement");

    assert_eq!(
        *observed_old_finished.lock().unwrap(),
        Some(true),
        "old Store must be fully dropped before replacement start() runs even after drain+teardown timeout"
    );
    let reply = call(&bus, "test/ext/work", Vec::new()).await.unwrap();
    assert_eq!(json_field(&reply, "who").as_deref(), Some("new"));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_swap_rollback_preserves_dynamic_grants_and_keeps_old_serving() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount(old.module.clone()).await.unwrap();
    let bus = orch.bus();
    let key = ModuleKey::new("local/worker");

    let mut updated_grants = PermissionGrants::new();
    updated_grants.insert(
        "kernel/host/fs".to_string(),
        ride_kernel::PermissionDecision::Allow,
    );
    bus.replace_module_grants(&key, updated_grants.clone());

    let bad = instance(&runtime, "local/worker", "fail-init");
    let _ = orch
        .swap("local/worker", bad.module.clone())
        .await
        .expect_err("failed replacement rolls back");

    let (_, restored_grants) = bus
        .module_contract_snapshot(&key)
        .expect("old module remains mounted after rollback");
    assert_eq!(
        restored_grants, updated_grants,
        "rollback must preserve dynamically updated grants"
    );
    let reply = call(&bus, "test/ext/work", Vec::new()).await.unwrap();
    assert_eq!(json_field(&reply, "who").as_deref(), Some("old"));
}
