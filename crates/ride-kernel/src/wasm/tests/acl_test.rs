//! Runtime `emit` ACL, unforgeable caller identity, and addressed module
//! routing assertions (`ride:kernel@0.4.0`).

use super::*;
use std::sync::Mutex;

#[tokio::test]
async fn undeclared_emit_is_rejected_at_runtime() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let module = runtime
        .prepare_module(
            ModuleManifest::new("local/strict-emitter")
                .with_emit("ride:kernel/bus@0.4.0")
                .with_listen("local/test#undeclared", ListenRole::Default),
            crate::wasm::BundleContext::new(
                "local/strict-emitter",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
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
            "local/test#undeclared",
            CallOptions::default(),
        )
        .await
        .expect_err("emitting an undeclared channel must be rejected at runtime");
    assert!(
        err.contains("not permitted to emit on channel `local/test#forbidden`"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn guest_cannot_forge_caller_identity_on_emit() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let spoofer = runtime
        .prepare_module(
            ModuleManifest::new("local/real-module")
                .with_emit("ride:kernel/bus@0.4.0")
                .with_emit("local/test#probe")
                .with_listen("local/test#spoof", ListenRole::Default),
            crate::wasm::BundleContext::new(
                "local/real-module",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            bytes,
        )
        .unwrap();
    let probe_listener = listener_module(
        &runtime,
        "local/probe-target",
        ListenRole::Default,
        "local/test#probe",
    );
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
        "local/test#spoof",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        bus.network.get_attr(chain, "observed_caller").as_deref(),
        Some(&b"local/real-module"[..])
    );
}

#[tokio::test]
async fn deliver_to_module_routes_only_to_addressed_module() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _) = network_bus(vec![
        listener(
            "local/mod-a",
            ListenRole::Default,
            &["local/test#ping"],
            NetworkBehavior::WriteAttrThenEnd("handled", "from-a"),
            Arc::clone(&visits),
        ),
        listener(
            "local/mod-b",
            ListenRole::Default,
            &["local/test#ping"],
            NetworkBehavior::WriteAttrThenEnd("handled", "from-b"),
            Arc::clone(&visits),
        ),
    ]);

    let reply = bus
        .deliver_to_module("local/mod-b", "local/test#ping", "peer-1", "hi".into())
        .await
        .expect("directed delivery succeeds");
    assert_eq!(
        reply.attrs.get("handled").map(Vec::as_slice),
        Some(&b"from-b"[..])
    );
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["local/mod-b:local/test#ping"]
    );

    let err = bus
        .deliver_to_module("local/missing", "local/test#ping", "peer-1", "hi".into())
        .await
        .expect_err("unknown target module must be rejected");
    assert!(err.contains("local/missing"), "{err}");
}
