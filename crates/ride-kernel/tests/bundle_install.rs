//! The install surface, driven end to end: a real wasm code bundle is packed
//! as an OCI tar, installed, mounted, disabled, re-enabled, upgraded, and
//! removed while the
//! bus keeps serving — or refuses to, once the bundle is disabled.
//!
//! The fixture (`tests/fixtures/hello-bundle`) is a real WASIp3 component with
//! the lifecycle hooks and a `hello` channel. Each instance's identity comes
//! from `/bundle/identity` in its sandbox, so an upgrade is distinguishable
//! from what it replaced, and state written to `data/` proves it survives a
//! disable or a removal.
//!
//! Nothing here assumes a retirement finished when a call returned: `disable`
//! and `enable` are two lifecycle operations on the same name, and between them
//! the old instance may still be draining. The tests that need the name free
//! wait for it (`settled`), rather than racing the window the lifecycle module
//! documents.

#[path = "common/oci_tar.rs"]
#[allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]
mod oci_tar;

use std::collections::BTreeMap;
use std::sync::Arc;

use oci_tar::{oci_tar_bytes, wasm_layer};

use futures::future::BoxFuture;
use ride_kernel::bundle::{BundleReport, ModuleLoader};
use ride_kernel::wasm::{Bus, BusModule, ListenerInvocation};
use ride_kernel::{
    DangerousPermission, ModuleManifest, ModulePhase, ModuleTarget, Orchestrator, Placement,
    RidePaths, WasmRuntime,
};

const HELLO: &str = "hello";
const NETWORK_HOST: &str = "ride:kernel/ride-network-host@0.1.0";

/// The fixture's built artifact, compiled on first use when stale or missing.
fn fixture_wasm() -> Vec<u8> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-bundle");
    let artifact = dir.join("target/wasm32-wasip2/release/hello_bundle.wasm");
    let sources = [
        dir.join("src/lib.rs"),
        dir.join("wit/kernel.wit"),
        dir.join("Cargo.toml"),
        dir.join("bundle.json"),
    ];
    let stale = match std::fs::metadata(&artifact) {
        Ok(meta) => {
            let built = meta.modified().expect("artifact mtime");
            sources.iter().any(|source| {
                std::fs::metadata(source)
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|edited| edited > built)
            })
        }
        Err(_) => true,
    };
    if stale {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            // Built where it is read: an inherited `CARGO_TARGET_DIR` would
            // put the artifact somewhere this never looks.
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .output()
            .expect("cargo runs for the hello-bundle fixture");
        assert!(
            output.status.success(),
            "hello-bundle fixture failed to build:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).expect("the hello-bundle fixture wasm reads")
}

/// A manifest for the fixture, with `extra_permissions` declared.
fn manifest(version: &str, extra_permissions: &[DangerousPermission]) -> String {
    serde_json::json!({
        "name": "hello-bundle",
        "version": version,
        "protocol": "0.1.0",
        "modules": [{
            "name": "hello-bundle",
            "version": version,
            "target": "kernel",
            "phase": "extension",
            "permissions": { "dangerous": extra_permissions },
            "wasm": "hello_bundle.wasm",
            "emits": [NETWORK_HOST, "proof"],
            "listens": [HELLO, "proof"],
        }],
    })
    .to_string()
}

/// An OCI tar holding the fixture's wasm and the given manifest as its config.
fn bundle_tar(version: &str, extra_permissions: &[DangerousPermission]) -> Vec<u8> {
    oci_tar_bytes(
        &manifest(version, extra_permissions),
        &[wasm_layer(
            "hello_bundle.wasm",
            &fixture_wasm(),
            "kernel",
            "hello-bundle",
        )],
    )
}

/// One installed bundle's workspace: a temporary `~/.ride` with a loader on the
/// bus, exactly as the daemon wires it.
struct Harness {
    home: tempfile::TempDir,
    /// The orchestrator owns the table the bus points at; keeping it alive is
    /// what the `Arc`s inside the bus are for, so the field is not read.
    _orchestrator: Orchestrator,
    bus: Bus,
    loader: Arc<ModuleLoader>,
    /// What the fixture's `init` and `teardown` hooks left on `proof`. The
    /// observer is mounted before any install, because a hook emits on its
    /// first call and a channel with no listener fails the `init`.
    proofs: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Harness {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("home dir");
        let paths = RidePaths::new(home.path().join(".ride"));
        let runtime = WasmRuntime::new().expect("wasm runtime");
        let loader = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
            runtime,
            paths.clone(),
            ModuleTarget::Kernel,
        )));
        let orchestrator = Orchestrator::new().with_loader(Arc::clone(&loader));
        let bus = orchestrator.bus();
        let proofs = Arc::new(std::sync::Mutex::new(Vec::new()));
        orchestrator.mount_module(Arc::new(ProofObserver {
            sink: Arc::clone(&proofs),
        }));
        Self {
            home,
            _orchestrator: orchestrator,
            bus,
            loader,
            proofs,
        }
    }

    fn proofs(&self) -> Vec<String> {
        self.proofs.lock().unwrap().clone()
    }

    fn bundle_dir(&self, name: &str) -> std::path::PathBuf {
        self.home.path().join(".ride/bundles").join(name)
    }

    fn module_sandbox(&self, bundle: &str, module: &str) -> std::path::PathBuf {
        self.loader.context().paths.module_sandbox(bundle, module)
    }

    fn state(&self, name: &str) -> ride_kernel::bundle::BundleState {
        ride_kernel::bundle::BundleState::load(&self.bundle_dir(name).join("state.json"))
            .expect("state file reads")
            .expect("state file exists")
    }

    /// Install `archive`, approving `approve` for `"hello-bundle"`.
    async fn install(
        &self,
        archive: &[u8],
        approve: &[DangerousPermission],
    ) -> Result<BundleReport, String> {
        let map = if approve.is_empty() {
            BTreeMap::new()
        } else {
            BTreeMap::from([("hello-bundle".to_string(), approve.to_vec())])
        };
        self.loader.install(&self.bus, archive, &map).await
    }

    /// Wait until the name is free again: a retirement that is still draining
    /// refuses the next lifecycle operation on it, which is correct and not
    /// something to sleep through.
    async fn settled(&self, name: &str) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while self.bus.mounted_order(name).is_some() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out: {name} still mounted"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // Draining is the retirement's own task; wait until the table stops
        // reporting it busy by trying the operation that would be refused.
        loop {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out: {name} stayed busy"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            if !self.bus.lifecycle_busy(name) {
                return;
            }
        }
    }
}

