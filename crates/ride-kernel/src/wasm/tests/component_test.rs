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
         the cross-store borrow<context> path was NOT exercised by this run\n"
    );
}

fn fixture_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/network-listener")
}

fn build_listener_wasm() -> Option<Vec<u8>> {
    let dir = fixture_dir();
    let artifact = dir.join("target/wasm32-wasip2/release/network_listener.wasm");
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
            .args(["build", "--release", "--target", "wasm32-wasip2"])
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

pub(super) fn listener_module(
    runtime: &WasmRuntime,
    id: &str,
    visibility: ChannelVisibility,
    channel: &str,
) -> WasmModule {
    runtime
        .prepare_module(
            ModuleManifest::new(id).with_listen(channel, visibility),
            crate::wasm::BundleContext::new(id, std::env::temp_dir(), BundlePermissions::default()),
            listener_wasm().expect("the listener fixture built"),
        )
        .expect("the listener component prepares")
}

#[tokio::test]
async fn a_real_component_listener_reads_and_writes_the_chain() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(
        &runtime,
        "local/listener",
        ChannelVisibility::Public,
        "local/test#probe",
    )))
    .await
    .unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    bus.network
        .set_attr(chain, "seed".into(), b"from-host".to_vec());
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#probe",
        CallOptions::default(),
    )
    .await
    .expect("the real guest listener ran");
    assert_eq!(
        bus.network.get_attr(chain, "seen").as_deref(),
        Some(&b"from-host"[..])
    );
    assert_eq!(
        bus.network.get_attr(chain, "raw").as_deref(),
        Some(&[0xff, 0x00, 0x80][..])
    );
}

#[tokio::test]
async fn a_listener_can_reenter_itself_on_one_chain() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(
        &runtime,
        "local/solo",
        ChannelVisibility::Public,
        "local/test#selfemit",
    )))
    .await
    .unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        bus.call_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "local/test#selfemit",
            CallOptions::default(),
        ),
    )
    .await
    .expect("the reentrant call completes instead of hanging");
    out.expect("the reentrant call succeeded");
    assert_eq!(
        bus.network.get_attr(chain, "inner-saw").as_deref(),
        Some(&b"outer"[..])
    );
    assert_eq!(
        bus.network.get_attr(chain, "after").as_deref(),
        Some(&b"outer-continued"[..])
    );
}

#[tokio::test]
async fn a_real_component_listener_continues_the_chain_and_writes_after_next() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    let mut outer_manifest = ModuleManifest::new("local/outer").with_listen_spec(
        ListenSpec::new("local/test#onion", ChannelVisibility::Public).with_before("local/inner"),
    );
    outer_manifest.id = "local/outer".to_string();
    let outer = runtime
        .prepare_module(
            outer_manifest,
            crate::wasm::BundleContext::new(
                "local/outer",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            listener_wasm().expect("the listener fixture built"),
        )
        .unwrap();
    orch.mount_and_start(Arc::new(outer)).await.unwrap();
    orch.mount_and_start(Arc::new(listener_module(
        &runtime,
        "local/inner",
        ChannelVisibility::Public,
        "local/test#onion",
    )))
    .await
    .unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    bus.network
        .set_attr(chain, "seed".into(), b"from-host".to_vec());
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#onion",
        CallOptions::default(),
    )
    .await
    .expect("both real guest listeners ran");
    assert_eq!(
        bus.network.get_attr(chain, "seen").as_deref(),
        Some(&b"from-host"[..])
    );
    assert_eq!(
        bus.network.get_attr(chain, "post").as_deref(),
        Some(&b"after-next"[..])
    );
}

#[tokio::test]
async fn runtime_subscription_routing_ignores_declared_but_unsubscribed_channels() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    let module = runtime
        .prepare_module(
            ModuleManifest::new("local/partial-sub")
                .with_listen("local/test#probe", ChannelVisibility::Public)
                .with_listen("local/test#never-subscribed", ChannelVisibility::Public),
            crate::wasm::BundleContext::new(
                "local/partial-sub",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            listener_wasm().unwrap(),
        )
        .unwrap();
    orch.mount_and_start(Arc::new(module)).await.unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    assert!(
        bus.call_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "local/test#probe",
            CallOptions::default()
        )
        .await
        .is_ok()
    );
    assert!(
        bus.call_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "local/test#never-subscribed",
            CallOptions::default()
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn real_component_exposes_host_origin_and_resolves_relative_channels() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    let module = runtime
        .prepare_module(
            ModuleManifest::new("local/origin-probe")
                .with_listen("#origin", ChannelVisibility::Public),
            crate::wasm::BundleContext::new(
                "local/origin-probe",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            bytes,
        )
        .unwrap();
    orch.mount_and_start(Arc::new(module)).await.unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/origin-probe#origin",
        CallOptions::default(),
    )
    .await
    .expect("relative #origin channel resolved and delivered");
    assert_eq!(
        bus.network.get_attr(chain, "origin").as_deref(),
        Some(&b"local/origin-probe"[..])
    );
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
    let module = runtime
        .prepare_module(
            ModuleManifest::new("local/ext-mod")
                .with_listen("local/test#probe", ChannelVisibility::Public),
            crate::wasm::BundleContext::new(
                "local/ext-mod",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            listener_wasm().unwrap(),
        )
        .unwrap();
    orch.mount_and_start(Arc::new(module)).await.unwrap();
    assert!(
        orch.bus()
            .has_module_listener("local/ext-mod", "local/test#probe")
    );
}

#[tokio::test]
async fn undeclared_own_origin_channel_subscribes_implicitly_as_private() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    let module = runtime
        .prepare_module(
            ModuleManifest::new("local/origin-probe"),
            crate::wasm::BundleContext::new(
                "local/origin-probe",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            bytes,
        )
        .unwrap();
    orch.mount_and_start(Arc::new(module)).await.unwrap();
    let bus = orch.bus();
    assert!(bus.has_module_listener("local/origin-probe", "local/origin-probe#origin"));
    assert!(!bus.has_module_listener("local/origin-probe", "local/test#probe"));

    for caller in [
        ModuleKey::host("host"),
        ModuleKey::new("local/origin-probe"),
    ] {
        let chain = bus.network.open();
        bus.call_on_chain(
            chain,
            caller,
            None,
            "local/origin-probe#origin",
            CallOptions::default(),
        )
        .await
        .unwrap();
    }
    let err = bus
        .call_on_chain(
            bus.network.open(),
            ModuleKey::new("local/other-caller"),
            None,
            "local/origin-probe#origin",
            CallOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(err.contains("is private to `local/origin-probe`"), "{err}");
}
