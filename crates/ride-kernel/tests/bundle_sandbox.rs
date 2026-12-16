//! A bundle's `bundle.json` names one shared sandbox and the only dangerous
//! host permissions its modules may use.

use std::path::Path;

use ride_kernel::{
    BundleContext, BundleManifest, BusModule, DangerousPermission, NodeRole, Orchestrator,
    RidePaths, WasmRuntime,
};

/// The manifest below is deliberately minimal: it names only the interfaces
/// these tests need to be valid WIT, and does not track the real
/// `crates/ride-std/bundle.json` (no `listens`, no network listener). Nothing
/// here exercises the network, so a drift from that file is not a defect.
fn write_bundle(dir: &Path, name: &str, permissions: &str, modules: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).unwrap();
    let modules: Vec<String> = modules
        .iter()
        .map(|(module, listens)| {
            format!(
                r#"{{"name":"{module}","wasm":"ride_std_workspace.wasm","permissions":{{"dangerous":[{permissions}]}},"emits":["ride:kernel/sys@0.3.0","ride:kernel/process@0.3.0","ride:kernel/bus@0.3.0","ride:std/turn-prepare@0.2.0","ride:std/provider-request@0.2.0","ride:std/tool-catalog@0.2.0","ride:std/tool-execute@0.2.0","ride:std/prompt-ingest@0.2.0","ride:std/slash@0.2.0","ride:std/chat@0.2.0","ride:std/agents@0.2.0"],"listens":{listens}}}"#
            )
        })
        .collect();
    let manifest = format!(
        r#"{{
  "name": "{name}",
  "version": "0.2.0",
  "protocol": "0.3.0",
  "modules": [{}]
}}"#,
        modules.join(",")
    );
    std::fs::write(dir.join("bundle.json"), manifest).unwrap();
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("target")
        });
    let wasm_path = target_dir.join("wasm32-wasip2/release/ride_std_workspace.wasm");
    let wasm =
        std::fs::read(&wasm_path).unwrap_or_else(|err| panic!("{}: {err}", wasm_path.display()));
    std::fs::write(dir.join("ride_std_workspace.wasm"), wasm).unwrap();
}

/// The modules a bundle on disk declares for `target`, each prepared against
/// the one context the bundle's manifest names.
///
/// This is the two steps an install takes — parse the declaration, compile
/// each module its manifest points at — with the sandbox handed in by the
/// caller instead of derived, so the test can say which directory it expects.
fn load_bundle(
    runtime: &WasmRuntime,
    dir: &Path,
    sandbox_dir: &Path,
) -> Vec<(String, BundleContext, ride_kernel::WasmModule)> {
    let raw = std::fs::read_to_string(dir.join("bundle.json")).expect("bundle.json reads");
    let manifest = BundleManifest::parse(&raw).expect("the bundle parses");
    manifest
        .modules
        .iter()
        .map(|module| {
            let context = BundleContext::new(
                manifest.name.clone(),
                sandbox_dir.to_path_buf(),
                module.permissions.clone(),
            );
            let wasm = module
                .wasm
                .as_deref()
                .expect("the module names a wasm file");
            let bytes = std::fs::read(dir.join(wasm)).expect("the module's wasm reads");
            let prepared = runtime
                .prepare_module(module.clone(), context.clone(), &bytes)
                .expect("the module prepares");
            (module.name.clone(), context, prepared)
        })
        .collect()
}

