//! Runtime `emit` ACL, unforgeable caller identity, and addressed module
//! routing assertions (`ride:kernel@0.3.0`).

use super::*;
use std::sync::Mutex;

#[tokio::test]
async fn undeclared_emit_is_rejected_at_runtime() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let module = runtime
        .prepare_module(
            ModuleManifest::new("strict-emitter")
                .with_emit("ride:kernel/bus@0.3.0")
                .with_listen("undeclared", ListenRole::Default),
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
    let err = bus
        .call_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "undeclared",
            CallOptions::default(),
        )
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
                .with_emit("ride:kernel/bus@0.3.0")
                .with_emit("probe")
                .with_listen("spoof", ListenRole::Default),
            crate::wasm::BundleContext::new(
                "real-bundle",
                std::env::temp_dir(),
                BundlePermissions::default(),
            )
            .with_module_name("real-module"),
            bytes,
        )
        .unwrap();
    let probe_listener = listener_module(&runtime, "probe-target", ListenRole::Default, "probe");
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(spoofer)).await.unwrap();
    orch.mount_and_start(Arc::new(probe_listener))
        .await
        .unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "spoof",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        bus.network.get_attr(chain, "observed_bundle").as_deref(),
        Some(&b"real-bundle"[..])
    );
    assert_eq!(
        bus.network.get_attr(chain, "observed_module").as_deref(),
        Some(&b"real-module"[..])
    );
}

#[tokio::test]
async fn deliver_to_module_routes_only_to_addressed_bundle_and_module() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _) = network_bus(vec![
        listener(
            "mod-a",
            ListenRole::Default,
            &["ping"],
            NetworkBehavior::WriteAttrThenEnd("handled", "from-a"),
            Arc::clone(&visits),
        )
        .with_bundle("bundle-a"),
        listener(
            "mod-b",
            ListenRole::Default,
            &["ping"],
            NetworkBehavior::WriteAttrThenEnd("handled", "from-b"),
            Arc::clone(&visits),
        )
        .with_bundle("bundle-b"),
    ]);

    let reply = bus
        .deliver_to_module("bundle-b", "mod-b", "ping", "peer-1", "hi".into())
        .await
        .expect("directed delivery succeeds");
    assert_eq!(
        reply.attrs.get("handled").map(Vec::as_slice),
        Some(&b"from-b"[..])
    );
    assert_eq!(visits.lock().unwrap().as_slice(), &["mod-b:ping"]);

    let err = bus
        .deliver_to_module("bundle-a", "mod-b", "ping", "peer-1", "hi".into())
        .await
        .expect_err("wrong bundle for module must be rejected");
    assert!(err.contains("bundle-a/mod-b"), "{err}");
}
