//! The production load path: a client that boots from bundles installed on
//! disk (no development override directory) must still receive its credential,
//! remote URL and takeover flag. The development tests all hit the override
//! path, so this one explicitly seeds a disk bundle and boots with
//! `engine_dir = None`, then proves the guest could open its session.

use std::sync::Arc;

use ride_kernel::RidePaths;
use ride_kernel::auth::ClientCredential;
use ride_kernel::host::boot_client_orchestrator;
use ride_std_types::std_bindings::{
    ClientInit, InitMode, SessionAction, SessionContext, SessionOutput,
};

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

    // The guest's session init needs the credential to admit the connection.
    // If prepare_bundle dropped it, this call fails — which is exactly the
    // production bug this test guards against.
    let session = bus
        .slice_call::<_, SessionContext>(
            ride_std_core::channels::CLIENT_SESSION,
            &SessionContext {
                state: Vec::new(),
                action: SessionAction::Init(ClientInit {
                    mode: InitMode::Token,
                    url: Some("http://127.0.0.1:17433".into()),
                }),
                output: None,
            },
        )
        .await
        .expect("the disk-loaded client opens its session with the credential");
    assert!(matches!(
        session.output,
        Some(SessionOutput::Initialized(_))
    ));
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
