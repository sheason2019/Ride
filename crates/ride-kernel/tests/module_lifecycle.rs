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
use ride_kernel::wasm::{Bus, BusError, BusModule, ListenerInvocation};
use ride_kernel::{
    BundleContext, BundlePermissions, ModuleManifest, ModulePhase, Orchestrator, Val, WasmModule,
    WasmRuntime,
};

const EMIT: &str = "ride:kernel/ride-network-host@0.1.0";
const MODULE_HOST: &str = "ride:kernel/ride-module-host@0.1.0";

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
    sandbox: tempfile::TempDir,
}

fn instance(runtime: &WasmRuntime, name: &str, identity: &str, phase: ModulePhase) -> Instance {
    let sandbox = tempfile::tempdir().expect("sandbox dir");
    std::fs::write(sandbox.path().join("identity"), identity).expect("identity file");
    let manifest = ModuleManifest::new(name)
        .with_phase(phase)
        .with_emit(EMIT)
        .with_emit(MODULE_HOST)
        .with_listen("work")
        .with_listen("slow")
        .with_listen("proof");
    let ctx = BundleContext::new(
        "lifecycle-fixture",
        sandbox.path().to_path_buf(),
        BundlePermissions::default(),
    );
    let module = runtime
        .prepare_module(manifest, ctx, fixture_wasm())
        .expect("the lifecycle component prepares");
    Instance {
        module: Arc::new(module),
        sandbox,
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
        // Intercept, so the observer runs BEFORE the emitting module's own
        // no-op `proof` listener (core, mounted first).
        ModuleManifest::new("proof-observer")
            .with_phase(ModulePhase::Intercept)
            .with_listen("proof")
    }

    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        // The hook wrote its keys before `emit`; read them through the bus.
        for key in ["init", "teardown"] {
            if let Some(bytes) = bus.chain_value(invocation.chain_id, key) {
                self.sink
                    .lock()
                    .unwrap()
                    .push(String::from_utf8(bytes).expect("proof is utf-8"));
            }
        }
        Box::pin(async { Ok(()) })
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

fn text(bytes: Option<Vec<u8>>) -> String {
    String::from_utf8(bytes.unwrap_or_default()).expect("chain bytes are utf-8")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_swap_routes_new_calls_to_the_new_instance() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "worker", "old", ModulePhase::Core);
    let orch = {
        let o = Orchestrator::new();
        o.mount_module(old.module.clone());
        o
    };
    let bus = orch.bus();

    let kv = bus.deliver("work", "peer", String::new()).await.unwrap();
    assert_eq!(text(kv.get("who").cloned()), "old");

    let new = instance(&runtime, "worker", "new", ModulePhase::Core);
    orch.swap_module("worker", new.module.clone())
        .await
        .expect("swap succeeds");

    let kv = bus.deliver("work", "peer", String::new()).await.unwrap();
    assert_eq!(text(kv.get("who").cloned()), "new");
    assert!(kv.contains_key("done:new"));
    eventually("old instance retired", || old.module.is_finished()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_init_keeps_the_old_instance_serving() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "worker", "old", ModulePhase::Core);
    let orch = {
        let o = Orchestrator::new();
        o.mount_module(old.module.clone());
        o
    };
    let bus = orch.bus();

    let bad = instance(&runtime, "worker", "fail-init", ModulePhase::Core);
    let err = orch
        .swap_module("worker", bad.module.clone())
        .await
        .expect_err("init refuses the replacement");
    assert!(err.contains("init"), "error names the probe: {err}");

    let kv = bus.deliver("work", "peer", String::new()).await.unwrap();
    assert_eq!(text(kv.get("who").cloned()), "old");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_chain_finishes_before_the_old_instance_retires() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "worker", "old", ModulePhase::Core);
    let orch = {
        let o = Orchestrator::new();
        o.mount_module(old.module.clone());
        o
    };
    let bus = orch.bus();

    // Pin the timing: the slow handler sleeps 400ms mid-chain.
    let inflight = {
        let bus = bus.clone();
        tokio::spawn(async move { bus.deliver("slow", "peer", String::new()).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;

    let new = instance(&runtime, "worker", "new", ModulePhase::Core);
    orch.swap_module("worker", new.module.clone())
        .await
        .expect("swap succeeds while the old chain runs");

    // New calls go to the new instance immediately.
    let kv = bus.deliver("work", "peer", String::new()).await.unwrap();
    assert_eq!(text(kv.get("who").cloned()), "new");

    // The in-flight chain completes on the OLD instance, unharmed.
    let kv = inflight.await.unwrap().expect("the slow chain finishes");
    assert_eq!(text(kv.get("started").cloned()), "old");
    assert!(kv.contains_key("done:old"), "the old chain ran to its end");

    // Only after that does the old instance retire.
    eventually("old actor ends after its chain", || {
        old.module.is_finished()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn init_and_teardown_run_and_leave_proof() {
    let runtime = WasmRuntime::new().unwrap();
    let old = instance(&runtime, "worker", "old", ModulePhase::Core);
    let orch = {
        let o = Orchestrator::new();
        o.mount_module(old.module.clone());
        o
    };

    let sink: Arc<Mutex<Vec<String>>> = Arc::default();
    orch.mount_module(Arc::new(ProofObserver { sink: sink.clone() }));
    orch.bus()
        .deliver("work", "peer", String::new())
        .await
        .unwrap();

    let new = instance(&runtime, "worker", "new", ModulePhase::Core);
    orch.swap_module("worker", new.module.clone())
        .await
        .expect("swap succeeds");
    eventually("old instance retired", || old.module.is_finished()).await;

    let seen = sink.lock().unwrap();
    // init's proof carries the module resource's answers: name and sandbox.
    assert!(
        seen.iter()
            .any(|kv| kv.starts_with("new|worker|")
                && kv.contains(new.sandbox.path().to_str().unwrap())),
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
    let old = instance(&runtime, "worker", "old", ModulePhase::Core);
    let orch = {
        let o = Orchestrator::new();
        o.mount_module(old.module.clone());
        o
    };
    let bus = orch.bus();
    bus.deliver("work", "peer", String::new()).await.unwrap();

    orch.unmount_module("worker").await.expect("unmount");
    let err = bus
        .deliver("work", "peer", String::new())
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
    fn onion_schema(&self) -> ride_kernel::OnionSchema {
        self.inner.onion_schema()
    }
    fn permissions(&self) -> BundlePermissions {
        self.inner.permissions()
    }
    fn init(&self, bus: &Bus) -> BoxFuture<'_, Option<Result<(), String>>> {
        let inner = self.inner.clone();
        let gate = self.gate.clone();
        let entered = self.entered.clone();
        let bus = bus.clone();
        Box::pin(async move {
            let out = inner.init(&bus).await;
            *entered.lock().unwrap() = true;
            gate.notified().await;
            out
        })
    }
    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        self.inner.invoke_listener(bus, invocation)
    }
    fn invoke_onion(
        &self,
        bus: &Bus,
        invocation: ride_kernel::OnionInvocation,
    ) -> BoxFuture<'_, Result<Vec<Val>, BusError>> {
        self.inner.invoke_onion(bus, invocation)
    }
    fn run_instance(
        &self,
        bus: &Bus,
        task: ride_kernel::wasm::InstanceTask,
    ) -> BoxFuture<'_, Result<Box<dyn std::any::Any + Send>, BusError>> {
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
    let old = instance(&runtime, "worker", "old", ModulePhase::Core);
    let orch = {
        let o = Orchestrator::new();
        o.mount_module(old.module.clone());
        o
    };

    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(Mutex::new(false));
    let blocker = Arc::new(InitBlocker {
        inner: instance(&runtime, "worker", "blocked", ModulePhase::Core).module,
        gate: gate.clone(),
        entered: entered.clone(),
    });
    let orch2 = orch.clone();
    let first = tokio::spawn(async move { orch2.swap_module("worker", blocker).await });
    eventually("first swap reached its init", || *entered.lock().unwrap()).await;

    let probe = instance(&runtime, "worker", "probe", ModulePhase::Core);
    let err = orch
        .swap_module("worker", probe.module.clone())
        .await
        .expect_err("reentrant swap is refused");
    assert!(err.contains("installing"), "{err}");
    let err = orch
        .unmount_module("worker")
        .await
        .expect_err("reentrant unmount is refused");
    assert!(err.contains("installing"), "{err}");

    gate.notify_waiters();
    first.await.unwrap().expect("first swap finishes");
    // And after it settles the name is free again.
    orch.unmount_module("worker")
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
                    ModuleManifest::new(name)
                        .with_phase(ModulePhase::Core)
                        .with_emit(EMIT)
                        .with_emit(MODULE_HOST)
                        .with_listen("onion"),
                    BundleContext::new(
                        "hookless",
                        std::env::temp_dir(),
                        BundlePermissions::default(),
                    ),
                    &bytes,
                )
                .expect("hookless component prepares"),
        )
    };
    let old = prepare("hookless");
    let orch = {
        let o = Orchestrator::new();
        o.mount_module(old.clone());
        o
    };
    let bus = orch.bus();
    let kv = bus.deliver("onion", "peer", "seed".into()).await.unwrap();
    assert_eq!(
        kv.get("raw").map(Vec::as_slice),
        Some(&[0xff, 0x00, 0x80][..])
    );

    let new = prepare("hookless");
    orch.swap_module("hookless", new)
        .await
        .expect("hookless swap");
    let kv = bus.deliver("onion", "peer", "again".into()).await.unwrap();
    assert_eq!(
        kv.get("raw").map(Vec::as_slice),
        Some(&[0xff, 0x00, 0x80][..])
    );
    eventually("hookless old retired", || old.is_finished()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn swapping_out_the_last_intercept_restores_the_fast_path() {
    let runtime = WasmRuntime::new().unwrap();
    let core = instance(&runtime, "core", "core", ModulePhase::Core);
    let orch = {
        let o = Orchestrator::new();
        o.mount_module(core.module.clone());
        o
    };
    assert!(!orch.has_middlewares());

    let intercept = instance(&runtime, "watcher", "watcher", ModulePhase::Intercept);
    orch.mount_module(intercept.module.clone());
    assert!(orch.has_middlewares(), "intercept closes the fast path");

    // Swap the intercept for a core-phase module: the count must drop.
    // Neither exports onion functions, so the single-core rule is not hit.
    let replacement = instance(&runtime, "watcher", "watcher2", ModulePhase::Core);
    orch.swap_module("watcher", replacement.module.clone())
        .await
        .expect("phase-changing swap");
    assert!(!orch.has_middlewares(), "fast path is back");
    eventually("intercept retired", || intercept.module.is_finished()).await;

    // And unmounting an intercept also gives it back.
    let again = instance(&runtime, "watcher2b", "w", ModulePhase::Intercept);
    orch.mount_module(again.module.clone());
    assert!(orch.has_middlewares());
    orch.unmount_module("watcher2b").await.unwrap();
    assert!(!orch.has_middlewares());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_core_on_the_same_slice_is_refused() {
    // Two cores exporting the same onion iface+func: the second is refused.
    // The schema is declared natively (the wasm fixture's handle-shaped
    // listener lives in `stream_exports`, not the onion surface).
    let core = |name: &'static str, phase: ModulePhase| -> Arc<dyn BusModule> {
        Arc::new(NativeCore {
            name,
            phase,
            schema: ride_kernel::OnionSchema {
                exports: vec![ride_kernel::OnionInterface {
                    name: "test:slices/calc@0.1.0".into(),
                    functions: vec![ride_kernel::OnionFunction {
                        name: "compute".into(),
                        params: vec![wasmtime::component::Type::U64],
                        results: vec![wasmtime::component::Type::U64],
                        is_async: false,
                        imports_same_iface: false,
                        export_index: None,
                    }],
                }],
                ..Default::default()
            },
        })
    };
    let orch = {
        let o = Orchestrator::new();
        o.mount_module(core("first-core", ModulePhase::Core));
        o
    };
    let err = orch
        .try_mount_module(core("second-core", ModulePhase::Core))
        .expect_err("one core per iface+func");
    assert!(err.contains("core"), "{err}");

    // An intercept of the same slice is fine.
    orch.mount_module(core("intercept", ModulePhase::Intercept));

    // And a same-name swap is exempt from the rule.
    orch.swap_module("first-core", core("first-core", ModulePhase::Core))
        .await
        .expect("same-name swap is exempt");
}

struct NativeCore {
    name: &'static str,
    phase: ModulePhase,
    schema: ride_kernel::OnionSchema,
}

impl BusModule for NativeCore {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new(self.name)
            .with_phase(self.phase)
            .with_accept("test:slices/calc@0.1.0")
    }
    fn onion_schema(&self) -> ride_kernel::OnionSchema {
        self.schema.clone()
    }
    fn invoke_onion(
        &self,
        _bus: &Bus,
        _invocation: ride_kernel::OnionInvocation,
    ) -> BoxFuture<'_, Result<Vec<Val>, BusError>> {
        Box::pin(async { Ok(vec![Val::U64(7)]) })
    }
}