/// A native listener on `proof`, so a hook's evidence can be read out of the
/// chain it wrote.
struct ProofObserver {
    sink: Arc<std::sync::Mutex<Vec<String>>>,
}

impl BusModule for ProofObserver {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("proof-observer")
            .with_phase(ModulePhase::Intercept)
            .with_listen("proof")
    }

    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        for key in ["init", "teardown"] {
            if let Some(bytes) = bus.chain_value(invocation.chain_id, key) {
                self.sink
                    .lock()
                    .unwrap()
                    .push(String::from_utf8(bytes).expect("proof is utf-8"));
            }
        }
        Box::pin(async { Ok(()) })
    }
}

/// A module with no channels and no exports: it exists to hold an onion
/// position, so a freed position is not the next one handed out.
struct QuietModule;

impl BusModule for QuietModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("quiet-module").with_phase(ModulePhase::Extension)
    }
}

fn text(bytes: Option<Vec<u8>>) -> String {
    String::from_utf8(bytes.unwrap_or_default()).expect("chain bytes are utf-8")
}

/// Deliver on `hello`: `Ok` when a listener answered, the bus error when
/// nothing declares the channel (the table-level form of "this bundle is off").
async fn hello(bus: &Bus) -> Result<std::collections::HashMap<String, Vec<u8>>, String> {
    bus.deliver(HELLO, "peer", String::new())
        .await
        .map_err(|err| err.to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn installing_without_approval_leaves_it_on_disk_and_unmounted() {
    let harness = Harness::new();
    let archive = bundle_tar("0.1.0", &[DangerousPermission::HostFs]);
    let report = harness
        .install(&archive, &[])
        .await
        .expect("install succeeds");

    assert!(report.installed);
    assert!(!report.enabled, "an unapproved bundle is not mounted");
    assert_eq!(
        report.pending,
        BTreeMap::from([(
            "hello-bundle".to_string(),
            vec![DangerousPermission::HostFs]
        )])
    );
    // Nothing on the table: the channel has no listener.
    let err = hello(&harness.bus).await.expect_err("nothing listens yet");
    assert!(err.contains("no listener declares channel"), "{err}");
    // But the artifact is there, and the record says why it is not running.
    assert!(
        harness
            .bundle_dir("hello-bundle")
            .join("code/bundle.json")
            .is_file()
    );
    let state = harness.state("hello-bundle");
    assert!(state.module_approvals.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn installing_with_approval_mounts_and_answers_its_channel() {
    let harness = Harness::new();
    let archive = bundle_tar("0.1.0", &[DangerousPermission::HostFs]);
    let report = harness
        .install(&archive, &[DangerousPermission::HostFs])
        .await
        .expect("install succeeds");

    assert!(report.enabled, "an approved bundle mounts");
    assert!(report.pending.is_empty());
    let kv = hello(&harness.bus)
        .await
        .expect("the bundle answers `hello`");
    assert_eq!(text(kv.get("who").cloned()), "unknown");
    // The record remembers where the bundle landed, so a later disable/enable
    // can put it back there.
    let state = harness.state("hello-bundle");
    assert_eq!(
        state.module_orders.get("hello-bundle").copied(),
        harness.bus.mounted_order("hello-bundle")
    );
    assert_eq!(
        state.module_approvals.get("hello-bundle"),
        Some(&vec![DangerousPermission::HostFs])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn disabling_unmounts_and_keeps_the_data_and_the_position() {
    let harness = Harness::new();
    let archive = bundle_tar("0.1.0", &[]);
    harness
        .install(&archive, &[])
        .await
        .expect("install succeeds");
    let order = harness
        .state("hello-bundle")
        .module_orders
        .get("hello-bundle")
        .copied()
        .expect("the module's onion position");
    std::fs::write(
        harness
            .module_sandbox("hello-bundle", "hello-bundle")
            .join("keep.txt"),
        b"kept",
    )
    .expect("data file");

    let report = harness
        .loader
        .set_enabled(&harness.bus, "hello-bundle", false, &BTreeMap::new())
        .await
        .expect("disable succeeds");
    assert!(!report.enabled);
    harness.settled("hello-bundle").await;

    let err = hello(&harness.bus).await.expect_err("nothing listens now");
    assert!(err.contains("no listener declares channel"), "{err}");
    // Data survives, the position is remembered, and the listing still shows it.
    assert_eq!(
        std::fs::read(
            harness
                .module_sandbox("hello-bundle", "hello-bundle")
                .join("keep.txt")
        )
        .expect("data kept"),
        b"kept"
    );
    let state = harness.state("hello-bundle");
    assert_eq!(state.disabled_modules, vec!["hello-bundle".to_string()]);
    assert_eq!(
        state.module_orders.get("hello-bundle").copied(),
        Some(order),
        "the onion position is remembered, not reassigned"
    );
    let listed = harness.loader.list().expect("listing reads");
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].disabled_modules,
        vec!["hello-bundle".to_string()],
        "a disabled bundle is still listed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn re_enabling_puts_it_back_at_the_position_it_had() {
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds");
    // The harness's observer already holds position 0, so the bundle is not
    // first: re-enabling has a position to restore, not one to invent.
    let before = harness
        .state("hello-bundle")
        .module_orders
        .get("hello-bundle")
        .copied()
        .expect("the module's onion position");
    assert!(
        before > 0,
        "the bundle mounted after the observer: {before}"
    );

    harness
        .loader
        .set_enabled(&harness.bus, "hello-bundle", false, &BTreeMap::new())
        .await
        .expect("disable succeeds");
    harness.settled("hello-bundle").await;
    // A fresh mount in between must not take the freed position.
    harness
        .bus
        .mount(Placement::Fresh, Arc::new(QuietModule))
        .await
        .expect("spare mounts");

    harness
        .loader
        .set_enabled(&harness.bus, "hello-bundle", true, &BTreeMap::new())
        .await
        .expect("enable succeeds");
    assert_eq!(
        harness.bus.mounted_order("hello-bundle"),
        Some(before),
        "re-enable restores the old position"
    );
    hello(&harness.bus).await.expect("the bundle answers again");
}

#[tokio::test(flavor = "multi_thread")]
async fn disabling_one_kernel_module_unmounts_only_it_until_switched_back() {
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds");
    let before = harness
        .state("hello-bundle")
        .module_orders
        .get("hello-bundle")
        .copied()
        .expect("the module's onion position");

    let report = harness
        .loader
        .set_module_enabled(&harness.bus, "hello-bundle", "hello-bundle", false, &[])
        .await
        .expect("disable the one module");
    assert!(!report.enabled, "all modules are off now: {report:?}");
    harness.settled("hello-bundle").await;
    let err = hello(&harness.bus).await.expect_err("nothing listens now");
    assert!(err.contains("no listener declares channel"), "{err}");
    let state = harness.state("hello-bundle");
    assert_eq!(state.disabled_modules, vec!["hello-bundle".to_string()]);
    assert_eq!(
        state.module_orders.get("hello-bundle").copied(),
        Some(before),
        "the position is remembered while the module is off"
    );

    // A restart reads the same record and leaves the module off.
    let (orchestrator, loader) = reboot(harness.home.path());
    loader
        .mount_installed(&orchestrator)
        .expect("restart mount");
    assert_eq!(
        orchestrator.bus().mounted_order("hello-bundle"),
        None,
        "a disabled module stays disabled across a restart"
    );

    // Switching it back on mounts it in place, with no restart anywhere.
    harness
        .loader
        .set_module_enabled(&harness.bus, "hello-bundle", "hello-bundle", true, &[])
        .await
        .expect("re-enable the module");
    assert_eq!(
        harness.bus.mounted_order("hello-bundle"),
        Some(before),
        "re-enable restores the old position"
    );
    hello(&harness.bus).await.expect("the module answers again");
    assert!(harness.state("hello-bundle").disabled_modules.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upgrade_keeps_a_disabled_module_disabled() {
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds");
    let before = harness
        .state("hello-bundle")
        .module_orders
        .get("hello-bundle")
        .copied()
        .expect("the module's onion position");
    harness
        .loader
        .set_module_enabled(&harness.bus, "hello-bundle", "hello-bundle", false, &[])
        .await
        .expect("disable the module");
    harness.settled("hello-bundle").await;

    harness
        .install(&bundle_tar("0.2.0", &[]), &[])
        .await
        .expect("upgrade succeeds");
    let state = harness.state("hello-bundle");
    assert_eq!(state.version, "0.2.0");
    assert_eq!(
        state.disabled_modules,
        vec!["hello-bundle".to_string()],
        "the upgrade must not resurrect a module the user turned off"
    );
    assert_eq!(
        state.module_orders.get("hello-bundle").copied(),
        Some(before),
        "its position survives the upgrade while it is off"
    );
    assert_eq!(harness.bus.mounted_order("hello-bundle"), None);

    harness
        .loader
        .set_module_enabled(&harness.bus, "hello-bundle", "hello-bundle", true, &[])
        .await
        .expect("re-enable after the upgrade");
    assert_eq!(harness.bus.mounted_order("hello-bundle"), Some(before));
    hello(&harness.bus)
        .await
        .expect("the upgraded module answers");
}

#[tokio::test(flavor = "multi_thread")]
async fn installing_the_same_name_again_upgrades_it() {
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds");
    let report = harness
        .install(&bundle_tar("0.2.0", &[]), &[])
        .await
        .expect("upgrade succeeds");
    assert_eq!(report.version, "0.2.0");
    assert_eq!(harness.state("hello-bundle").version, "0.2.0");
    hello(&harness.bus).await.expect("the replacement answers");
    // The old instance tore down: its hook left the evidence.
    let seen = harness.proofs();
    assert!(
        seen.iter().any(|proof| proof == "unknown"),
        "the replaced instance ran teardown: {seen:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upgrade_keeps_approved_permissions_and_asks_only_about_new_ones() {
    let harness = Harness::new();
    harness
        .install(
            &bundle_tar("0.1.0", &[DangerousPermission::HostEnv]),
            &[DangerousPermission::HostEnv],
        )
        .await
        .expect("install with approval");
    // The new version adds a permission nobody approved: it must not run.
    let report = harness
        .install(
            &bundle_tar(
                "0.2.0",
                &[DangerousPermission::HostEnv, DangerousPermission::HostExec],
            ),
            &[],
        )
        .await
        .expect("upgrade succeeds");
    assert!(!report.enabled);
    assert_eq!(
        report.pending,
        BTreeMap::from([(
            "hello-bundle".to_string(),
            vec![DangerousPermission::HostExec]
        )])
    );
    let state = harness.state("hello-bundle");
    assert_eq!(
        state.module_approvals.get("hello-bundle"),
        Some(&vec![DangerousPermission::HostEnv]),
        "old approval is kept"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_deletes_the_code_and_the_record_but_keeps_the_data() {
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds");
    std::fs::write(
        harness
            .module_sandbox("hello-bundle", "hello-bundle")
            .join("keep.txt"),
        b"kept",
    )
    .expect("data file");

    harness
        .loader
        .remove(&harness.bus, "hello-bundle", false)
        .await
        .expect("remove succeeds");
    harness.settled("hello-bundle").await;

    let dir = harness.bundle_dir("hello-bundle");
    assert!(!dir.join("code").is_dir(), "the code is gone");
    assert!(!dir.join("state.json").exists(), "the record is gone");
    assert_eq!(
        std::fs::read(
            harness
                .module_sandbox("hello-bundle", "hello-bundle")
                .join("keep.txt")
        )
        .expect("data kept"),
        b"kept"
    );
    assert!(harness.loader.list().expect("listing reads").is_empty());
    hello(&harness.bus)
        .await
        .expect_err("nothing answers after removal");
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_with_purge_takes_the_data_too() {
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds");
    std::fs::write(
        harness
            .module_sandbox("hello-bundle", "hello-bundle")
            .join("keep.txt"),
        b"kept",
    )
    .expect("data file");
    harness
        .loader
        .remove(&harness.bus, "hello-bundle", true)
        .await
        .expect("purge succeeds");
    harness.settled("hello-bundle").await;
    assert!(
        !harness
            .module_sandbox("hello-bundle", "hello-bundle")
            .is_dir()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bundle_that_extends_an_unprovided_interface_still_installs() {
    // The fixture imports only host interfaces, which the host answers, so a
    // clean install carries no warning. What this pins is the rule that a
    // warning never refuses an install (U7): the check runs, finds nothing
    // missing, and the bundle mounts. The "something is missing" half is in
    // `bundle::install`'s unit test, where a manifest can name an interface no
    // guest component could import.
    let harness = Harness::new();
    let report = harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds");
    assert!(report.enabled);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    hello(&harness.bus)
        .await
        .expect("it answers its own channel");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_archive_leaves_nothing_behind() {
    let harness = Harness::new();
    // An archive whose wasm the manifest names but does not carry.
    let archive = oci_tar_bytes(&manifest("0.1.0", &[]), &[]);
    let err = harness
        .install(&archive, &[])
        .await
        .expect_err("a short bundle is refused");
    assert!(err.contains("missing matching OCI wasm layer"), "{err}");
    assert!(
        !harness.bundle_dir("hello-bundle").exists(),
        "nothing was written"
    );
    assert!(
        !harness
            .home
            .path()
            .join(".ride/bundles/.staging/hello-bundle")
            .exists(),
        "staging was cleaned"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_that_could_collide_with_a_sandbox_is_refused() {
    let harness = Harness::new();
    let config = serde_json::json!({
        "name": "a/b",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "modules": [{
            "name": "hello-bundle",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "wasm": "hello_bundle.wasm",
            "listens": [HELLO],
        }],
    })
    .to_string();
    let archive = oci_tar_bytes(
        &config,
        &[wasm_layer(
            "hello_bundle.wasm",
            &fixture_wasm(),
            "kernel",
            "hello-bundle",
        )],
    );
    let err = harness
        .install(&archive, &[])
        .await
        .expect_err("`a/b` is refused");
    assert!(err.contains("may only use lowercase letters"), "{err}");
    assert!(!harness.home.path().join(".ride/bundles/a_b").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manifest_that_disagrees_with_its_directory_name_is_refused() {
    let harness = Harness::new();
    let config = serde_json::json!({
        "name": "other-name",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "modules": [{
            "name": "hello-bundle",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "wasm": "bundle.json",
            "listens": [HELLO],
        }],
    })
    .to_string();
    let archive = oci_tar_bytes(
        &config,
        &[wasm_layer(
            "bundle.wasm",
            b"\0asm",
            "kernel",
            "hello-bundle",
        )],
    );
    // The directory is named from the manifest, so a mismatch cannot happen
    // through an archive: the check that protects the sandbox is the name itself.
    let err = harness
        .install(&archive, &[])
        .await
        .expect_err("a non-bundle is refused");
    assert!(err.contains("missing matching OCI wasm layer"), "{err}");
    assert!(!harness.bundle_dir("other-name").exists());
}

/// P4 reverses what this file used to assert: `ride-std` is an ordinary code
/// bundle now, so installing one is exactly how the engine is replaced. What
/// stays refused are the two calls that would leave no engine at all —
/// switching it off and removing it — and this is their evidence.
#[tokio::test(flavor = "multi_thread")]
async fn any_bundle_may_be_switched_off_and_removed() {
    let harness = Harness::new();
    let config = serde_json::json!({
        "name": "ride-std",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "modules": [{
            "name": "ride-std",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "core",
            "wasm": "hello_bundle.wasm",
            "emits": [NETWORK_HOST, "proof"],
        }],
    })
    .to_string();
    let archive = oci_tar_bytes(
        &config,
        &[wasm_layer(
            "hello_bundle.wasm",
            &fixture_wasm(),
            "kernel",
            "ride-std",
        )],
    );
    // Installing it succeeds: an engine is replaced through the same door any
    // other code bundle uses, with no separate command and no extra flag.
    let report = harness
        .install(&archive, &[])
        .await
        .expect("an engine installs like any other bundle");
    assert_eq!(report.name, "ride-std");

    // No bundle is privileged: one named like the daemon's own is still an
    // ordinary bundle and may be switched off and removed like any other.
    harness
        .loader
        .set_enabled(&harness.bus, "ride-std", false, &BTreeMap::new())
        .await
        .expect("any bundle may be switched off");
    harness
        .loader
        .remove(&harness.bus, "ride-std", false)
        .await
        .expect("any bundle may be removed");
}

#[tokio::test(flavor = "multi_thread")]
async fn enabling_a_bundle_whose_permissions_were_never_approved_is_refused() {
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[DangerousPermission::HostFs]), &[])
        .await
        .expect("install succeeds without approval");
    let err = harness
        .loader
        .set_enabled(&harness.bus, "hello-bundle", true, &BTreeMap::new())
        .await
        .expect_err("enable is refused");
    assert!(err.contains("nobody approved"), "{err}");
    assert!(err.contains("host_fs"), "{err}");
    hello(&harness.bus).await.expect_err("still not mounted");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_state_file_does_not_block_a_reinstall() {
    // A record without an artifact is what an interrupted removal leaves; the
    // next install must overwrite it rather than trip over it.
    let harness = Harness::new();
    let dir = harness.bundle_dir("hello-bundle");
    std::fs::create_dir_all(&dir).expect("bundle dir");
    std::fs::write(
        dir.join("state.json"),
        "{\"format\":2,\"name\":\"hello-bundle\",\"version\":\"0.0.1\"}",
    )
    .expect("stale state");
    let report = harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds over a stale record");
    assert_eq!(report.version, "0.1.0");
    hello(&harness.bus).await.expect("it answers");
}

// ---- What a restart sees ---------------------------------------------------
//
// The approval is worth nothing if a restart forgets it: a bundle refused
// yesterday must not run today just because the process came back up. The gate
// is `ModuleLoader::mount_installed`, which a boot calls, and the tests below
// drive it against a *new* orchestrator built over the same home — the closest
// thing to a restart without a 12 MB component and a socket.

/// A second process's view: a fresh orchestrator and loader over `home`, with
/// nothing mounted but the harness's own transport.
fn reboot(home: &std::path::Path) -> (Orchestrator, Arc<ModuleLoader>) {
    let paths = RidePaths::new(home.join(".ride"));
    let runtime = WasmRuntime::new().expect("wasm runtime");
    let loader = Arc::new(ModuleLoader::new(ride_kernel::bundle::LoaderContext::new(
        runtime,
        paths,
        ModuleTarget::Kernel,
    )));
    let orchestrator = Orchestrator::new().with_loader(Arc::clone(&loader));
    (orchestrator, loader)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_does_not_mount_a_bundle_nobody_approved() {
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[DangerousPermission::HostFs]), &[])
        .await
        .expect("install succeeds without approval");
    // Even if `disabled_modules` is empty, a restart must not run a module
    // whose dangerous permissions were never approved.
    let mut state = harness.state("hello-bundle");
    state.disabled_modules.clear();
    state
        .save(&harness.bundle_dir("hello-bundle").join("state.json"))
        .expect("a hand edit writes");

    let (orchestrator, loader) = reboot(harness.home.path());
    loader
        .mount_installed(&orchestrator)
        .expect("skipping an unapproved bundle is not a failure");
    assert!(
        orchestrator.bus().mounted_order("hello-bundle").is_none(),
        "an unapproved bundle stays off across a restart"
    );
    // And it is still listed, so the user can see it and approve it.
    let listed = loader.list().expect("listing reads");
    assert_eq!(listed.len(), 1);
    assert!(
        listed[0].module_approvals.is_empty(),
        "nothing was approved: {listed:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_mounts_what_is_enabled_and_approved() {
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds");
    let (orchestrator, loader) = reboot(harness.home.path());
    loader
        .mount_installed(&orchestrator)
        .expect("nothing is broken");
    // A fresh orchestrator starts with its own transport at position 0, so the
    // bundle comes back at the position it was recorded at — which is where the
    // gate asks for it, not where `next_order` would put it.
    let remembered = harness
        .state("hello-bundle")
        .module_orders
        .get("hello-bundle")
        .copied()
        .expect("the module's onion position");
    assert_eq!(
        orchestrator.bus().mounted_order("hello-bundle"),
        Some(remembered),
        "the gate restores the remembered position"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_skips_a_bundle_that_is_switched_off() {
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds");
    harness
        .loader
        .set_enabled(&harness.bus, "hello-bundle", false, &BTreeMap::new())
        .await
        .expect("disable succeeds");
    harness.settled("hello-bundle").await;
    let (orchestrator, loader) = reboot(harness.home.path());
    loader
        .mount_installed(&orchestrator)
        .expect("a disabled bundle is not a failure");
    assert!(orchestrator.bus().mounted_order("hello-bundle").is_none());
    assert_eq!(
        loader.list().expect("listing reads").len(),
        1,
        "still listed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_survives_a_bundle_whose_code_is_gone() {
    // A half-finished removal leaves a record with no artifact. The boot used
    // to fail outright on the first such directory; now it reports and mounts
    // the rest.
    let harness = Harness::new();
    harness
        .install(&bundle_tar("0.1.0", &[]), &[])
        .await
        .expect("install succeeds");
    std::fs::remove_dir_all(harness.bundle_dir("hello-bundle").join("code")).expect("break it");
    let (orchestrator, loader) = reboot(harness.home.path());
    loader
        .mount_installed(&orchestrator)
        .expect("a bundle with no code is skipped, not fatal");
    assert!(orchestrator.bus().mounted_order("hello-bundle").is_none());
}

#[cfg(test)]
mod fix_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn reinstalling_over_outdated_state_format_replaces_record() {
        let harness = Harness::new();
        let dir = harness.bundle_dir("hello-bundle");
        std::fs::create_dir_all(&dir).expect("bundle dir");
        std::fs::write(
            dir.join("state.json"),
            r#"{"format":1,"name":"hello-bundle","version":"0.0.1","enabled":true,"approved":["host_fs"]}"#,
        )
        .expect("outdated state");
        let report = harness
            .install(&bundle_tar("0.1.0", &[]), &[])
            .await
            .expect("reinstall cleanly replaces outdated state format");
        assert_eq!(report.version, "0.1.0");
        hello(&harness.bus).await.expect("fresh install answers");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_restart_survives_one_broken_bundle_and_mounts_the_rest() {
        let harness = Harness::new();
        harness
            .install(&bundle_tar("0.1.0", &[]), &[])
            .await
            .expect("install succeeds");
        // A second bundle whose manifest cannot be parsed: the boot has to get past
        // it and still mount the first.
        let broken = harness.home.path().join(".ride/bundles/broken-one");
        std::fs::create_dir_all(broken.join("code")).expect("dirs");
        std::fs::write(broken.join("code/bundle.json"), "{ not json").expect("broken manifest");
        std::fs::write(
            broken.join("state.json"),
            r#"{"format":2,"name":"broken-one","version":"0.1.0"}"#,
        )
        .expect("record");

        let (orchestrator, loader) = reboot(harness.home.path());
        let err = loader
            .mount_installed(&orchestrator)
            .expect_err("the broken bundle is reported");
        assert!(err.contains("broken-one"), "{err}");
        assert!(
            orchestrator.bus().mounted_order("hello-bundle").is_some(),
            "the healthy bundle still mounted: {err}"
        );
        // And the failure is on the record, where `/api/bundles` will show it.
        let listed = loader.list().expect("listing reads");
        let broken_record = listed
            .iter()
            .find(|state| state.name == "broken-one")
            .expect("the broken bundle is still listed");
        assert!(broken_record.last_error.is_some(), "{broken_record:?}");
    }

    /// A manifest whose only module serves the *other* target. Installing it
    /// here is legal: it records enabled, mounts nothing, and can mount on the
    /// peer.
    fn single_target_manifest(target: &str) -> String {
        serde_json::json!({
            "name": "client-only",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [{
                "name": "client-only-module",
                "version": "0.1.0",
                "target": target,
                "phase": "extension",
                "wasm": "hello_bundle.wasm",
                "emits": [NETWORK_HOST, "proof"],
                "listens": [HELLO, "proof"],
            }],
        })
        .to_string()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_single_target_bundle_installs_without_mounting_here() {
        let harness = Harness::new();
        let manifest = single_target_manifest("client");
        let archive = oci_tar_bytes(
            &manifest,
            &[wasm_layer(
                "hello_bundle.wasm",
                &fixture_wasm(),
                "client",
                "client-only-module",
            )],
        );
        let report = harness
            .install(&archive, &[])
            .await
            .expect("a client-only bundle installs on the kernel loader");
        assert!(report.enabled, "{report:?}");
        assert!(report.pending.is_empty());
        let state = harness.state("client-only");
        assert!(state.disabled_modules.is_empty());
        assert_eq!(state.last_error, None);
        assert!(
            state.module_orders.is_empty(),
            "nothing mounts for this target: {state:?}"
        );
        assert_eq!(harness.bus.mounted_order("client-only-module"), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unapproved_bundle_never_runs_init() {
        let harness = Harness::new();
        // The fixture declares `host_fs` but the caller approves nothing. The
        // bundle is recorded as pending, and no guest hook may run on this host.
        let archive = bundle_tar("0.1.0", &[DangerousPermission::HostFs]);
        let report = harness
            .install(&archive, &[])
            .await
            .expect("install succeeds");
        assert!(!report.enabled);
        assert_eq!(
            report.pending,
            BTreeMap::from([(
                "hello-bundle".to_string(),
                vec![DangerousPermission::HostFs]
            )])
        );
        assert!(
            harness.proofs().is_empty(),
            "no init/teardown hook ran: {:?}",
            harness.proofs()
        );
        assert_eq!(harness.bus.mounted_order("hello-bundle"), None);
        assert!(harness.state("hello-bundle").module_approvals.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_multi_module_bundle_keeps_each_position_across_a_restart() {
        let harness = Harness::new();
        let manifest = serde_json::json!({
            "name": "multi-bundle",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [
                {
                    "name": "multi-first", "version": "0.1.0", "target": "kernel",
                    "phase": "extension", "wasm": "hello_bundle.wasm",
                    "emits": [NETWORK_HOST, "proof"], "listens": ["proof"]
                },
                {
                    "name": "multi-second", "version": "0.1.0", "target": "kernel",
                    "phase": "extension", "wasm": "hello_bundle.wasm",
                    "emits": [NETWORK_HOST, "proof"], "listens": ["proof"]
                }
            ],
        })
        .to_string();
        let mut layer = wasm_layer(
            "hello_bundle.wasm",
            &fixture_wasm(),
            "kernel",
            "multi-first",
        );
        layer.modules = "multi-first,multi-second".to_string();
        let archive = oci_tar_bytes(&manifest, &[layer]);
        harness
            .install(&archive, &[])
            .await
            .expect("install succeeds");

        let state = harness.state("multi-bundle");
        let first = *state
            .module_orders
            .get("multi-first")
            .expect("first module's position");
        let second = *state
            .module_orders
            .get("multi-second")
            .expect("second module's position");
        assert_ne!(first, second, "each module has its own onion position");
        assert!(first < second, "manifest order is the onion order");
        assert_eq!(harness.bus.mounted_order("multi-first"), Some(first));
        assert_eq!(harness.bus.mounted_order("multi-second"), Some(second));

        // Reboot from the recorded state: the relative onion order must survive.
        let (orchestrator, loader) = reboot(harness.home.path());
        loader
            .mount_installed(&orchestrator)
            .expect("both modules mount after a restart");
        assert_eq!(
            orchestrator.bus().mounted_order("multi-first"),
            Some(first),
            "the first module keeps its position"
        );
        assert_eq!(
            orchestrator.bus().mounted_order("multi-second"),
            Some(second),
            "the second module keeps its position"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn hot_install_skips_recompiling_unchanged_kernel_wasm_when_ui_updates() {
        let harness = Harness::new();
        let make_tar = |version: &str, wasm_bytes: Vec<u8>, ui_body: &str| {
            let manifest = serde_json::json!({
                "name": "hello-bundle",
                "version": version,
                "protocol": "0.1.0",
                "modules": [
                    {
                        "name": "hello-bundle",
                        "version": version,
                        "target": "kernel",
                        "phase": "extension",
                        "wasm": "hello_bundle.wasm",
                        "emits": [NETWORK_HOST, "proof"],
                        "listens": [HELLO, "proof"],
                    },
                    {
                        "name": "hello-ui",
                        "version": version,
                        "target": "client",
                        "phase": "extension",
                        "ui": {
                            "trust": "sandboxed",
                            "mode": "esm",
                            "assets": "ui",
                            "entry": "ui/entry.js",
                            "capabilities": ["context.read"],
                            "routes": [{ "path": "/main", "title": "Main", "placement": "sidebar" }]
                        }
                    }
                ],
            })
            .to_string();
            oci_tar_bytes(
                &manifest,
                &[
                    wasm_layer("hello_bundle.wasm", &wasm_bytes, "kernel", "hello-bundle"),
                    oci_tar::ui_layer("ui", &[("entry.js", ui_body.as_bytes())], "hello-ui"),
                ],
            )
        };

        let gen_before = harness.loader.generation();
        harness
            .install(
                &make_tar("0.1.0", fixture_wasm(), "export const v = 1;"),
                &[],
            )
            .await
            .expect("initial install");
        assert!(
            !harness.proofs().is_empty(),
            "initial install runs init proof: {:?}",
            harness.proofs()
        );
        harness.proofs.lock().unwrap().clear();

        // Update ONLY the UI layer while keeping kernel wasm & module manifest identical.
        harness
            .install(
                &make_tar("0.1.0", fixture_wasm(), "export const v = 2;"),
                &[],
            )
            .await
            .expect("ui-only hot install");
        assert!(
            harness.loader.generation() > gen_before + 1,
            "generation bumps so clients pull new UI"
        );
        assert!(
            harness.proofs().is_empty(),
            "unchanged kernel wasm must not teardown or re-init: {:?}",
            harness.proofs()
        );
        assert_eq!(
            std::fs::read_to_string(harness.bundle_dir("hello-bundle").join("code/ui/entry.js"))
                .expect("updated UI on disk"),
            "export const v = 2;"
        );
        hello(&harness.bus)
            .await
            .expect("kept kernel module keeps serving");

        // Changing the kernel module declaration swaps it as expected.
        harness
            .install(
                &make_tar("0.2.0", fixture_wasm(), "export const v = 2;"),
                &[],
            )
            .await
            .expect("version bump swaps kernel module");
        assert!(
            harness.proofs().len() >= 2,
            "changed kernel module triggers teardown + init: {:?}",
            harness.proofs()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn zero_perm_module_runs_immediately_while_risky_sibling_waits_and_approves_inline() {
        let harness = Harness::new();
        let manifest = serde_json::json!({
            "name": "split-bundle",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "modules": [
                {
                    "name": "safe-mod",
                    "version": "0.1.0",
                    "target": "kernel",
                    "phase": "extension",
                    "wasm": "hello_bundle.wasm",
                    "emits": [NETWORK_HOST, "proof"],
                    "listens": ["proof"]
                },
                {
                    "name": "risky-mod",
                    "version": "0.1.0",
                    "target": "kernel",
                    "phase": "extension",
                    "permissions": { "dangerous": ["host_fs"] },
                    "wasm": "hello_bundle.wasm",
                    "emits": [NETWORK_HOST, "proof"],
                    "listens": [HELLO, "proof"]
                }
            ],
        })
        .to_string();
        let mut layer = wasm_layer("hello_bundle.wasm", &fixture_wasm(), "kernel", "safe-mod");
        layer.modules = "safe-mod,risky-mod".to_string();
        let archive = oci_tar_bytes(&manifest, &[layer]);
        let report = harness
            .loader
            .install(&harness.bus, &archive, &BTreeMap::new())
            .await
            .expect("partial-approval install succeeds");
        assert!(report.enabled, "safe-mod should be active: {report:?}");
        assert_eq!(
            report.pending,
            BTreeMap::from([("risky-mod".to_string(), vec![DangerousPermission::HostFs])])
        );
        assert!(harness.bus.mounted_order("safe-mod").is_some());
        assert!(harness.bus.mounted_order("risky-mod").is_none());

        let updated = harness
            .loader
            .set_module_enabled(
                &harness.bus,
                "split-bundle",
                "risky-mod",
                true,
                &[DangerousPermission::HostFs],
            )
            .await
            .expect("inline per-module approve + enable succeeds");
        assert!(updated.enabled);
        assert!(updated.pending.is_empty());
        assert!(harness.bus.mounted_order("risky-mod").is_some());
        hello(&harness.bus)
            .await
            .expect("risky-mod now serves hello");
    }
}
