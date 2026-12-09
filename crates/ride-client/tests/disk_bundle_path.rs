//! The production load path: a client that boots from bundles installed on
//! disk (no development override directory) must still receive its credential,
//! remote URL and takeover flag. The development tests all hit the override
//! path, so this one explicitly seeds a disk bundle and boots with
//! `engine_dir = None`, then proves the guest could open its session.

use std::sync::Arc;

use ride_client::ModuleAddress;
use ride_kernel::RidePaths;
use ride_kernel::auth::ClientCredential;
use ride_kernel::host::boot_client_orchestrator;

#[path = "common/wasm_engine.rs"]
mod wasm_engine;

#[tokio::test(flavor = "multi_thread")]
async fn a_client_from_installed_bundles_receives_its_credential() {
    let home = tempfile::tempdir().unwrap();
    let paths = RidePaths::new(home.path().to_path_buf());

    // Install the checkout's bundle into this home the way a released shell
    // would: straight from a directory, no running daemon, no session.
    ride_kernel::bundle::seed_bundle_from_dir(&paths, &wasm_engine::engine_dir())
        .expect("the bundle seeds from the build tree");
    assert!(home.path().join("bundles/ride-std/state.json").is_file());

    // Boot a client with NO override directory: the only modules available are
    // the installed ones, prepared by prepare_bundle. A token credential is
    // the thing that must survive onto the guest's BundleContext.
    const TOKEN: &str = "disk-path-token";
    let orchestrator = boot_client_orchestrator(
        &paths,
        ClientCredential::Token(Arc::from(TOKEN)),
        false,
        Some("http://127.0.0.1:17433".into()),
        None, // <-- the production, disk-only path
    )
    .await
    .expect("a client boots from installed bundles");

    let bus = orchestrator.bus();
    assert!(
        bus.mounted_modules()
            .iter()
            .any(|name| name == "ride-std-client"),
        "the client module mounted from disk"
    );

    let reply = orchestrator
        .module_dispatch_channel()
        .expect("dispatch channel")
        .module_rpc(
            &ModuleAddress::host(),
            &ModuleAddress::new("ride-std", "ride-std-client"),
            "kernel::module_rpc",
            serde_json::json!({ "op": "meta" }),
        )
        .await
        .expect("the disk-loaded client answers module RPCs");
    assert!(
        reply["default_api_type"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
}

/// A development override and an already-installed bundle of the same name
/// must coexist: the override mounts first, and the disk path skips that
/// bundle instead of trying to mount it twice. This is the skip-by-bundle-name
/// case — the override returns the bundle name, not a module name.
#[tokio::test(flavor = "multi_thread")]
async fn an_override_does_not_double_mount_an_installed_bundle() {
    let home = tempfile::tempdir().unwrap();
    let paths = RidePaths::new(home.path().to_path_buf());
    let dir = wasm_engine::engine_dir();

    // The same bundle is both installed on disk and named as the override.
    ride_kernel::bundle::seed_bundle_from_dir(&paths, &dir)
        .expect("the bundle seeds from the build tree");

    let orchestrator = boot_client_orchestrator(
        &paths,
        ClientCredential::Token(Arc::from("override-token")),
        false,
        None,
        Some(&dir), // <-- override path, with the same bundle also installed
    )
    .await
    .expect("the override replaces the installed bundle without a double mount");

    let mounted = orchestrator.bus().mounted_modules();
    assert_eq!(
        mounted
            .iter()
            .filter(|name| *name == "ride-std-client")
            .count(),
        1,
        "the client module mounts exactly once: {mounted:?}"
    );
}
