//! End-to-end: a plain bundle directory packed with the kernel's production
//! packer installs into a running daemon and reaches a connected peer with
//! no restart.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use ride_kernel::bundle::pack_module_dir_to_oci_tar;
use ride_kernel::{
    BundleModulesUpdated, DangerousPermission, KernelConfig, KernelRuntime, RidePaths, SyncReason,
};

fn listener_fixture_wasm() -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/network-listener");
    let artifact = dir.join("target/wasm32-wasip2/release/network_listener.wasm");
    if !artifact.is_file() {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .output()
            .expect("cargo runs for network-listener");
        assert!(
            output.status.success(),
            "network-listener failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).expect("read network_listener.wasm")
}

fn write_plain_bundle(dir: &Path, id: &str, entry_content: &[u8], dangerous: &[&str]) {
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    let dangerous: Vec<serde_json::Value> =
        dangerous.iter().map(|d| serde_json::json!(d)).collect();
    let manifest = serde_json::json!({
        "id": id,
        "version": "0.2.0",
        "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
        "wasm": "mod.wasm",
        "assets": "ui",
        "permissions": { "dangerous": dangerous },
    });
    std::fs::write(dir.join("module.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.join("mod.wasm"), listener_fixture_wasm()).unwrap();
    std::fs::write(dir.join("ui/entry.js"), entry_content).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_installed_pure_ui_bundle_syncs_without_restart_and_respects_approval() {
    let daemon_home = tempfile::tempdir().unwrap();
    let client_home = tempfile::tempdir().unwrap();
    let work_dir = tempfile::tempdir().unwrap();
    let plain_dir = work_dir.path().join("plain");
    let daemon_paths = RidePaths::new(daemon_home.path());
    let client_paths = RidePaths::new(client_home.path());

    let hosted = KernelRuntime::start(
        KernelConfig::center(daemon_home.path()).with_bind("127.0.0.1:0".parse().unwrap()),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");

    let client = KernelRuntime::start(
        KernelConfig::peer(format!("http://127.0.0.1:{}", hosted.port().unwrap()))
            .with_paths(client_paths.clone()),
    )
    .await
    .expect("peer starts");

    // A brand-new UI package appears on the client with no restart.
    write_plain_bundle(
        &plain_dir,
        "local/hello",
        b"export function mount() { return 'v1'; }",
        &[],
    );
    let report = client
        .bundles_install(pack_module_dir_to_oci_tar(&plain_dir).expect("pack"), &[])
        .await
        .expect("install pure ui bundle");
    assert!(report.enabled, "no dangerous permissions: {report:?}");
    assert!(report.pending.is_empty(), "{report:?}");

    client.sync_bundles().await.expect("sync after install");
    let mods = client.current_modules();
    let hello = mods
        .iter()
        .find(|m| m.id == "local/hello")
        .expect("hello module synced from runtime install");
    let first_sha = hello.assets_sha256.clone().expect("hello has assets sha");
    let cache_dir = hello.assets_dir.clone().expect("hello unpacked to cache");
    assert!(cache_dir.join(".assets-ready").is_file());
    assert_eq!(
        std::fs::read(cache_dir.join("entry.js")).unwrap(),
        b"export function mount() { return 'v1'; }"
    );

    // Editing the plain directory and reinstalling hot-swaps the UI cache.
    std::fs::write(
        plain_dir.join("ui/entry.js"),
        b"export function mount() { return 'v2'; }",
    )
    .unwrap();
    let report = client
        .bundles_install(pack_module_dir_to_oci_tar(&plain_dir).expect("repack"), &[])
        .await
        .expect("reinstall");
    assert!(report.enabled, "{report:?}");
    client.sync_bundles().await.expect("sync after reinstall");
    let mods = client.current_modules();
    let hello = mods
        .iter()
        .find(|m| m.id == "local/hello")
        .expect("hello still synced");
    assert_ne!(
        hello.assets_sha256.as_deref(),
        Some(first_sha.as_str()),
        "assets content change must move the cache key"
    );
    let cache_dir = hello.assets_dir.clone().expect("hello cache dir");
    assert_eq!(
        std::fs::read(cache_dir.join("entry.js")).unwrap(),
        b"export function mount() { return 'v2'; }"
    );

    // A package declaring dangerous permissions installs disabled and never
    // reaches the client without explicit approval.
    let risky_dir = work_dir.path().join("risky");
    write_plain_bundle(
        &risky_dir,
        "local/risky",
        b"export function mount() {}",
        &["host_fs"],
    );
    let report = client
        .bundles_install(
            pack_module_dir_to_oci_tar(&risky_dir).expect("pack risky"),
            &[],
        )
        .await
        .expect("install risky bundle");
    assert!(
        !report.enabled,
        "unapproved bundle must not run: {report:?}"
    );
    assert_eq!(report.pending, vec![DangerousPermission::HostFs]);
    client
        .sync_bundles()
        .await
        .expect("sync after risky install");
    assert!(
        !client
            .current_modules()
            .iter()
            .any(|m| m.id == "local/risky"),
        "pending bundle must not sync to the peer"
    );
}

/// The production loop: an independent client installs into the daemon and
/// an already-online `KernelRuntime` learns about it purely from the sync loop's
/// `Changed` handling — no manual `sync_bundles()` call.
#[tokio::test(flavor = "multi_thread")]
async fn external_install_reaches_online_client_via_hot_reload_event() {
    let daemon_home = tempfile::tempdir().unwrap();
    let client_home = tempfile::tempdir().unwrap();
    let work_dir = tempfile::tempdir().unwrap();
    let plain_dir = work_dir.path().join("plain");
    let daemon_paths = RidePaths::new(daemon_home.path());
    let client_paths = RidePaths::new(client_home.path());

    let hosted = KernelRuntime::start(
        KernelConfig::center(daemon_home.path()).with_bind("127.0.0.1:0".parse().unwrap()),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");
    let url = format!("http://127.0.0.1:{}", hosted.port().unwrap());

    let client =
        KernelRuntime::start(KernelConfig::peer(url.clone()).with_paths(client_paths.clone()))
            .await
            .expect("peer starts");
    client.sync_bundles().await.expect("initial sync");
    let mut updates = client.modules_updated();

    let installer =
        ride_kernel::http_client::for_home(Some(url), &client_paths).expect("installer builds");
    write_plain_bundle(
        &plain_dir,
        "local/pushed",
        b"export function mount() { return 'pushed'; }",
        &[],
    );
    let report = installer
        .bundles_install(pack_module_dir_to_oci_tar(&plain_dir).expect("pack"), &[])
        .await
        .expect("external install");
    assert!(report.enabled, "{report:?}");

    let event = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let notice = updates.recv().await.expect("modules_updated stays open");
            if notice.reason == SyncReason::HotReload
                && notice.modules.iter().any(|m| m.id == "local/pushed")
            {
                return notice;
            }
        }
    })
    .await
    .expect("online client receives passive HotReload without manual sync");
    let pushed = event
        .modules
        .iter()
        .find(|m| m.id == "local/pushed")
        .expect("event carries pushed module");
    let cache_dir = pushed.assets_dir.clone().expect("pushed assets unpacked");
    assert!(cache_dir.join(".assets-ready").is_file());
    assert!(
        client
            .current_modules()
            .iter()
            .any(|m| m.id == "local/pushed"),
        "peer inventory updated passively"
    );
}

fn publish_files_request(
    id: &str,
    entry: &str,
    dangerous: &[&str],
) -> ride_kernel::bundle::BundlePublishRequest {
    use base64::Engine as _;
    let dangerous: Vec<serde_json::Value> =
        dangerous.iter().map(|d| serde_json::json!(d)).collect();
    let manifest = serde_json::json!({
        "id": id,
        "version": "0.2.0",
        "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
        "wasm": "mod.wasm",
        "assets": "ui",
        "permissions": { "dangerous": dangerous },
    });
    ride_kernel::bundle::BundlePublishRequest::files(
        manifest.to_string(),
        BTreeMap::from([
            (
                "ui/entry.js".to_string(),
                ride_kernel::bundle::BundlePublishFile {
                    text: Some(entry.to_string()),
                    base64: None,
                },
            ),
            (
                "mod.wasm".to_string(),
                ride_kernel::bundle::BundlePublishFile {
                    text: None,
                    base64: Some(
                        base64::engine::general_purpose::STANDARD.encode(listener_fixture_wasm()),
                    ),
                },
            ),
        ]),
    )
}

/// Seed the daemon home with an installed essential platform module, the
/// identity the kernel's publish door trusts as caller.
fn seed_essential_ride_std(daemon_home: &Path) {
    let paths = RidePaths::new(daemon_home);
    let id = "local/ride-std-workspace";
    let dirs = ride_kernel::bundle::BundleDirs::new(&paths, id);
    std::fs::create_dir_all(dirs.code()).expect("essential code dir");
    let manifest = serde_json::json!({
        "id": id,
        "version": "0.2.0",
        "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
        "essential": true,
        "wasm": "ws.wasm",
        "permissions": { "dangerous": ["host_fs", "host_exec", "host_env", "host_net"] },
    });
    std::fs::write(dirs.code().join("module.json"), manifest.to_string())
        .expect("essential manifest");
    std::fs::write(dirs.code().join("ws.wasm"), listener_fixture_wasm()).expect("essential wasm");
    let mut state = ride_kernel::bundle::BundleState::new(id, "0.2.0");
    state.approved_permissions = vec![
        DangerousPermission::HostFs,
        DangerousPermission::HostExec,
        DangerousPermission::HostEnv,
        DangerousPermission::HostNet,
    ];
    state.save(&dirs.state()).expect("essential state");
}

async fn wait_for_hot_reload(
    updates: &mut tokio::sync::broadcast::Receiver<BundleModulesUpdated>,
    id: &str,
) -> BundleModulesUpdated {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let notice = updates.recv().await.expect("modules_updated stays open");
            if notice.reason == SyncReason::HotReload && notice.modules.iter().any(|m| m.id == id) {
                return notice;
            }
        }
    })
    .await
    .expect("online client receives a passive HotReload")
}

