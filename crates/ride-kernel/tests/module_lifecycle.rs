//! The module table's lifecycle, driven end to end: a real wasm fixture with
//! `init`/`teardown` hooks mounts, swaps, drains, and unmounts while the bus
//! keeps serving. Each instance's identity comes from `/bundle/identity` in
//! its own sandbox, so old and new instances are distinguishable by the keys
//! they write. Hook proof travels the same way: the hook emits a `proof`
//! chain and a native observer there copies the bytes out through a shared
//! sink before the chain closes.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use ride_kernel::wasm::{Bus, BusModule, Delivery, KernelError};
use ride_kernel::{
    BundleContext, BundlePermissions, ModuleManifest, Orchestrator, WasmModule, WasmRuntime,
};

fn fixture_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lifecycle-module")
}

/// Build the fixture when its output is missing or older than its sources.
/// Unlike the network-listener fixture these tests do not skip: the lifecycle
/// is this file's whole subject, so a missing toolchain is a failure.
fn fixture_wasm() -> Vec<u8> {
    let dir = fixture_dir();
    let artifact = dir.join("target/wasm32-wasip2/release/lifecycle_module.wasm");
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
            // Built where it is read: an inherited `CARGO_TARGET_DIR` would
            // put the artifact somewhere this never looks.
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .output()
            .expect("cargo runs for the lifecycle fixture");
        assert!(
            output.status.success(),
            "lifecycle fixture failed to build:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).expect("the lifecycle fixture wasm reads")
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
    let manifest = ModuleManifest::new(name);
    let ctx = BundleContext::new(
        name,
        sandbox.path().to_path_buf(),
        BundlePermissions::default(),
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
    }

    fn subscriptions(&self) -> Vec<String> {
        vec!["local/test#proof".to_string()]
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

#[tokio::test(flavor = "multi_thread")]
async fn a_swap_routes_new_calls_to_the_new_instance() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount_and_start(old.module.clone()).await.unwrap();
    let bus = orch.bus();

    let reply = bus
        .deliver("local/test#work", "peer", String::new())
        .await
        .unwrap();
    assert_eq!(json_field(&reply, "who").as_deref(), Some("old"));

    let new = instance(&runtime, "local/worker", "new");
    orch.swap_module("local/worker", new.module.clone())
        .await
        .expect("swap succeeds");

    let reply = bus
        .deliver("local/test#work", "peer", String::new())
        .await
        .unwrap();
    assert_eq!(json_field(&reply, "who").as_deref(), Some("new"));
    assert_eq!(json_field(&reply, "done:new").as_deref(), Some("yes"));
    eventually("old instance retired", || old.module.is_finished()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_init_keeps_the_old_instance_serving() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount_and_start(old.module.clone()).await.unwrap();
    let bus = orch.bus();

    let bad = instance(&runtime, "local/worker", "fail-init");
    let err = orch
        .swap_module("local/worker", bad.module.clone())
        .await
        .expect_err("init refuses the replacement");
    assert!(
        err.contains("start") || err.contains("init"),
        "error names the probe: {err}"
    );

    let reply = bus
        .deliver("local/test#work", "peer", String::new())
        .await
        .unwrap();
    assert_eq!(json_field(&reply, "who").as_deref(), Some("old"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_chain_finishes_before_the_old_instance_retires() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount_and_start(old.module.clone()).await.unwrap();
    let bus = orch.bus();

    // Pin the timing: the slow handler sleeps 400ms mid-call.
    let inflight = {
        let bus = bus.clone();
        tokio::spawn(async move { bus.deliver("local/test#slow", "peer", String::new()).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;

    let new = instance(&runtime, "local/worker", "new");
    orch.swap_module("local/worker", new.module.clone())
        .await
        .expect("swap succeeds while the old call runs");

    // New calls go to the new instance immediately.
    let reply = bus
        .deliver("local/test#work", "peer", String::new())
        .await
        .unwrap();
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
    orch.mount_and_start(old.module.clone()).await.unwrap();

    let sink: Arc<Mutex<Vec<String>>> = Arc::default();
    orch.mount_module(Arc::new(ProofObserver { sink: sink.clone() }));
    orch.bus()
        .deliver("local/test#work", "peer", String::new())
        .await
        .unwrap();

    let new = instance(&runtime, "local/worker", "new");
    orch.swap_module("local/worker", new.module.clone())
        .await
        .expect("swap succeeds");
    eventually("old instance retired", || old.module.is_finished()).await;

    let seen = sink.lock().unwrap();
    assert!(
        seen.iter().any(|kv| kv == "new"),
        "init proof missing or wrong, saw: {seen:?}"
    );
    assert!(
        seen.iter().any(|kv| kv == "old"),
        "teardown proof missing, saw: {seen:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unmounted_module_answers_not_found() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "local/worker", "old");
    let orch = Orchestrator::new();
    orch.mount_and_start(old.module.clone()).await.unwrap();
    let bus = orch.bus();
    bus.deliver("local/test#work", "peer", String::new())
        .await
        .unwrap();

    orch.unmount_module("local/worker").await.expect("unmount");
    let err = bus
        .deliver("local/test#work", "peer", String::new())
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
    fn permissions(&self) -> BundlePermissions {
        self.inner.permissions()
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
    fn run_instance(
        &self,
        bus: &Bus,
        task: ride_kernel::wasm::InstanceTask,
    ) -> BoxFuture<'_, Result<Box<dyn std::any::Any + Send>, KernelError>> {
        self.inner.run_instance(bus, task)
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
    orch.mount_and_start(old.module.clone()).await.unwrap();

    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(Mutex::new(false));
    let blocker = Arc::new(InitBlocker {
        inner: instance(&runtime, "local/worker", "blocked").module,
        gate: gate.clone(),
        entered: entered.clone(),
    });
    let orch2 = orch.clone();
    let first = tokio::spawn(async move { orch2.swap_module("local/worker", blocker).await });
    eventually("first swap reached its init", || *entered.lock().unwrap()).await;

    let probe = instance(&runtime, "local/worker", "probe");
    let err = orch
        .swap_module("local/worker", probe.module.clone())
        .await
        .expect_err("reentrant swap is refused");
    assert!(err.contains("installing"), "{err}");
    let err = orch
        .unmount_module("local/worker")
        .await
        .expect_err("reentrant unmount is refused");
    assert!(err.contains("installing"), "{err}");

    gate.notify_waiters();
    first.await.unwrap().expect("first swap finishes");
    // And after it settles the name is free again.
    eventually("old instance retired", || old.module.is_finished()).await;
    orch.unmount_module("local/worker")
        .await
        .expect("unmount after settle");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_module_without_hooks_swaps_as_before() {
    // The network-listener fixture exports no lifecycle hooks.
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/network-listener");
    let artifact = dir.join("target/wasm32-wasip2/release/network_listener.wasm");
    if !artifact.is_file() {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            // Built where it is read: an inherited `CARGO_TARGET_DIR` would
            // put the artifact somewhere this never looks.
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip2"])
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
                    ModuleManifest::new(name),
                    BundleContext::new(
                        "local/hookless",
                        std::env::temp_dir(),
                        BundlePermissions::default(),
                    ),
                    &bytes,
                )
                .expect("hookless component prepares"),
        )
    };
    let old = prepare("local/hookless");
    let orch = Orchestrator::new();
    orch.mount_and_start(old.clone()).await.unwrap();
    let bus = orch.bus();
    let reply = bus
        .deliver("local/test#probe", "peer", "seed".into())
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&reply).contains("seed=seed"));

    let new = prepare("local/hookless");
    orch.swap_module("local/hookless", new)
        .await
        .expect("hookless swap");
    let reply = bus
        .deliver("local/test#probe", "peer", "again".into())
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&reply).contains("seed=again"));
    eventually("hookless old retired", || old.is_finished()).await;
}
