//! Regression test: upgrading `ride-std-ext-sources` while an older
//! `ride-std-workspace` is still mounted on the bus must not fail `init()`
//! when `ride-std::core::ext-config` returns an error (such as the
//! pre-`f0a08aa5` EOF decode error), and `defer_reconcile` must retry once the
//! new workspace listener is swapped onto the bus.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use futures::future::BoxFuture;
use ride_kernel::wasm::{Bus, BusModule, ListenerInvocation, SERVICE_CHANGED_CHANNEL};
use ride_kernel::{
    BundleContext, BundlePermissions, DangerousPermission, ListenRole, ModuleManifest,
    Orchestrator, WasmRuntime, wasm::PROTOCOL_VERSION,
};

const EXT_CONFIG_CHANNEL: &str = "ride-std::core::ext-config";

struct MockWorkspaceExtConfig {
    upgraded: Arc<AtomicBool>,
    upgraded_hits: Arc<AtomicUsize>,
}

impl BusModule for MockWorkspaceExtConfig {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("mock-workspace").with_listen(EXT_CONFIG_CHANNEL, ListenRole::Default)
    }

    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        if !self.upgraded.load(Ordering::Acquire) {
            return Box::pin(async {
                Err("EOF while parsing a value at line 1 column 0".to_string())
            });
        }
        assert!(
            !bus.chain_request(invocation.chain_id).is_empty(),
            "upgraded workspace listener expects non-empty `request` bytes"
        );
        bus.set_chain_response(invocation.chain_id, br#"{"value_json":null}"#.to_vec());
        self.upgraded_hits.fetch_add(1, Ordering::AcqRel);
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sources_init_defers_and_recovers_when_ext_config_probe_errors() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let wasm_path =
        manifest_dir.join("../../target/wasm32-wasip2/release/ride_std_ext_sources.wasm");
    if !wasm_path.is_file() {
        return;
    }
    let sources_manifest: ModuleManifest = ModuleManifest::parse(
        &serde_json::json!({
            "id": "ghcr.io/sheason2019/ride-std-ext-sources",
            "version": "0.1.0",
            "protocol": PROTOCOL_VERSION,
            "wasm": "ride_std_ext_sources.wasm",
            "permissions": { "dangerous": ["host_exec"] },
            "requires": ["ride-std::core::ext-config"],
            "emits": [
                "ride:kernel/process@0.4.0",
                "ride:kernel/bus@0.4.0",
                "ride-std::agent::api",
                "ride-std::core::ext-config",
                "ride-std::persist::server"
            ],
            "listens": [
                { "channel": "ride-std::ext::tool-catalog", "role": "contributor" },
                { "channel": "ride-std::ext::tool-execute", "role": "default" },
                { "channel": "ride-std::ext::config-validate", "role": "contributor" },
                { "channel": "ride-std::ext::config-reloaded", "role": "observer" },
                { "channel": "ride-std::ext::instruction", "role": "contributor" },
                { "channel": "ride-std::agent::event", "role": "observer" },
                { "channel": "kernel::service::changed", "role": "observer" }
            ]
        })
        .to_string(),
    )
    .expect("parse sources module.json");
    let wasm_bytes = std::fs::read(&wasm_path).expect("read ride_std_ext_sources.wasm");

    let upgraded = Arc::new(AtomicBool::new(false));
    let upgraded_hits = Arc::new(AtomicUsize::new(0));

    let orch = Orchestrator::new();
    let bus = orch.bus();
    orch.mount_and_start(Arc::new(MockWorkspaceExtConfig {
        upgraded: Arc::clone(&upgraded),
        upgraded_hits: Arc::clone(&upgraded_hits),
    }))
    .await
    .expect("mount mock workspace");

    let sandbox = tempfile::tempdir().expect("temp sandbox");
    let runtime = WasmRuntime::new().expect("wasm runtime");
    let module = runtime
        .prepare_module(
            sources_manifest,
            BundleContext::new(
                "ghcr.io/sheason2019/ride-std-ext-sources",
                sandbox.path().to_path_buf(),
                BundlePermissions {
                    dangerous: vec![DangerousPermission::HostExec],
                },
            ),
            &wasm_bytes,
        )
        .expect("prepare ride-std-ext-sources module");

    orch.mount_and_start(Arc::new(module)).await.expect(
        "ride-std-ext-sources start must succeed when old workspace errors on ext-config probe",
    );

    // Simulate the new `ride-std-workspace` taking over and notifying service readiness.
    upgraded.store(true, Ordering::Release);
    bus.publish(
        SERVICE_CHANGED_CHANNEL,
        None,
        serde_json::to_vec(&serde_json::json!({
            "channel": EXT_CONFIG_CHANNEL,
            "id": "host/mock-workspace",
            "status": "ready"
        }))
        .unwrap(),
        None,
    )
    .await
    .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while upgraded_hits.load(Ordering::Acquire) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "defer_reconcile did not retry and reach upgraded workspace within 2s"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let _ = bus.unmount("ride-std-ext-sources").await;
    let _ = bus.unmount("mock-workspace").await;
}
