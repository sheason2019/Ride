//! Milestone M1 integration tests for CNCF Wasm OCI metadata extraction,
//! zero-WASM Meta-Packages, and `interface:<url>` dynamic target routing.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use ride_kernel::bundle::{
    ModuleLoader, OCI_INDEX_MEDIA_TYPE, WasmOciConfig, pack_module_dir_to_oci_tar,
};
use ride_kernel::module_channel::{
    MODULE_HTTP_CHANNEL, MODULE_RPC_CHANNEL, MODULE_STREAM_CHANNEL, ModuleAddress,
    ScopedHttpRequest,
};
use ride_kernel::wasm::{
    BundleContext, BundlePermissions, ListenRole, ModuleManifest, PROTOCOL_VERSION, WasmModule,
    WasmRuntime,
};
use ride_kernel::{KernelConfig, KernelRuntime, NodeRole, Orchestrator, RidePaths};
use serde_json::{Value, json};

fn hello_fixture_wasm() -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-bundle");
    let artifact = dir.join("target/wasm32-wasip2/release/hello_bundle.wasm");
    std::fs::read(&artifact).expect("hello_bundle.wasm is built")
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
            "wasm": "hello.wasm",
            "emits": ["local/hello-bundle#proof"],
            "listens": [{ "channel": "local/hello-bundle#proof", "role": "default" }]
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
    assert_eq!(cfg.os, "wasip2");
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
    let loader = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
        WasmRuntime::new().unwrap(),
        paths,
        NodeRole::Center,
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
    let manifest = ModuleManifest::new(id)
        .with_provides(provides)
        .with_emit("local/hello-bundle#proof")
        .with_emit("ride:kernel/bus@0.4.0")
        .with_emit(MODULE_STREAM_CHANNEL)
        .with_listen(MODULE_HTTP_CHANNEL, ListenRole::Default)
        .with_listen(MODULE_RPC_CHANNEL, ListenRole::Default)
        .with_listen("#updates", ListenRole::Default)
        .with_listen("local/hello-bundle#proof", ListenRole::Default);
    let ctx = BundleContext::new(id, sandbox.to_path_buf(), BundlePermissions::default());
    Arc::new(
        runtime
            .prepare_module(manifest, ctx, hello_fixture_wasm())
            .expect("prepare greeter"),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn interface_target_routing_resolves_unique_provider_and_rejects_missing_or_ambiguous() {
    let daemon_home = tempfile::tempdir().unwrap();
    let client_home = tempfile::tempdir().unwrap();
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
                "ext_http:interface:ghcr.io/ride/ifaces/greeter",
                "module_rpc:interface:ghcr.io/ride/ifaces/greeter",
                "module_stream:interface:ghcr.io/ride/ifaces/greeter",
                "module_rpc:interface:ghcr.io/ride/ifaces/missing"
            ]
        })
        .to_string(),
    )
    .unwrap();

    let daemon_paths = RidePaths::new(daemon_home.path());
    let client_paths = RidePaths::new(client_home.path());
    ride_kernel::bundle::seed_bundle_from_dir(&daemon_paths, caller_src.path())
        .expect("seed caller");

    let server = KernelRuntime::start(
        KernelConfig::center(daemon_home.path()).with_bind(SocketAddr::from(([127, 0, 0, 1], 0))),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).unwrap();

    let sandbox1 = daemon_paths.module_sandbox("local/greeter-one");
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
            .with_paths(client_paths),
    )
    .await
    .expect("peer starts");
    peer.sync_bundles().await.expect("sync");

    let caller = ModuleAddress::new("local/caller");
    let iface_target = ModuleAddress::new("interface:ghcr.io/ride/ifaces/greeter");

    // 1. Unique interface provider resolves for ext_http, module_rpc, and subscribe_module_stream.
    let http_reply = peer
        .ext_http(
            &caller,
            &iface_target,
            ScopedHttpRequest {
                method: "GET".into(),
                path: "/hi".into(),
                query: Vec::new(),
                headers: Vec::new(),
                body: Vec::new(),
            },
        )
        .await
        .expect("ext_http over interface:<url>");
    let body: Value = serde_json::from_slice(&http_reply.body).unwrap();
    assert_eq!(body["identity"], "greeter-1");

    let rpc_reply = peer
        .module_rpc(
            &caller,
            &iface_target,
            MODULE_RPC_CHANNEL,
            json!({ "n": 7 }),
        )
        .await
        .expect("module_rpc over interface:<url>");
    assert_eq!(rpc_reply["identity"], "greeter-1");
    assert_eq!(rpc_reply["request"]["n"], 7);

    let mut sub = peer
        .subscribe_module_stream(&caller, &iface_target, "local/greeter-one#updates", None)
        .await
        .expect("stream over interface:<url>");
    let ev = tokio::time::timeout(std::time::Duration::from_secs(3), sub.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev.id, "local/greeter-one");
    assert_eq!(ev.payload["identity"], "greeter-1");
    sub.unsubscribe().await;

    // 2. Unprovided interface returns 404.
    let missing_err = peer
        .module_rpc(
            &caller,
            &ModuleAddress::new("interface:ghcr.io/ride/ifaces/missing"),
            MODULE_RPC_CHANNEL,
            json!({}),
        )
        .await
        .unwrap_err();
    assert_eq!(missing_err.status(), Some(404), "{missing_err:?}");

    // 3. Second provider makes interface:<url> ambiguous -> returns 400 Invalid.
    let sandbox2 = daemon_paths.module_sandbox("local/greeter-two");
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
        .module_rpc(&caller, &iface_target, MODULE_RPC_CHANNEL, json!({}))
        .await
        .unwrap_err();
    assert_eq!(ambig_err.status(), Some(400), "{ambig_err:?}");
    let msg = ambig_err.to_string();
    assert!(
        msg.contains("local/greeter-one") && msg.contains("local/greeter-two"),
        "{msg}"
    );
}