/// Phase 2 loop: the agent-publish door publishes into a live daemon; the
/// online peer picks a zero-danger package up passively, a dangerous package
/// waits disabled for the user's approval, and approving it brings it live.
#[tokio::test(flavor = "multi_thread")]
async fn agent_publish_reaches_online_client_and_waits_for_user_approval() {
    let daemon_home = tempfile::tempdir().unwrap();
    let client_home = tempfile::tempdir().unwrap();
    seed_essential_ride_std(daemon_home.path());
    let daemon_paths = RidePaths::new(daemon_home.path());
    let client_paths = RidePaths::new(client_home.path());

    let hosted = KernelRuntime::start(
        KernelConfig::center(daemon_home.path()).with_bind("127.0.0.1:0".parse().unwrap()),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");
    let url = format!("http://127.0.0.1:{}", hosted.port().unwrap());

    let client =
        KernelRuntime::start(KernelConfig::peer(url.clone()).with_paths(client_paths.clone()))
            .await
            .expect("peer starts");
    client.sync_bundles().await.expect("initial sync");
    let mut updates = client.modules_updated();
    let mut bundles_watch = client.bundle_channel().expect("peer").watch();

    // Zero-danger `files` publish: live on the online client with no
    // restart and no manual sync.
    let bus = hosted.orchestrator().bus();
    let report = bus
        .publish_bundle_as(
            "local/ride-std-workspace",
            &publish_files_request(
                "local/agent-ui",
                "export function mount() { return 'agent'; }",
                &[],
            ),
        )
        .await
        .expect("agent publish of a zero-danger bundle");
    assert!(report.enabled, "{report:?}");
    assert!(report.pending.is_empty(), "{report:?}");
    let notice = wait_for_hot_reload(&mut updates, "local/agent-ui").await;
    let pushed = notice
        .modules
        .iter()
        .find(|m| m.id == "local/agent-ui")
        .expect("hot reload carries the published package");
    let cache_dir = pushed.assets_dir.clone().expect("assets unpacked to cache");
    assert!(cache_dir.join(".assets-ready").is_file());
    assert_eq!(
        std::fs::read(cache_dir.join("entry.js")).unwrap(),
        b"export function mount() { return 'agent'; }"
    );

    // Dangerous publish: installed disabled, announced as pending on the
    // bundles stream, and absent from the client's UI inventory.
    let report = bus
        .publish_bundle_as(
            "local/ride-std-workspace",
            &publish_files_request(
                "local/agent-risky",
                "export function mount() {}",
                &["host_fs"],
            ),
        )
        .await
        .expect("agent publish of a dangerous bundle installs it pending");
    assert!(!report.enabled, "{report:?}");
    assert_eq!(report.pending, vec![DangerousPermission::HostFs]);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            {
                let current = bundles_watch.borrow();
                if let Some(list) = &*current
                    && let Some(view) = list.iter().find(|view| view.id == "local/agent-risky")
                {
                    assert!(!view.enabled, "{view:?}");
                    assert_eq!(view.pending_permissions, vec![DangerousPermission::HostFs]);
                    return;
                }
            }
            bundles_watch
                .changed()
                .await
                .expect("bundles watch stays open");
        }
    })
    .await
    .expect("bundles stream announces the pending bundle");
    assert!(
        !client
            .current_modules()
            .iter()
            .any(|m| m.id == "local/agent-risky"),
        "a pending bundle never reaches the peer inventory"
    );

    // The user approves through the ordinary shell door; the online client
    // picks the bundle up passively, still with no manual sync.
    let approver =
        ride_kernel::http_client::for_home(Some(url), &client_paths).expect("approver builds");
    let report = approver
        .bundles_set_enabled("local/agent-risky", true, &["host_fs".to_string()])
        .await
        .expect("user approval enables the bundle");
    assert!(report.enabled, "{report:?}");
    let notice = wait_for_hot_reload(&mut updates, "local/agent-risky").await;
    assert!(
        notice
            .modules
            .iter()
            .any(|m| m.id == "local/agent-risky" && m.assets_dir.is_some()),
        "approved bundle syncs to the online peer"
    );
}

