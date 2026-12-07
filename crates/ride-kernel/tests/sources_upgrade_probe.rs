//! Regression test: upgrading `ride-std-sources` while an older
//! `ride-std-workspace` is still mounted on the bus must not fail `init()`
//! when `ride-std::core::ext-config` returns an error (such as the
//! pre-`f0a08aa5` EOF decode error), and `defer_reconcile` must retry once the
//! new workspace listener is swapped onto the bus.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use futures::future::BoxFuture;
use ride_kernel::wasm::{Bus, BusModule, ListenerInvocation};
use ride_kernel::{
    BundleContext, BundleManifest, BundlePermissions, DangerousPermission, ModuleManifest,
    ModulePhase, Orchestrator, Placement, WasmRuntime,
};

const EXT_CONFIG_CHANNEL: &str = "ride-std::core::ext-config";

struct MockWorkspaceExtConfig {
    upgraded: Arc<AtomicBool>,
    upgraded_hits: Arc<AtomicUsize>,
}

impl BusModule for MockWorkspaceExtConfig {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("mock-workspace")
            .with_phase(ModulePhase::Core)
            .with_listen(EXT_CONFIG_CHANNEL)
    }

    fn invoke_listener(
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
            bus.chain_value(invocation.chain_id, "request").is_some(),
            "upgraded workspace listener expects `request` chain value"
        );
        bus.set_chain_value(
            invocation.chain_id,
            "response",
            br#"{"value_json":null}"#.to_vec(),
        );
        self.upgraded_hits.fetch_add(1, Ordering::AcqRel);
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sources_init_defers_and_recovers_when_ext_config_probe_errors() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let wasm_path = manifest_dir.join("../../target/wasm32-wasip2/release/ride_std_sources.wasm");
    if !wasm_path.is_file() {
        return;
    }
    let bundle_raw =
        std::fs::read_to_string(manifest_dir.join("../ride-std/bundle.json")).expect("bundle.json");
    let bundle = BundleManifest::parse(&bundle_raw).expect("parse ride-std bundle.json");
    let sources_manifest = bundle
        .modules
        .into_iter()
        .find(|m| m.name == "ride-std-sources")
        .expect("ride-std-sources manifest entry");
    let wasm_bytes = std::fs::read(&wasm_path).expect("read ride_std_sources.wasm");

    let upgraded = Arc::new(AtomicBool::new(false));
    let upgraded_hits = Arc::new(AtomicUsize::new(0));

    let orch = Orchestrator::new();
    let bus = orch.bus();
    bus.mount(
        Placement::Fresh,
        Arc::new(MockWorkspaceExtConfig {
            upgraded: Arc::clone(&upgraded),
            upgraded_hits: Arc::clone(&upgraded_hits),
        }),
    )
    .await
    .expect("mount mock workspace");

    let sandbox = tempfile::tempdir().expect("temp sandbox");
    let runtime = WasmRuntime::new().expect("wasm runtime");
    let module = runtime
        .prepare_module(
            sources_manifest,
            BundleContext::new(
                "ride-std",
                sandbox.path().to_path_buf(),
                BundlePermissions {
                    dangerous: vec![DangerousPermission::HostExec],
                },
            ),
            &wasm_bytes,
        )
        .expect("prepare ride-std-sources module");

    bus.mount(Placement::Fresh, Arc::new(module))
        .await
        .expect("ride-std-sources init must succeed when old workspace errors on ext-config probe");

    // Simulate the new `ride-std-workspace` taking over after `probe_batch`.
    upgraded.store(true, Ordering::Release);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while upgraded_hits.load(Ordering::Acquire) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "defer_reconcile did not retry and reach upgraded workspace within 2s"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let _ = bus.unmount("ride-std-sources").await;
    let _ = bus.unmount("mock-workspace").await;
}
