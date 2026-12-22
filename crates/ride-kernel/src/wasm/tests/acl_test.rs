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
        "host/kernel#module/rpc",
        "host/kernel#module/retired",
        "host/kernel#module/stream",
        "host/kernel#ext/http",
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
async fn targeted_request_routes_only_to_addressed_module() {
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

    let reply = super::deliver_host_to(&bus, "local/mod-b", "local/test#ping", "peer-1", "hi")
        .await
        .expect("directed delivery succeeds");
    assert_eq!(reply, b"from-b");
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["local/mod-b:local/test#ping"]
    );

    let err = super::deliver_host_to(&bus, "local/missing", "local/test#ping", "peer-1", "hi")
        .await
        .expect_err("unknown target module must be rejected");
    assert!(err.contains("local/missing"), "{err}");
}

#[tokio::test]
async fn installing_module_has_own_capabilities_during_probe_mount_and_swap() {
    struct ConfigStartStub {
        id: &'static str,
        capabilities: Vec<String>,
        read_on_start: bool,
        fail_after_read: bool,
    }

    impl BusModule for ConfigStartStub {
        fn manifest(&self) -> ModuleManifest {
            let mut m = ModuleManifest::new(self.id);
            m.capabilities = self.capabilities.clone();
            m
        }

        fn start(&self, bus: &Bus) -> BoxFuture<'_, Result<(), String>> {
            let bus = bus.clone();
            let id = self.id;
            let read_on_start = self.read_on_start;
            let fail_after_read = self.fail_after_read;
            Box::pin(async move {
                if read_on_start {
                    let payload = serde_json::to_vec(&serde_json::json!({
                        "op": "get",
                        "section": "providers",
                    }))
                    .expect("encode config request");
                    bus.request_from(
                        ModuleKey::new(id),
                        None,
                        crate::shared_config::KERNEL_CONFIG_CHANNEL,
                        payload,
                        RequestOptions::default(),
                    )
                    .await?;
                }
                if fail_after_read {
                    return Err("intentional start failure".into());
                }
                Ok(())
            })
        }
    }

    let tmp_cfg = std::env::temp_dir().join(format!(
        "ride-acl-installing-caps-{}.json",
        uuid::Uuid::new_v4()
    ));
    let orch = Orchestrator::new().with_shared_config(
        crate::shared_config::SharedConfigStore::new(tmp_cfg.clone()),
    );
    let bus = orch.bus();

    // 1. Fresh probe & mount succeed when the candidate declares `config:providers`.
    let with_cap: Arc<dyn BusModule> = Arc::new(ConfigStartStub {
        id: "local/provider-stub",
        capabilities: vec!["config:providers".into()],
        read_on_start: true,
        fail_after_read: false,
    });
    bus.probe(&with_cap)
        .await
        .expect("probe with declared capability succeeds");
    bus.mount(with_cap)
        .await
        .expect("mount with declared capability succeeds");

    // 2. Candidate missing `config:providers` is still denied during probe.
    let without_cap: Arc<dyn BusModule> = Arc::new(ConfigStartStub {
        id: "local/no-cap-stub",
        capabilities: Vec::new(),
        read_on_start: true,
        fail_after_read: false,
    });
    let err = bus
        .probe(&without_cap)
        .await
        .expect_err("probe without capability must fail");
    assert!(err.contains("lacks `config:providers` capability"), "{err}");

    // 3. Hot-swap upgrade granting a new capability succeeds during start().
    let v1: Arc<dyn BusModule> = Arc::new(ConfigStartStub {
        id: "local/upgradable",
        capabilities: Vec::new(),
        read_on_start: false,
        fail_after_read: false,
    });
    bus.mount(v1).await.expect("mount v1 succeeds");
    let v2: Arc<dyn BusModule> = Arc::new(ConfigStartStub {
        id: "local/upgradable",
        capabilities: vec!["config:providers".into()],
        read_on_start: true,
        fail_after_read: false,
    });
    bus.swap("local/upgradable", v2)
        .await
        .expect("swap granting config:providers succeeds");

    // 4. Failed swap never leaks candidate capabilities into the active module entry.
    let v3: Arc<dyn BusModule> = Arc::new(ConfigStartStub {
        id: "local/upgradable",
        capabilities: vec!["config:providers".into(), "config:mcp".into()],
        read_on_start: true,
        fail_after_read: true,
    });
    let err = bus
        .swap("local/upgradable", v3)
        .await
        .expect_err("v3 start failure aborts swap");
    assert!(err.contains("intentional start failure"), "{err}");
    assert_eq!(
        bus.module_capabilities(&ModuleKey::new("local/upgradable")),
        Some(vec!["config:providers".to_string()])
    );

    let _ = std::fs::remove_file(tmp_cfg);
}
