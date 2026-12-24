//! Milestone M1 integration tests for CNCF Wasm OCI metadata extraction,
//! zero-WASM Meta-Packages, and `interface:<url>` dynamic target routing.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use ride_kernel::module::{
    ModuleLoader, OCI_INDEX_MEDIA_TYPE, WasmOciConfig, pack_module_dir_to_oci_tar,
};
use ride_kernel::wasm::{
    ModuleContext, ModuleManifest, ModulePermissions, PROTOCOL_VERSION, WasmModule, WasmRuntime,
};
use ride_kernel::{KernelConfig, KernelRuntime, NodeRole, Orchestrator, RidePaths};
use serde_json::json;

fn hello_fixture_wasm() -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-module");
    let artifact = dir.join("target/wasm32-wasip3/release/hello_module.wasm");
    if !artifact.is_file() {
        let status = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip3"])
            .status()
            .expect("cargo builds hello-module");
        assert!(status.success(), "hello-module build failed");
    }
    std::fs::read(&artifact).expect("hello_module.wasm is built")
}

#[test]
fn wasm_oci_config_records_component_exports_and_imports_via_wasmparser() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("comp");
    std::fs::create_dir_all(&dir).unwrap();
    let wasm = hello_fixture_wasm();
    std::fs::write(dir.join("hello.wasm"), &wasm).unwrap();
    std::fs::write(
        dir.join("module.json"),
        json!({
            "id": "local/component-meta",
            "version": "0.1.0",
            "protocol": PROTOCOL_VERSION,
            "wasm": "hello.wasm"
        })
        .to_string(),
    )
    .unwrap();

    let tar = pack_module_dir_to_oci_tar(&dir).expect("pack component");
    let mut entries = BTreeMap::new();
    for entry in tar::Archive::new(tar.as_slice()).entries().unwrap() {
        let mut entry = entry.unwrap();
        let name = entry.path().unwrap().to_string_lossy().into_owned();
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut buf).unwrap();
        entries.insert(name, buf);
    }

    let index: oci_spec::image::ImageIndex =
        oci_spec::image::ImageIndex::from_reader(entries["index.json"].as_slice()).unwrap();
    assert_eq!(index.schema_version(), 2);
    assert_eq!(
        index
            .media_type()
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some(OCI_INDEX_MEDIA_TYPE)
    );
    let manifest_hex = index.manifests()[0]
        .digest()
        .as_ref()
        .strip_prefix("sha256:")
        .unwrap();
    let manifest: oci_spec::image::ImageManifest =
        serde_json::from_slice(&entries[&format!("blobs/sha256/{manifest_hex}")]).unwrap();
    assert!(
        manifest.artifact_type().is_none(),
        "CNCF Wasm OCI omits custom artifactType"
    );
    let cfg_hex = manifest
        .config()
        .digest()
        .as_ref()
        .strip_prefix("sha256:")
        .unwrap();
    let cfg: WasmOciConfig =
        serde_json::from_slice(&entries[&format!("blobs/sha256/{cfg_hex}")]).unwrap();
    assert_eq!(cfg.architecture, "wasm");
    assert_eq!(cfg.os, "wasip3");
    assert_eq!(cfg.layer_digests.len(), 1);
    let comp = cfg.component.expect("component exports/imports extracted");
    assert!(
        comp.exports
            .iter()
            .any(|e| e.contains("ride:kernel/module-guest")),
        "missing module-guest export: {:?}",
        comp.exports
    );
    assert!(
        comp.imports.iter().any(|i| i.contains("ride:kernel/bus")),
        "missing bus import: {:?}",
        comp.imports
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn zero_wasm_meta_package_installs_lists_toggles_and_removes() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("meta");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("module.json"),
        json!({
            "id": "ghcr.io/ride/coding-preset",
            "version": "0.1.0",
            "protocol": PROTOCOL_VERSION,
            "dependencies": [
                { "interface": "ghcr.io/ride/api/agent", "version": "^0.1" }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let tar = pack_module_dir_to_oci_tar(&src).expect("pack meta-package");

    let home = tmp.path().join("home");
    let paths = RidePaths::new(&home);
    let loader = Arc::new(ModuleLoader::new(ride_kernel::module::LoaderContext::new(
        WasmRuntime::new().unwrap(),
        paths,
        NodeRole::Central,
    )));
    let orch = Orchestrator::new();
    let report = loader
        .install(&orch.bus(), &tar, &[])
        .await
        .expect("meta-package installs");
    assert!(report.installed && report.enabled);
    assert!(loader.peer_manifest().unwrap().modules.is_empty());

    let views = loader.list_views().unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].id, "ghcr.io/ride/coding-preset");
    assert_eq!(views[0].dependencies.len(), 1);
    assert!(matches!(
        &views[0].dependencies[0],
        ride_kernel::PackageDependency::Interface { interface, .. }
            if interface == "ghcr.io/ride/api/agent"
    ));

    let disabled = loader
        .set_enabled(&orch.bus(), "ghcr.io/ride/coding-preset", false, &[])
        .await
        .unwrap();
    assert!(!disabled.enabled);
    loader
        .remove(&orch.bus(), "ghcr.io/ride/coding-preset", true)
        .await
        .unwrap();
    assert!(loader.list_views().unwrap().is_empty());
}

fn prepare_greeter_module(
    id: &str,
    provides: &str,
    sandbox: &Path,
    identity: &str,
) -> Arc<WasmModule> {
    std::fs::create_dir_all(sandbox).unwrap();
    std::fs::write(sandbox.join("identity"), identity).unwrap();
    let runtime = WasmRuntime::new().unwrap();
    let manifest = ModuleManifest::new(id).with_provides(provides);
    let ctx = ModuleContext::new(id, sandbox.to_path_buf(), ModulePermissions::default());
    Arc::new(
        runtime
            .prepare_module(manifest, ctx, hello_fixture_wasm())
            .expect("prepare greeter"),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn interface_target_routing_resolves_unique_provider_and_rejects_missing_or_ambiguous() {
    let central_home = tempfile::tempdir().unwrap();
    let peer_home = tempfile::tempdir().unwrap();
    let caller_src = tempfile::tempdir().unwrap();
    let wasm = hello_fixture_wasm();

    std::fs::write(caller_src.path().join("caller.wasm"), &wasm).unwrap();
    std::fs::write(
        caller_src.path().join("module.json"),
        json!({
            "id": "local/caller",
            "version": "0.1.0",
            "protocol": PROTOCOL_VERSION,
            "wasm": "caller.wasm",
            "capabilities": [
                "rpc:interface:ghcr.io/ride/ifaces/greeter",
                "stream:interface:ghcr.io/ride/ifaces/greeter",
                "rpc:interface:ghcr.io/ride/ifaces/missing"
            ]
        })
        .to_string(),
    )
    .unwrap();

    let central_paths = RidePaths::new(central_home.path());
    let peer_paths = RidePaths::new(peer_home.path());
    ride_kernel::module::seed_module_from_dir(&central_paths, caller_src.path())
        .expect("seed caller");

    let server = KernelRuntime::start(
        KernelConfig::central(central_home.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
    )
    .await
    .expect("central starts");
    central_paths.copy_local_auth_to(&peer_paths).unwrap();

    let sandbox1 = central_paths.module_sandbox("local/greeter-one");
    server
        .orchestrator()
        .mount_and_start(prepare_greeter_module(
            "local/greeter-one",
            "ghcr.io/ride/ifaces/greeter@0.1.0",
            &sandbox1,
            "greeter-1",
        ))
        .await
        .expect("mount greeter-one");

    let peer = KernelRuntime::start(
        KernelConfig::peer(format!("http://127.0.0.1:{}", server.port().unwrap()))
            .with_paths(peer_paths),
    )
    .await
    .expect("peer starts");
    peer.sync_modules().await.expect("sync");

    let caller = ride_kernel::ModuleKey::new("local/caller");
    let iface_target = ride_kernel::ModuleKey::new("interface:ghcr.io/ride/ifaces/greeter");
    let opts = |target: ride_kernel::ModuleKey| ride_kernel::RequestOptions {
        node: ride_kernel::wasm::RequestNode::Auto,
        allow_draining: false,
        target: Some(target),
        timeout_ms: Some(10_000),
    };

    // 1. Unique interface provider resolves for bus request_typed and request_stream_typed.
    let rpc_bytes = peer
        .bus()
        .request_typed(
            caller.clone(),
            Some("local".to_string()),
            "ghcr.io/ride/ifaces/greeter#rpc",
            serde_json::to_vec(&json!({ "n": 7 })).unwrap(),
            opts(iface_target.clone()),
            false,
        )
        .await
        .expect("bus request over interface:<url>");
    let rpc_reply: serde_json::Value = serde_json::from_slice(&rpc_bytes).unwrap();
    assert_eq!(rpc_reply["identity"], "greeter-1");
    assert_eq!(rpc_reply["request"]["n"], 7);

    let (responder, mut stream) = peer
        .bus()
        .request_stream_typed(
            caller.clone(),
            Some("local".to_string()),
            "local/greeter-one#updates",
            Vec::new(),
            opts(iface_target.clone()),
            false,
        )
        .await
        .expect("stream over interface:<url>");
    assert_eq!(responder.as_str(), "local/greeter-one");
    let chunk = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        futures::StreamExt::next(&mut stream),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    let ev: serde_json::Value = serde_json::from_slice(&chunk).unwrap();
    assert_eq!(ev["identity"], "greeter-1");
    drop(stream);

    // 2. Unprovided interface returns 404.
    let missing_err = peer
        .bus()
        .request_typed(
            caller.clone(),
            Some("local".to_string()),
            "ghcr.io/ride/ifaces/missing#rpc",
            serde_json::to_vec(&json!({})).unwrap(),
            opts(ride_kernel::ModuleKey::new(
                "interface:ghcr.io/ride/ifaces/missing",
            )),
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(missing_err.code(), "not_found", "{missing_err:?}");

    // 3. Second provider makes interface:<url> ambiguous -> returns 400 Invalid.
    let sandbox2 = central_paths.module_sandbox("local/greeter-two");
    server
        .orchestrator()
        .mount_and_start(prepare_greeter_module(
            "local/greeter-two",
            "ghcr.io/ride/ifaces/greeter@0.2.0",
            &sandbox2,
            "greeter-2",
        ))
        .await
        .expect("mount greeter-two");
    let ambig_err = peer
        .bus()
        .request_typed(
            caller,
            Some("local".to_string()),
            "ghcr.io/ride/ifaces/greeter#rpc",
            serde_json::to_vec(&json!({})).unwrap(),
            opts(iface_target),
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(ambig_err.code(), "invalid_request", "{ambig_err:?}");
    let msg = ambig_err.to_string();
    assert!(
        msg.contains("local/greeter-one") && msg.contains("local/greeter-two"),
        "{msg}"
    );
}