fn mount(prepared: Vec<(String, BundleContext, ride_kernel::WasmModule)>) -> Orchestrator {
    let orchestrator = Orchestrator::new();
    for (_, _, module) in prepared {
        orchestrator.mount_module(std::sync::Arc::new(module));
    }
    orchestrator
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
            (
                "alpha",
                r#"[{"channel":"ride-std::workspace::open","role":"default"}]"#,
            ),
            // One core per iface+func: beta answers a different slice.
            (
                "beta",
                r#"[{"channel":"ride-std::ext::prompt-ingest","role":"aspect"}]"#,
            ),
        ],
    );
    write_bundle(
        &dir_b,
        "sandbox-b",
        r#""host_fs", "host_exec", "host_env", "host_net""#,
        &[(
            "gamma",
            r#"[{"channel":"ride-std::workspace::open","role":"default"}]"#,
        )],
    );

    let runtime = WasmRuntime::new().expect("wasmtime 50 runtime initializes");

    // Bundle a declares nothing dangerous, so neither of its modules may use
    // one — the declaration is the whole grant, not a hint.
    let sandbox_a = paths.bundle_sandbox("sandbox-a");
    let modules_a = load_bundle(&runtime, &dir_a, &sandbox_a);
    assert_eq!(modules_a.len(), 2);
    for (name, context, module) in &modules_a {
        assert_eq!(context.sandbox_dir, sandbox_a);
        assert!(context.permissions.dangerous.is_empty());
        assert!(
            module.permissions().dangerous.is_empty(),
            "module `{name}` was granted a permission its module never declared"
        );
        for permission in [
            DangerousPermission::HostFs,
            DangerousPermission::HostExec,
            DangerousPermission::HostEnv,
            DangerousPermission::HostNet,
        ] {
            assert!(
                !module.permissions().allows(permission),
                "module `{name}` may use {permission:?} its module never declared"
            );
        }
    }
    let _orchestrator_a = mount(modules_a);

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

    // Bundle b declares all four, so its one module may use all four — and a
    // sibling bundle's sandbox is still not its own.
    let sandbox_b = paths.bundle_sandbox("sandbox-b");
    let modules_b = load_bundle(&runtime, &dir_b, &sandbox_b);
    assert_eq!(modules_b.len(), 1);
    let (name, context_b, module) = &modules_b[0];
    assert_eq!(context_b.sandbox_dir, sandbox_b);
    assert_eq!(context_b.permissions.dangerous.len(), 4);
    assert_eq!(name, "gamma");
    for permission in [
        DangerousPermission::HostFs,
        DangerousPermission::HostExec,
        DangerousPermission::HostEnv,
        DangerousPermission::HostNet,
    ] {
        assert!(
            module.permissions().allows(permission),
            "module `{name}` declares {permission:?} but does not carry it"
        );
    }
    let _orchestrator_b = mount(modules_b);
    assert!(
        !sandbox_b.join("shared.txt").exists(),
        "bundle b's sandbox saw what bundle a wrote"
    );
}

#[test]
fn a_manifest_with_another_protocol_is_refused() {
    let manifest = BundleManifest::parse(
        r#"{"name":"old","version":"0.0.1","protocol":"9.9.9","modules":[]}"#,
    );
    assert!(manifest.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn same_bundle_modules_have_isolated_sandboxes_and_collision_free_names() {
    let home = tempfile::tempdir().unwrap();
    let paths = RidePaths::new(home.path());
    let runtime = WasmRuntime::new().expect("wasmtime runtime");
    let loader = ride_kernel::bundle::LoaderContext::new(runtime, paths.clone(), NodeRole::Center);

    let ctx_alpha = loader.bundle_context("a.b", "alpha", None, &[]);
    let ctx_beta = loader.bundle_context("a.b", "beta", None, &[]);
    let ctx_underscore = loader.bundle_context("a_b", "alpha", None, &[]);

    assert_ne!(ctx_alpha.sandbox_dir, ctx_beta.sandbox_dir);
    assert_ne!(ctx_alpha.sandbox_dir, ctx_underscore.sandbox_dir);
    assert_eq!(ctx_alpha.module_name, "alpha");
    assert_eq!(ctx_beta.module_name, "beta");

    std::fs::create_dir_all(&ctx_alpha.sandbox_dir).unwrap();
    std::fs::create_dir_all(&ctx_beta.sandbox_dir).unwrap();
    std::fs::write(ctx_alpha.sandbox_dir.join("secret.txt"), b"alpha-only").unwrap();
    assert!(!ctx_beta.sandbox_dir.join("secret.txt").exists());
    assert!(!ctx_underscore.sandbox_dir.join("secret.txt").exists());
}
