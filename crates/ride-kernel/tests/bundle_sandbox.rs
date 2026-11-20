//! A bundle's `bundle.json` names one shared sandbox and the only dangerous
//! host permissions its modules may use.

use std::path::Path;

use ride_kernel::{
    BundleManifest, DangerousPermission, ModuleTarget, Orchestrator, RidePaths, WasmRuntime,
};

/// The manifest below is deliberately minimal: it names only the interfaces
/// these tests need to be valid WIT, and does not track the real
/// `crates/ride-std/bundle.json` (no `listens`, no network listener). Nothing
/// here exercises the network, so a drift from that file is not a defect.
fn write_bundle(dir: &Path, name: &str, permissions: &str, modules: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).unwrap();
    let modules: Vec<String> = modules
        .iter()
        .map(|(module, accepts)| {
            format!(
                r#"{{"name":"{module}","target":"kernel","wasm":"ride_std_workspace.wasm","phase":"core","emits":["ride:kernel/sys@0.1.0","ride:kernel/process@0.1.0","ride:kernel/ride-network-host@0.1.0","ride:std/turn-prepare@0.1.0","ride:std/provider-request@0.1.0","ride:std/tool-catalog@0.1.0","ride:std/tool-execute@0.1.0","ride:std/prompt-ingest@0.1.0","ride:std/slash@0.1.0","ride:std/chat@0.1.0","ride:std/agents@0.1.0"],"accepts":{accepts}}}"#
            )
        })
        .collect();
    let manifest = format!(
        r#"{{
  "name": "{name}",
  "version": "0.1.0",
  "protocol": "0.1.0",
  "permissions": {{ "dangerous": [{permissions}] }},
  "modules": [{}]
}}"#,
        modules.join(",")
    );
    std::fs::write(dir.join("bundle.json"), manifest).unwrap();
    let wasm_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/wasm32-wasip2/release/ride_std_workspace.wasm");
    let wasm =
        std::fs::read(&wasm_path).unwrap_or_else(|err| panic!("{}: {err}", wasm_path.display()));
    std::fs::write(dir.join("ride_std_workspace.wasm"), wasm).unwrap();
}

#[tokio::test]
async fn bundle_manifest_shares_one_sandbox_and_grants_only_declared_permissions() {
    let home = tempfile::tempdir().unwrap();
    let paths = RidePaths::new(home.path());
    let dir_a = home.path().join("bundles/sandbox-a");
    let dir_b = home.path().join("bundles/sandbox-b");
    write_bundle(
        &dir_a,
        "sandbox-a",
        "",
        &[
            ("alpha", r#"["ride:std/workspace-open@0.1.0"]"#),
            // One core per iface+func: beta answers a different slice.
            ("beta", r#"["ride:std/prompt-ingest@0.1.0"]"#),
        ],
    );
    write_bundle(
        &dir_b,
        "sandbox-b",
        r#""host_fs", "host_exec", "host_env", "host_net""#,
        &[("gamma", r#"["ride:std/workspace-open@0.1.0"]"#)],
    );

    let runtime = WasmRuntime::new().expect("wasmtime 50 runtime initializes");

    let sandbox_a = paths.bundle_sandbox("sandbox-a");
    let bundle_a = runtime
        .load_bundle_dir_for(ModuleTarget::Kernel, &dir_a, &sandbox_a)
        .await
        .expect("bundle a loads");
    assert_eq!(bundle_a.context().sandbox_dir, sandbox_a);
    assert!(bundle_a.context().permissions.dangerous.is_empty());
    let orchestrator_a = Orchestrator::new().with_bundle(bundle_a);
    let bus_a = orchestrator_a.bus();
    for module in ["alpha", "beta"] {
        assert!(!bus_a.caller_has_permission(module, DangerousPermission::HostFs));
        assert!(!bus_a.caller_has_permission(module, DangerousPermission::HostExec));
        assert!(!bus_a.caller_has_permission(module, DangerousPermission::HostEnv));
        assert!(!bus_a.caller_has_permission(module, DangerousPermission::HostNet));
    }

    // The two sibling modules name the same directory: what one writes, the
    // other's `/bundle` sees.
    std::fs::create_dir_all(&sandbox_a).unwrap();
    std::fs::write(sandbox_a.join("shared.txt"), b"shared").unwrap();
    assert!(sandbox_a.join("shared.txt").is_file());
    assert!(
        !paths
            .bundle_sandbox("sandbox-b")
            .join("shared.txt")
            .exists()
    );

    let sandbox_b = paths.bundle_sandbox("sandbox-b");
    let bundle_b = runtime
        .load_bundle_dir_for(ModuleTarget::Kernel, &dir_b, &sandbox_b)
        .await
        .expect("bundle b loads");
    assert_eq!(bundle_b.context().sandbox_dir, sandbox_b);
    let orchestrator_b = Orchestrator::new().with_bundle(bundle_b);
    let bus_b = orchestrator_b.bus();
    assert!(bus_b.caller_has_permission("gamma", DangerousPermission::HostFs));
    assert!(bus_b.caller_has_permission("gamma", DangerousPermission::HostExec));
    assert!(bus_b.caller_has_permission("gamma", DangerousPermission::HostEnv));
    assert!(bus_b.caller_has_permission("gamma", DangerousPermission::HostNet));
}

#[test]
fn a_manifest_with_another_protocol_is_refused() {
    let manifest = BundleManifest::parse(
        r#"{"name":"old","version":"0.0.1","protocol":"9.9.9","modules":[]}"#,
    );
    assert!(manifest.is_err());
}