async fn start_daemon_and_client() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    KernelRuntime,
    KernelRuntime,
    String,
) {
    let daemon_home = tempfile::tempdir().unwrap();
    let client_home = tempfile::tempdir().unwrap();
    let daemon_paths = RidePaths::new(daemon_home.path());
    let client_paths = RidePaths::new(client_home.path());
    let hosted = KernelRuntime::start(
        KernelConfig::center(daemon_home.path()).with_bind("127.0.0.1:0".parse().unwrap()),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");
    let url = format!("http://127.0.0.1:{}", hosted.port().unwrap());
    let client = KernelRuntime::start(KernelConfig::peer(url.clone()).with_paths(client_paths))
        .await
        .expect("peer starts");
    (daemon_home, client_home, hosted, client, url)
}

async fn wait_for_module_presence(
    updates: &mut tokio::sync::broadcast::Receiver<BundleModulesUpdated>,
    id: &str,
    present: bool,
) -> BundleModulesUpdated {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let notice = updates.recv().await.expect("modules_updated stays open");
            let has_module = notice.modules.iter().any(|m| m.id == id);
            if notice.reason == SyncReason::HotReload && has_module == present {
                return notice;
            }
        }
    })
    .await
    .expect("online client receives a passive HotReload")
}

/// Disabling one package hot-syncs away without affecting sibling packages, and
/// re-enabling returns it from the same CAS cache entry.
#[tokio::test(flavor = "multi_thread")]
async fn disabling_one_ui_module_hot_syncs_removal_and_return_without_restart() {
    let work_dir = tempfile::tempdir().unwrap();
    let dir_a = work_dir.path().join("mod-a");
    let dir_b = work_dir.path().join("mod-b");
    let (_daemon_home, client_home, _hosted, client, url) = start_daemon_and_client().await;
    let client_paths = RidePaths::new(client_home.path());
    client.sync_bundles().await.expect("initial sync");
    let mut updates = client.modules_updated();
    let mut bundles_watch = client.bundle_channel().expect("peer").watch();
    let installer =
        ride_kernel::http_client::for_home(Some(url), &client_paths).expect("installer builds");

    write_plain_bundle(
        &dir_a,
        "local/mod-a",
        b"export function mount() { return 'a'; }",
        &[],
    );
    write_plain_bundle(
        &dir_b,
        "local/mod-b",
        b"export function mount() { return 'b'; }",
        &[],
    );
    installer
        .bundles_install(pack_module_dir_to_oci_tar(&dir_a).expect("pack a"), &[])
        .await
        .expect("install mod-a");
    installer
        .bundles_install(pack_module_dir_to_oci_tar(&dir_b).expect("pack b"), &[])
        .await
        .expect("install mod-b");

    let notice = wait_for_module_presence(&mut updates, "local/mod-b", true).await;
    let mod_a = notice
        .modules
        .iter()
        .find(|m| m.id == "local/mod-a")
        .expect("mod-a synced");
    let sha_before = mod_a
        .assets_sha256
        .clone()
        .expect("mod-a has an assets sha");
    let cache_before = mod_a.assets_dir.clone().expect("mod-a unpacked");

    let report = installer
        .bundles_set_enabled("local/mod-a", false, &[])
        .await
        .expect("disable mod-a");
    assert!(!report.enabled, "{report:?}");
    let notice = wait_for_module_presence(&mut updates, "local/mod-a", false).await;
    assert!(
        notice.modules.iter().any(|m| m.id == "local/mod-b"),
        "the sibling package survives the hot sync"
    );
    assert!(
        client
            .current_modules()
            .iter()
            .all(|m| m.id != "local/mod-a"),
        "mod-a is gone from the peer inventory"
    );
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            {
                let current = bundles_watch.borrow();
                if let Some(list) = &*current
                    && let Some(view) = list.iter().find(|view| view.id == "local/mod-a")
                    && view.disabled
                {
                    assert!(!view.enabled, "{view:?}");
                    return;
                }
            }
            bundles_watch
                .changed()
                .await
                .expect("bundles watch stays open");
        }
    })
    .await
    .expect("bundles stream announces the disabled package");

    installer
        .bundles_set_enabled("local/mod-a", true, &[])
        .await
        .expect("module can be turned back on independently");
    let restored_notice = wait_for_module_presence(&mut updates, "local/mod-a", true).await;
    let restored = restored_notice
        .modules
        .iter()
        .find(|m| m.id == "local/mod-a")
        .expect("mod-a is back");
    assert_eq!(restored.assets_sha256.as_deref(), Some(sha_before.as_str()));
    assert_eq!(restored.assets_dir.as_deref(), Some(cache_before.as_path()));
}

