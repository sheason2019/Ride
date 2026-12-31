//! A module's `module.json` declares its isolated sandbox and the only
//! permissions it may use.

use std::path::Path;

use ride_kernel::{
    BusModule, ModuleContext, ModuleManifest, NodeRole, Orchestrator, PermissionDecision,
    PermissionGrants, RidePaths, VIRTUAL_CLIPBOARD_READ, VIRTUAL_HOST_EXEC, VIRTUAL_HOST_FS,
    WasmRuntime, lookup_grant, wasm::PROTOCOL_VERSION,
};

fn hello_fixture_wasm() -> Vec<u8> {
    static WASM: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    WASM.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-module");
        let artifact = dir.join("target/wasm32-wasip3/release/hello_module.wasm");
        if !artifact.is_file() {
            let status = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip3"])
                .status()
                .expect("cargo runs for hello-module");
            assert!(status.success(), "hello-module failed to build");
        }
        std::fs::read(&artifact).unwrap_or_else(|err| panic!("{}: {err}", artifact.display()))
    })
    .clone()
}

fn write_module(dir: &Path, id: &str, virtual_channels: &[&str]) {
    std::fs::create_dir_all(dir).unwrap();
    let mut ch_map = serde_json::Map::new();
    let mut op_map = serde_json::Map::new();
    for (i, &ch) in virtual_channels.iter().enumerate() {
        let key = format!("c{i}");
        ch_map.insert(key.clone(), serde_json::json!({ "address": ch }));
        op_map.insert(
            format!("o{i}"),
            serde_json::json!({
                "action": "send",
                "channel": { "$ref": format!("#/channels/{key}") },
                "x-mode": "virtual",
            }),
        );
    }
    let manifest = serde_json::json!({
        "id": id,
        "version": "0.4.0",
        "protocol": PROTOCOL_VERSION,
        "wasm": "hello_module.wasm",
        "asyncapi": {
            "asyncapi": "3.0.0",
            "info": { "title": id, "version": "0.4.0" },
            "channels": ch_map,
            "operations": op_map,
        }
    });
    std::fs::write(dir.join("module.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.join("hello_module.wasm"), hello_fixture_wasm()).unwrap();
}

fn load_module(
    runtime: &WasmRuntime,
    dir: &Path,
    sandbox_dir: &Path,
) -> (String, ModuleContext, ride_kernel::WasmModule) {
    let raw = std::fs::read_to_string(dir.join("module.json")).expect("module.json reads");
    let manifest = ModuleManifest::parse(&raw).expect("module.json parses");
    let grants: PermissionGrants = manifest
        .compiled_asyncapi()
        .map(|spec| {
            spec.external_access_operations()
                .into_iter()
                .map(|(op, _)| (op.pattern.clone(), PermissionDecision::Allow))
                .collect()
        })
        .unwrap_or_default();
    let context = ModuleContext::new(manifest.id.clone(), sandbox_dir.to_path_buf(), grants);
    let wasm = manifest.wasm.as_deref().expect("module names a wasm file");
    let bytes = std::fs::read(dir.join(wasm)).expect("module wasm reads");
    let prepared = runtime
        .prepare_module(manifest.clone(), context.clone(), &bytes)
        .expect("module prepares");
    (manifest.id.clone(), context, prepared)
}

#[tokio::test]
async fn module_manifest_isolates_sandbox_and_grants_only_declared_permissions() {
    let home = tempfile::tempdir().unwrap();
    let paths = RidePaths::new(home.path());
    let dir_a = home.path().join("src/sandbox-a");
    let dir_b = home.path().join("src/sandbox-b");
    write_module(&dir_a, "local/sandbox-a", &[]);
    write_module(
        &dir_b,
        "local/sandbox-b",
        &[VIRTUAL_HOST_FS, VIRTUAL_HOST_EXEC, VIRTUAL_CLIPBOARD_READ],
    );

    let runtime = WasmRuntime::new().expect("wasmtime runtime initializes");

    let sandbox_a = paths.module_sandbox("local/sandbox-a");
    let (id_a, context_a, module_a) = load_module(&runtime, &dir_a, &sandbox_a);
    assert_eq!(context_a.sandbox_dir, sandbox_a);
    assert!(context_a.grants.is_empty());
    assert!(module_a.grants().is_empty(), "{id_a}");
    for permission in [VIRTUAL_HOST_FS, VIRTUAL_HOST_EXEC, VIRTUAL_CLIPBOARD_READ] {
        assert_ne!(
            lookup_grant(&module_a.grants(), permission),
            Some(PermissionDecision::Allow),
            "{id_a}"
        );
    }
    let orch_a = Orchestrator::new();
    orch_a.mount_local(std::sync::Arc::new(module_a)).unwrap();

    std::fs::create_dir_all(&sandbox_a).unwrap();
    std::fs::write(sandbox_a.join("shared.txt"), b"shared").unwrap();
    assert!(sandbox_a.join("shared.txt").is_file());
    assert!(
        !paths
            .module_sandbox("local/sandbox-b")
            .join("shared.txt")
            .exists()
    );

    let sandbox_b = paths.module_sandbox("local/sandbox-b");
    let (id_b, context_b, module_b) = load_module(&runtime, &dir_b, &sandbox_b);
    assert_eq!(context_b.sandbox_dir, sandbox_b);
    assert_eq!(context_b.grants.len(), 3);
    assert_eq!(id_b, "local/sandbox-b");
    for permission in [VIRTUAL_HOST_FS, VIRTUAL_HOST_EXEC, VIRTUAL_CLIPBOARD_READ] {
        assert_eq!(
            lookup_grant(&module_b.grants(), permission),
            Some(PermissionDecision::Allow),
            "{id_b}"
        );
    }
    let orch_b = Orchestrator::new();
    orch_b.mount_local(std::sync::Arc::new(module_b)).unwrap();
    assert!(!sandbox_b.join("shared.txt").exists());
}

#[test]
fn a_manifest_with_another_protocol_is_refused() {
    let manifest = ModuleManifest::parse(
        r#"{"id":"local/old","version":"0.0.1","protocol":"9.9.9","wasm":"old.wasm"}"#,
    );
    assert!(manifest.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn same_namespace_modules_have_isolated_sandboxes_and_collision_free_names() {
    let home = tempfile::tempdir().unwrap();
    let paths = RidePaths::new(home.path());
    let runtime = WasmRuntime::new().expect("wasmtime runtime");
    let loader = ride_kernel::module::LoaderContext::new(runtime, paths, NodeRole::Central);

    let empty = PermissionGrants::new();
    let ctx_alpha = loader.module_context("local/a.b-alpha", None, &empty);
    let ctx_beta = loader.module_context("local/a.b-beta", None, &empty);
    let ctx_underscore = loader.module_context("local/a_b-alpha", None, &empty);

    assert_ne!(ctx_alpha.sandbox_dir, ctx_beta.sandbox_dir);
    assert_ne!(ctx_alpha.sandbox_dir, ctx_underscore.sandbox_dir);
    assert_eq!(ctx_alpha.module_id, "local/a.b-alpha");
    assert_eq!(ctx_beta.module_id, "local/a.b-beta");

    std::fs::create_dir_all(&ctx_alpha.sandbox_dir).unwrap();
    std::fs::create_dir_all(&ctx_beta.sandbox_dir).unwrap();
    std::fs::write(ctx_alpha.sandbox_dir.join("secret.txt"), b"alpha-only").unwrap();
    assert!(!ctx_beta.sandbox_dir.join("secret.txt").exists());
    assert!(!ctx_underscore.sandbox_dir.join("secret.txt").exists());
}
