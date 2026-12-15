//! Runtime `emit` ACL, unforgeable caller identity, and addressed module
//! routing assertions.

use super::*;
use std::sync::Mutex;

#[tokio::test]
async fn undeclared_emit_is_rejected_at_runtime() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let module = runtime
        .prepare_module(
            ModuleManifest::new("strict-emitter")
                .with_phase(ModulePhase::Core)
                .with_emit("ride:kernel/bus@0.2.0")
                .with_listen("undeclared"),
            crate::wasm::BundleContext::new(
                "strict-bundle",
                std::env::temp_dir(),
                BundlePermissions::default(),
            )
            .with_module_name("strict-emitter"),
            bytes,
        )
        .unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(module)).await.unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    let frame = bus.open_network(chain, "undeclared").unwrap();
    let err = bus
        .run_network_frame(chain, frame, 0)
        .await
        .expect_err("emitting an undeclared channel must be rejected at runtime");
    assert!(
        err.contains("not permitted to emit on channel `forbidden-channel`"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn guest_cannot_forge_caller_identity_on_emit() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let spoofer = runtime
        .prepare_module(
            ModuleManifest::new("real-module")
                .with_phase(ModulePhase::Core)
                .with_emit("ride:kernel/bus@0.2.0")
                .with_emit("probe")
                .with_listen("spoof"),
            crate::wasm::BundleContext::new(
                "real-bundle",
                std::env::temp_dir(),
                BundlePermissions::default(),
            )
            .with_module_name("real-module"),
            bytes,
        )
        .unwrap();
    let probe_listener = listener_module(&runtime, "probe-target", ModulePhase::Core, "probe");
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(spoofer)).await.unwrap();
    orch.mount_and_start(Arc::new(probe_listener))
        .await
        .unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    let frame = bus.open_network(chain, "spoof").unwrap();
    bus.run_network_frame(chain, frame, 0).await.unwrap();
    assert_eq!(
        bus.network.get(chain, "observed_bundle").as_deref(),
        Some(&b"real-bundle"[..])
    );
    assert_eq!(
        bus.network.get(chain, "observed_module").as_deref(),
        Some(&b"real-module"[..])
    );
}

#[tokio::test]
async fn deliver_to_module_routes_only_to_addressed_bundle_and_module() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _) = network_bus(vec![
        listener(
            "mod-a",
            ModulePhase::Core,
            &["ping"],
            NetworkBehavior::WriteOnly("handled", "from-a"),
            Arc::clone(&visits),
        )
        .with_bundle("bundle-a"),
        listener(
            "mod-b",
            ModulePhase::Core,
            &["ping"],
            NetworkBehavior::WriteOnly("handled", "from-b"),
            Arc::clone(&visits),
        )
        .with_bundle("bundle-b"),
    ]);

    let reply = bus
        .deliver_to_module("bundle-b", "mod-b", "ping", "peer-1", "hi".into())
        .await
        .expect("directed delivery succeeds");
    assert_eq!(
        reply.get("handled").map(Vec::as_slice),
        Some(&b"from-b"[..])
    );
    assert_eq!(visits.lock().unwrap().as_slice(), &["mod-b:ping"]);

    let err = bus
        .deliver_to_module("bundle-a", "mod-b", "ping", "peer-1", "hi".into())
        .await
        .expect_err("wrong bundle for module must be rejected");
    assert!(err.contains("bundle-a::mod-b"), "{err}");
}