#[tokio::test(flavor = "multi_thread")]
async fn zero_perm_module_syncs_while_risky_sibling_waits_and_approves_inline() {
    let work_dir = tempfile::tempdir().unwrap();
    let safe_dir = work_dir.path().join("safe");
    let risky_dir = work_dir.path().join("risky");
    let (_daemon_home, client_home, _hosted, client, url) = start_daemon_and_client().await;
    let client_paths = RidePaths::new(client_home.path());
    client.sync_bundles().await.expect("initial sync");
    let mut updates = client.modules_updated();
    let installer =
        ride_kernel::http_client::for_home(Some(url), &client_paths).expect("installer builds");

    write_plain_bundle(
        &safe_dir,
        "local/safe-mod",
        b"export function mount() { return 'safe'; }",
        &[],
    );
    write_plain_bundle(
        &risky_dir,
        "local/risky-mod",
        b"export function mount() { return 'risky'; }",
        &["host_fs"],
    );
    let safe_report = installer
        .bundles_install(
            pack_module_dir_to_oci_tar(&safe_dir).expect("pack safe"),
            &[],
        )
        .await
        .expect("safe install");
    assert!(safe_report.enabled, "{safe_report:?}");
    let risky_report = installer
        .bundles_install(
            pack_module_dir_to_oci_tar(&risky_dir).expect("pack risky"),
            &[],
        )
        .await
        .expect("risky pending install");
    assert!(!risky_report.enabled, "{risky_report:?}");
    assert_eq!(risky_report.pending, vec![DangerousPermission::HostFs]);

    wait_for_module_presence(&mut updates, "local/safe-mod", true).await;
    assert!(
        client
            .current_modules()
            .iter()
            .all(|m| m.id != "local/risky-mod"),
        "risky-mod stays pending and unsynced"
    );
    let inline_approved = installer
        .bundles_set_enabled("local/risky-mod", true, &["host_fs".to_string()])
        .await
        .expect("inline package approve succeeds");
    assert!(inline_approved.pending.is_empty(), "{inline_approved:?}");
    wait_for_module_presence(&mut updates, "local/risky-mod", true).await;
}
