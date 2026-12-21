//! Control-plane subscribe isolation, unforgeable caller identity, and
//! addressed module routing assertions (`ride:kernel@0.1.2`).

use super::super::*;
use super::component_test::{listener_module, listener_wasm};
use super::{TestBehavior, listener, test_bus};
use std::sync::Mutex;

#[tokio::test]
async fn guest_subscribe_policy_protects_kernel_control_plane() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let owner = runtime
        .prepare_module(
            ModuleManifest::new("local/probe-target"),
            crate::wasm::BundleContext::new(
                "local/probe-target",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            bytes,
        )
        .unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(owner)).await.unwrap();
    let bus = orch.bus();

    for allowed in [
        "ghcr.io/alice/mod#internal",
        "ghcr.io/bob/api#ext/hook",
        "host/kernel#ext/http",
        "host/kernel#machine/join",
        "host/kernel#config/changed",
        "host/kernel#state/changed",
    ] {
        assert!(
            crate::wasm::manifest::is_allowed_guest_subscribe(allowed),
            "expected allowed: {allowed}"
        );
    }
    for denied in [
        "host/kernel#bundles",
        "host/kernel#modules",
        "host/kernel#module/retired",
        "host/kernel#module/stream",
        "host/kernel#egress",
        "host/kernel#config",
        "host/kernel#state",
        "host/kernel#*",
    ] {
        assert!(
            !crate::wasm::manifest::is_allowed_guest_subscribe(denied),
            "expected denied: {denied}"
        );
        assert!(
            !bus.has_module_listener("local/probe-target", denied),
            "guest cannot subscribe to control-plane `{denied}`"
        );
    }
}

#[tokio::test]
async fn guest_cannot_forge_caller_identity_across_bus_requests() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let spoofer = listener_module(&runtime, "local/real-module");
    let target = runtime
        .prepare_module(
            ModuleManifest::new("local/probe-target"),
            crate::wasm::BundleContext::new(
                "local/probe-target",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            bytes,
        )
        .unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(spoofer)).await.unwrap();
    orch.mount_and_start(Arc::new(target)).await.unwrap();

    let reply = orch
        .bus()
        .request_from(
            ModuleKey::host("host"),
            None,
            "local/test#spoof",
            Vec::new(),
            RequestOptions {
                target: Some(ModuleKey::new("local/real-module")),
                ..Default::default()
            },
        )
        .await
        .expect("spoof test call completes");
    assert_eq!(
        String::from_utf8(reply).unwrap(),
        "caller=local/real-module;seed=from-spoof"
    );
}

#[tokio::test]
async fn deliver_to_module_routes_only_to_addressed_module() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![
        listener(
            "local/mod-a",
            &["local/test#ping"],
            TestBehavior::Reply("from-a"),
            Arc::clone(&visits),
        ),
        listener(
            "local/mod-b",
            &["local/test#ping"],
            TestBehavior::Reply("from-b"),
            Arc::clone(&visits),
        ),
    ]);

    let reply = bus
        .deliver_to_module("local/mod-b", "local/test#ping", "peer-1", "hi".into())
        .await
        .expect("directed delivery succeeds");
    assert_eq!(reply, b"from-b");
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
