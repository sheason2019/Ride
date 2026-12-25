//! Real WASIp3 component fixture tests (`network-listener`) and host extension checks.

use super::super::*;
use std::path::Path;

pub(super) fn listener_wasm() -> Option<&'static [u8]> {
    static WASM: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    WASM.get_or_init(build_listener_wasm).as_deref()
}

fn announce_skip(reason: String) {
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "\nSKIPPED a_real_component_listener_*: {reason}\n\
         the cross-store delivery path was NOT exercised by this run\n"
    );
}

fn fixture_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/network-listener")
}

fn build_listener_wasm() -> Option<Vec<u8>> {
    let dir = fixture_dir();
    let artifact = dir.join("target/wasm32-wasip3/release/network_listener.wasm");
    let sources = [
        dir.join("src/lib.rs"),
        dir.join("wit/kernel.wit"),
        dir.join("Cargo.toml"),
    ];
    let built = std::fs::metadata(&artifact).and_then(|m| m.modified()).ok();
    let stale = built.is_none_or(|ts| {
        sources.iter().any(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t > ts)
        })
    });
    if stale {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip3"])
            .output();
        match output {
            Ok(output) if output.status.success() => {}
            Ok(output) => {
                announce_skip(format!(
                    "building {} failed\n{}",
                    dir.display(),
                    String::from_utf8_lossy(&output.stderr)
                ));
                return None;
            }
            Err(err) => {
                announce_skip(format!("could not run cargo for {}: {err}", dir.display()));
                return None;
            }
        }
    }
    match std::fs::read(&artifact) {
        Ok(bytes) => Some(bytes),
        Err(err) => {
            announce_skip(format!("{} is unreadable: {err}", artifact.display()));
            None
        }
    }
}

pub(super) fn listener_module(runtime: &WasmRuntime, id: &str) -> WasmModule {
    let spec: AsyncApiSpec = serde_json::from_value(serde_json::json!({
        "asyncapi": "3.0.0",
        "info": { "title": id, "version": "0.1.0" },
        "channels": {
            "probe": { "address": "test/ext/probe" },
            "refuse": { "address": "test/ext/refuse" },
            "selfemit": { "address": "test/ext/selfemit" },
            "drop": { "address": "test/ext/reply-drop" },
            "callTarget": { "address": "test/ext/call-target" },
            "spoof": { "address": "test/ext/spoof" },
            "origin": { "address": "test/ext/origin" },
            "forward": { "address": "test/ext/forward" }
        },
        "operations": {
            "rProbe": { "action": "receive", "channel": { "$ref": "#/channels/probe" }, "x-mode": "request" },
            "sProbe": { "action": "send", "channel": { "$ref": "#/channels/probe" }, "x-mode": "request" },
            "rRefuse": { "action": "receive", "channel": { "$ref": "#/channels/refuse" }, "x-mode": "request" },
            "rSelf": { "action": "receive", "channel": { "$ref": "#/channels/selfemit" }, "x-mode": "request" },
            "sSelf": { "action": "send", "channel": { "$ref": "#/channels/selfemit" }, "x-mode": "request" },
            "rDrop": { "action": "receive", "channel": { "$ref": "#/channels/drop" }, "x-mode": "request" },
            "rTarget": { "action": "receive", "channel": { "$ref": "#/channels/callTarget" }, "x-mode": "request" },
            "rSpoof": { "action": "receive", "channel": { "$ref": "#/channels/spoof" }, "x-mode": "request" },
            "rOrigin": { "action": "receive", "channel": { "$ref": "#/channels/origin" }, "x-mode": "request" },
            "rForward": { "action": "receive", "channel": { "$ref": "#/channels/forward" }, "x-mode": "request" }
        }
    }))
    .expect("listener asyncapi");
    runtime
        .prepare_module(
            ModuleManifest::new(id).with_asyncapi(spec).unwrap(),
            crate::wasm::ModuleContext::new(id, std::env::temp_dir(), PermissionGrants::default()),
            listener_wasm().expect("the listener fixture built"),
        )
        .expect("the listener component prepares")
}

#[tokio::test]
async fn a_real_component_listener_reads_payload_and_replies() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(&runtime, "local/listener")))
        .await
        .unwrap();
    let bus = orch.bus();
    let reply = super::deliver_host(&bus, "test/ext/probe", "peer", "from-host")
        .await
        .expect("the real guest listener ran");
    assert_eq!(
        String::from_utf8(reply).unwrap(),
        "caller=host/host;seed=from-host"
    );
}

#[tokio::test]
async fn a_listener_can_reenter_itself_on_the_bus() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(&runtime, "local/solo")))
        .await
        .unwrap();
    let bus = orch.bus();
    let reply = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        super::deliver_host(&bus, "test/ext/selfemit", "peer", ":seed"),
    )
    .await
    .expect("the reentrant call completes instead of hanging")
    .expect("the reentrant call succeeded");
    assert_eq!(
        String::from_utf8(reply).unwrap(),
        "outer:seed;after=outer-continued"
    );
}

#[tokio::test]
async fn dropping_delivery_without_reply_returns_error() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(&runtime, "local/drop-probe")))
        .await
        .unwrap();
    let err = super::deliver_host(&orch.bus(), "test/ext/reply-drop", "peer", Vec::new())
        .await
        .expect_err("dropping unary Delivery without reply must return error");
    assert!(err.contains("dropped unary delivery"), "{err}");
}

#[tokio::test]
async fn runtime_subscription_routing_ignores_unsubscribed_channels() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(&runtime, "local/partial-sub")))
        .await
        .unwrap();
    let bus = orch.bus();
    assert!(
        super::deliver_host(&bus, "test/ext/probe", "peer", Vec::new())
            .await
            .is_ok()
    );
    assert!(
        super::deliver_host(&bus, "test/ext/never-subscribed", "peer", Vec::new())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn real_component_exposes_host_origin_and_resolves_relative_channels() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(&runtime, "local/origin-probe")))
        .await
        .unwrap();
    let reply = super::deliver_host(&orch.bus(), "test/ext/origin", "peer", Vec::new())
        .await
        .expect("origin channel resolved and delivered");
    assert_eq!(reply, b"local/origin-probe");
}

struct DummyExtension(&'static str);

impl HostExtension for DummyExtension {
    fn name(&self) -> &str {
        self.0
    }

    fn add_to_linker(
        &self,
        _linker: &mut wasmtime::component::Linker<HostState>,
    ) -> wasmtime::Result<()> {
        Ok(())
    }

    fn on_store_init(&self, state: &mut HostState) {
        state.insert_extension_state::<String>(format!("init:{}", self.0));
    }
}

#[tokio::test]
async fn runtime_tracks_registered_host_extensions() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new()
        .unwrap()
        .with_extension(Arc::new(DummyExtension("ride:test/ext@0.2.0")));
    assert_eq!(runtime.extensions().len(), 1);
    assert_eq!(runtime.extensions()[0].name(), "ride:test/ext@0.2.0");

    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(&runtime, "local/ext-mod")))
        .await
        .unwrap();
    assert!(
        orch.bus()
            .has_module_listener("local/ext-mod", "test/ext/probe")
    );
}
