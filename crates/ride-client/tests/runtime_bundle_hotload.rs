//! End-to-end: a plain bundle directory packed with the kernel's production
//! packer installs into a running daemon and reaches a connected client with
//! no restart — the runtime-create-bundle loop, minus the agent tool that
//! drives it (Phase 2).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use ride_client::{BundleModulesUpdated, Client, SyncReason};
use ride_kernel::DangerousPermission;
use ride_kernel::RidePaths;
use ride_kernel::bundle::pack_bundle_dir_to_oci_tar;

fn listener_fixture_wasm() -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../ride-kernel/tests/fixtures/network-listener");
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

fn write_plain_bundle(
    dir: &Path,
    bundle: &str,
    module: &str,
    entry_content: &[u8],
    dangerous: &[&str],
) {
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    let dangerous: Vec<serde_json::Value> =
        dangerous.iter().map(|d| serde_json::json!(d)).collect();
    let manifest = serde_json::json!({
        "name": bundle,
        "version": "0.2.0",
        "protocol": "0.2.0",
        "modules": [{
            "name": module,
            "version": "0.2.0",
            "phase": "extension",
            "wasm": "mod.wasm",
            "assets": "ui",
            "permissions": { "dangerous": dangerous },
        }],
    });
    std::fs::write(dir.join("bundle.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.join("mod.wasm"), listener_fixture_wasm()).unwrap();
    std::fs::write(dir.join("ui/entry.js"), entry_content).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_installed_pure_ui_bundle_syncs_without_restart_and_respects_approval() {
    let stamp = format!(
        "{}-{}",
        std::process::id(),
        ride_kernel::bundle::sha256_hex(b"runtime-bundle-hotload")
    );
    let daemon_home = std::env::temp_dir().join(format!("ride-daemon-hotload-{stamp}"));
    let client_home = std::env::temp_dir().join(format!("ride-client-hotload-{stamp}"));
    let plain_dir = std::env::temp_dir().join(format!("ride-plain-bundle-{stamp}"));
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
    let _ = std::fs::remove_dir_all(&plain_dir);
    std::fs::create_dir_all(&daemon_home).expect("daemon home");
    std::fs::create_dir_all(&client_home).expect("client home");
    let daemon_paths = RidePaths::new(&daemon_home);
    let client_paths = RidePaths::new(&client_home);

    let cfg = serde_json::json!({ "home": daemon_home.display().to_string() }).to_string();
    let hosted = ride_kernel::host::serve_wasm_daemon(
        Some(&cfg),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");

    let client = Client::with_files(
        client_paths.clone(),
        format!("http://127.0.0.1:{}", hosted.port),
    );

    // A brand-new pure UI bundle appears on the client with no restart.
    write_plain_bundle(
        &plain_dir,
        "hello-bundle",
        "hello",
        b"export function mount() { return 'v1'; }",
        &[],
    );
    let report = client
        .bundles_install(
            pack_bundle_dir_to_oci_tar(&plain_dir).expect("pack"),
            &BTreeMap::new(),
        )
        .await
        .expect("install pure ui bundle");
    assert!(report.enabled, "no dangerous permissions: {report:?}");
    assert!(report.pending.is_empty(), "{report:?}");

    client.sync_bundles().await.expect("sync after install");
    let mods = client.current_modules();
    let hello = mods
        .iter()
        .find(|m| m.bundle == "hello-bundle" && m.module == "hello")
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
        .bundles_install(
            pack_bundle_dir_to_oci_tar(&plain_dir).expect("repack"),
            &BTreeMap::new(),
        )
        .await
        .expect("reinstall");
    assert!(report.enabled, "{report:?}");
    client.sync_bundles().await.expect("sync after reinstall");
    let mods = client.current_modules();
    let hello = mods
        .iter()
        .find(|m| m.bundle == "hello-bundle" && m.module == "hello")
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

    // A bundle declaring dangerous permissions installs disabled and never
    // reaches the client without explicit approval.
    let risky_dir = plain_dir.with_extension("risky");
    write_plain_bundle(
        &risky_dir,
        "risky-bundle",
        "risky",
        b"export function mount() {}",
        &["host_fs"],
    );
    let report = client
        .bundles_install(
            pack_bundle_dir_to_oci_tar(&risky_dir).expect("pack risky"),
            &BTreeMap::new(),
        )
        .await
        .expect("install risky bundle");
    assert!(
        !report.enabled,
        "unapproved bundle must not run: {report:?}"
    );
    assert_eq!(
        report.pending,
        BTreeMap::from([("risky".to_string(), vec![DangerousPermission::HostFs])])
    );
    client
        .sync_bundles()
        .await
        .expect("sync after risky install");
    assert!(
        !client
            .current_modules()
            .iter()
            .any(|m| m.bundle == "risky-bundle"),
        "pending bundle must not sync to the peer"
    );

    drop(client);
    drop(hosted);
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
    let _ = std::fs::remove_dir_all(&plain_dir);
    let _ = std::fs::remove_dir_all(&risky_dir);
}

/// The production loop: an independent client installs into the daemon and
/// an already-online `Client` learns about it purely from the sync loop's
/// `Changed` handling — no manual `sync_bundles()` call.
#[tokio::test(flavor = "multi_thread")]
async fn external_install_reaches_online_client_via_hot_reload_event() {
    let stamp = format!(
        "{}-{}",
        std::process::id(),
        ride_kernel::bundle::sha256_hex(b"runtime-bundle passive hotload")
    );
    let daemon_home = std::env::temp_dir().join(format!("ride-daemon-passive-{stamp}"));
    let client_home = std::env::temp_dir().join(format!("ride-client-passive-{stamp}"));
    let plain_dir = std::env::temp_dir().join(format!("ride-plain-passive-{stamp}"));
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
    let _ = std::fs::remove_dir_all(&plain_dir);
    std::fs::create_dir_all(&daemon_home).expect("daemon home");
    std::fs::create_dir_all(&client_home).expect("client home");
    let daemon_paths = RidePaths::new(&daemon_home);
    let client_paths = RidePaths::new(&client_home);

    let cfg = serde_json::json!({ "home": daemon_home.display().to_string() }).to_string();
    let hosted = ride_kernel::host::serve_wasm_daemon(
        Some(&cfg),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");
    let url = format!("http://127.0.0.1:{}", hosted.port);

    let client = Client::with_files(client_paths.clone(), url.clone());
    client.sync_bundles().await.expect("initial sync");
    let mut updates = client.modules_updated();

    let installer =
        ride_kernel::http_client::for_home(Some(url), &client_paths).expect("installer builds");
    write_plain_bundle(
        &plain_dir,
        "pushed-bundle",
        "pushed",
        b"export function mount() { return 'pushed'; }",
        &[],
    );
    let report = installer
        .bundles_install(
            pack_bundle_dir_to_oci_tar(&plain_dir).expect("pack"),
            &BTreeMap::new(),
        )
        .await
        .expect("external install");
    assert!(report.enabled, "{report:?}");

    let event = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let notice = updates.recv().await.expect("modules_updated stays open");
            if notice.reason == SyncReason::HotReload
                && notice.modules.iter().any(|m| m.bundle == "pushed-bundle")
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
        .find(|m| m.bundle == "pushed-bundle")
        .expect("event carries pushed bundle");
    let cache_dir = pushed.assets_dir.clone().expect("pushed assets unpacked");
    assert!(cache_dir.join(".assets-ready").is_file());
    assert!(
        client
            .current_modules()
            .iter()
            .any(|m| m.bundle == "pushed-bundle"),
        "peer inventory updated passively"
    );

    drop(client);
    drop(hosted);
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
    let _ = std::fs::remove_dir_all(&plain_dir);
}

fn publish_files_request(
    name: &str,
    module: &str,
    entry: &str,
    dangerous: &[&str],
) -> ride_kernel::bundle::BundlePublishRequest {
    use base64::Engine as _;
    let dangerous: Vec<serde_json::Value> =
        dangerous.iter().map(|d| serde_json::json!(d)).collect();
    let manifest = serde_json::json!({
        "name": name,
        "version": "0.2.0",
        "protocol": "0.2.0",
        "modules": [{
            "name": module,
            "version": "0.2.0",
            "phase": "extension",
            "wasm": "mod.wasm",
            "assets": "ui",
            "permissions": { "dangerous": dangerous },
        }],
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

/// Seed the daemon home with an installed essential `ride-std`, the one
/// bundle identity the kernel's publish door trusts as caller.
fn seed_essential_ride_std(daemon_home: &Path) {
    let paths = RidePaths::new(daemon_home);
    let dirs = ride_kernel::bundle::BundleDirs::new(&paths, "ride-std");
    std::fs::create_dir_all(dirs.code()).expect("essential code dir");
    let manifest = serde_json::json!({
        "name": "ride-std",
        "version": "0.2.0",
        "protocol": "0.2.0",
        "essential": true,
        "modules": [{
            "name": "ride-std-workspace",
            "version": "0.2.0",
            "phase": "core",
            "wasm": "ws.wasm",
            "permissions": { "dangerous": ["host_fs", "host_exec", "host_env", "host_net"] },
        }],
    });
    std::fs::write(dirs.code().join("bundle.json"), manifest.to_string())
        .expect("essential manifest");
    std::fs::write(dirs.code().join("ws.wasm"), listener_fixture_wasm()).expect("essential wasm");
    let mut state = ride_kernel::bundle::BundleState::new("ride-std", "0.2.0");
    state.module_approvals.insert(
        "ride-std-workspace".to_string(),
        vec![
            DangerousPermission::HostFs,
            DangerousPermission::HostExec,
            DangerousPermission::HostEnv,
            DangerousPermission::HostNet,
        ],
    );
    state.save(&dirs.state()).expect("essential state");
}

async fn wait_for_hot_reload(
    updates: &mut tokio::sync::broadcast::Receiver<BundleModulesUpdated>,
    bundle: &str,
) -> BundleModulesUpdated {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let notice = updates.recv().await.expect("modules_updated stays open");
            if notice.reason == SyncReason::HotReload
                && notice.modules.iter().any(|m| m.bundle == bundle)
            {
                return notice;
            }
        }
    })
    .await
    .expect("online client receives a passive HotReload")
}

/// Phase 2 loop: the agent-publish door (here driven host-side in the
/// daemon's own process, which is exactly the identity the guest tool's
/// emit ends up stamped with) publishes into a live daemon; the online
/// client picks a zero-danger bundle up passively, a dangerous bundle
/// waits disabled for the user's approval, and approving it — through the
/// ordinary peer door a shell uses — brings it live the same passive way.
#[tokio::test(flavor = "multi_thread")]
async fn agent_publish_reaches_online_client_and_waits_for_user_approval() {
    let stamp = format!(
        "{}-{}",
        std::process::id(),
        ride_kernel::bundle::sha256_hex(b"agent-publish-hotload")
    );
    let daemon_home = std::env::temp_dir().join(format!("ride-daemon-agentpub-{stamp}"));
    let client_home = std::env::temp_dir().join(format!("ride-client-agentpub-{stamp}"));
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
    std::fs::create_dir_all(&daemon_home).expect("daemon home");
    std::fs::create_dir_all(&client_home).expect("client home");
    seed_essential_ride_std(&daemon_home);
    let daemon_paths = RidePaths::new(&daemon_home);
    let client_paths = RidePaths::new(&client_home);

    let cfg = serde_json::json!({ "home": daemon_home.display().to_string() }).to_string();
    let hosted = ride_kernel::host::serve_wasm_daemon(
        Some(&cfg),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");
    let url = format!("http://127.0.0.1:{}", hosted.port);

    let client = Client::with_files(client_paths.clone(), url.clone());
    client.sync_bundles().await.expect("initial sync");
    let mut updates = client.modules_updated();
    let mut bundles_watch = client.bundles_stream();

    // Zero-danger `files` publish: live on the online client with no
    // restart and no manual sync.
    let bus = hosted.orchestrator.bus();
    let report = bus
        .publish_bundle_as(
            "ride-std",
            &publish_files_request(
                "agent-ui",
                "agent-ui-mod",
                "export function mount() { return 'agent'; }",
                &[],
            ),
        )
        .await
        .expect("agent publish of a zero-danger bundle");
    assert!(report.enabled, "{report:?}");
    assert!(report.pending.is_empty(), "{report:?}");
    let notice = wait_for_hot_reload(&mut updates, "agent-ui").await;
    let pushed = notice
        .modules
        .iter()
        .find(|m| m.bundle == "agent-ui")
        .expect("hot reload carries the published bundle");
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
            "ride-std",
            &publish_files_request(
                "agent-risky",
                "agent-risky-mod",
                "export function mount() {}",
                &["host_fs"],
            ),
        )
        .await
        .expect("agent publish of a dangerous bundle installs it pending");
    assert!(!report.enabled, "{report:?}");
    assert_eq!(
        report.pending,
        BTreeMap::from([(
            "agent-risky-mod".to_string(),
            vec![DangerousPermission::HostFs]
        )])
    );
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            {
                let current = bundles_watch.borrow();
                if let Some(list) = &*current
                    && let Some(view) = list.iter().find(|view| view.name == "agent-risky")
                {
                    assert!(!view.enabled, "{view:?}");
                    assert_eq!(
                        view.pending_modules,
                        BTreeMap::from([(
                            "agent-risky-mod".to_string(),
                            vec![DangerousPermission::HostFs]
                        )])
                    );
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
            .any(|m| m.bundle == "agent-risky"),
        "a pending bundle never reaches the peer inventory"
    );

    // The user approves through the ordinary shell door; the online client
    // picks the bundle up passively, still with no manual sync.
    let approver =
        ride_kernel::http_client::for_home(Some(url), &client_paths).expect("approver builds");
    let report = approver
        .bundles_set_enabled(
            "agent-risky",
            true,
            &BTreeMap::from([("agent-risky-mod".to_string(), vec!["host_fs".to_string()])]),
        )
        .await
        .expect("user approval enables the bundle");
    assert!(report.enabled, "{report:?}");
    let notice = wait_for_hot_reload(&mut updates, "agent-risky").await;
    assert!(
        notice
            .modules
            .iter()
            .any(|m| m.bundle == "agent-risky" && m.assets_dir.is_some()),
        "approved bundle syncs to the online peer"
    );

    drop(client);
    drop(hosted);
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
}

fn write_two_module_bundle(dir: &Path, bundle: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("mod.wasm"), listener_fixture_wasm()).unwrap();
    let module = |name: &str, part: &str, body: &str| {
        std::fs::create_dir_all(dir.join(format!("ui/{part}"))).unwrap();
        std::fs::write(dir.join(format!("ui/{part}/entry.js")), body).unwrap();
        serde_json::json!({
            "name": name,
            "version": "0.2.0",
            "phase": "extension",
            "wasm": "mod.wasm",
            "assets": format!("ui/{part}"),
        })
    };
    let manifest = serde_json::json!({
        "name": bundle,
        "version": "0.2.0",
        "protocol": "0.2.0",
        "modules": [
            module("mod-a", "a", "export function mount() { return 'a'; }"),
            module("mod-b", "b", "export function mount() { return 'b'; }"),
        ],
    });
    std::fs::write(dir.join("bundle.json"), manifest.to_string()).unwrap();
}

async fn start_daemon_and_client(
    stamp: &str,
) -> (
    std::path::PathBuf,
    std::path::PathBuf,
    ride_kernel::host::HostedWasmServer,
    Client,
    String,
) {
    let daemon_home = std::env::temp_dir().join(format!("ride-daemon-{stamp}"));
    let client_home = std::env::temp_dir().join(format!("ride-client-{stamp}"));
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
    std::fs::create_dir_all(&daemon_home).expect("daemon home");
    std::fs::create_dir_all(&client_home).expect("client home");
    let daemon_paths = RidePaths::new(&daemon_home);
    let client_paths = RidePaths::new(&client_home);
    let cfg = serde_json::json!({ "home": daemon_home.display().to_string() }).to_string();
    let hosted = ride_kernel::host::serve_wasm_daemon(
        Some(&cfg),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");
    let url = format!("http://127.0.0.1:{}", hosted.port);
    let client = Client::with_files(client_paths, url.clone());
    (daemon_home, client_home, hosted, client, url)
}

async fn wait_for_module_presence(
    updates: &mut tokio::sync::broadcast::Receiver<BundleModulesUpdated>,
    bundle: &str,
    module: &str,
    present: bool,
) -> BundleModulesUpdated {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let notice = updates.recv().await.expect("modules_updated stays open");
            let has_module = notice
                .modules
                .iter()
                .any(|m| m.bundle == bundle && m.module == module);
            let bundle_present = notice.modules.iter().any(|m| m.bundle == bundle);
            if notice.reason == SyncReason::HotReload && bundle_present && has_module == present {
                return notice;
            }
        }
    })
    .await
    .expect("online client receives a passive HotReload")
}

/// One module of a two-module bundle hot-syncs away and back: disabling it
/// removes only it from the online client, re-enabling returns it from the
/// same CAS cache entry, and neither direction restarts anything.
#[tokio::test(flavor = "multi_thread")]
async fn disabling_one_ui_module_hot_syncs_removal_and_return_without_restart() {
    let stamp = format!(
        "{}-{}",
        std::process::id(),
        ride_kernel::bundle::sha256_hex(b"module-toggle-hotload")
    );
    let plain_dir = std::env::temp_dir().join(format!("ride-toggle-bundle-{stamp}"));
    let _ = std::fs::remove_dir_all(&plain_dir);
    let (daemon_home, client_home, hosted, client, url) = start_daemon_and_client(&stamp).await;
    let client_paths = RidePaths::new(&client_home);
    client.sync_bundles().await.expect("initial sync");
    let mut updates = client.modules_updated();
    let mut bundles_watch = client.bundles_stream();
    let installer =
        ride_kernel::http_client::for_home(Some(url), &client_paths).expect("installer builds");

    write_two_module_bundle(&plain_dir, "toggle-bundle");
    let report = installer
        .bundles_install(
            pack_bundle_dir_to_oci_tar(&plain_dir).expect("pack two-module bundle"),
            &BTreeMap::new(),
        )
        .await
        .expect("install two-module bundle");
    assert!(report.enabled, "{report:?}");

    let notice = wait_for_module_presence(&mut updates, "toggle-bundle", "mod-a", true).await;
    let mod_a = notice
        .modules
        .iter()
        .find(|m| m.bundle == "toggle-bundle" && m.module == "mod-a")
        .expect("mod-a synced");
    let sha_before = mod_a
        .assets_sha256
        .clone()
        .expect("mod-a has an assets sha");
    let cache_before = mod_a.assets_dir.clone().expect("mod-a unpacked");
    assert!(
        notice
            .modules
            .iter()
            .any(|m| m.bundle == "toggle-bundle" && m.module == "mod-b"),
        "both modules arrive in the same sync"
    );

    // Disable one module through the ordinary peer door a shell uses.
    let report = installer
        .bundles_set_module_enabled("toggle-bundle", "mod-a", false, &[])
        .await
        .expect("disable mod-a");
    assert!(report.enabled, "the bundle itself stays on: {report:?}");
    let notice = wait_for_module_presence(&mut updates, "toggle-bundle", "mod-a", false).await;
    assert!(
        notice
            .modules
            .iter()
            .any(|m| m.bundle == "toggle-bundle" && m.module == "mod-b"),
        "the sibling module survives the hot sync"
    );
    assert!(
        client
            .current_modules()
            .iter()
            .all(|m| !(m.bundle == "toggle-bundle" && m.module == "mod-a")),
        "mod-a is gone from the peer inventory"
    );
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            {
                let current = bundles_watch.borrow();
                if let Some(list) = &*current
                    && let Some(view) = list.iter().find(|view| view.name == "toggle-bundle")
                    && view.disabled_modules.iter().any(|d| d == "mod-a")
                {
                    let view_a = view
                        .module_views
                        .iter()
                        .find(|m| m.name == "mod-a")
                        .expect("mod-a view");
                    assert!(!view_a.enabled, "{view_a:?}");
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
    .expect("bundles stream announces the disabled module");

    // Batch bundle disable switches every module off; enabling one module
    // independently restores just that module without touching its sibling,
    // and batch bundle enable brings the remaining module back.
    installer
        .bundles_set_enabled("toggle-bundle", false, &BTreeMap::new())
        .await
        .expect("disable all modules via bundle convenience");
    installer
        .bundles_set_module_enabled("toggle-bundle", "mod-a", true, &[])
        .await
        .expect("module can be turned on independently");
    let restored_notice =
        wait_for_module_presence(&mut updates, "toggle-bundle", "mod-a", true).await;
    assert!(
        restored_notice
            .modules
            .iter()
            .all(|m| !(m.bundle == "toggle-bundle" && m.module == "mod-b")),
        "mod-b remains off until re-enabled"
    );
    let restored = restored_notice
        .modules
        .iter()
        .find(|m| m.bundle == "toggle-bundle" && m.module == "mod-a")
        .expect("mod-a is back");
    assert_eq!(
        restored.assets_sha256.as_deref(),
        Some(sha_before.as_str()),
        "the restored module is the same CAS entry"
    );
    assert_eq!(
        restored.assets_dir.as_deref(),
        Some(cache_before.as_path()),
        "and therefore the same unpacked cache"
    );
    installer
        .bundles_set_enabled("toggle-bundle", true, &BTreeMap::new())
        .await
        .expect("batch re-enable restores remaining module");
    wait_for_module_presence(&mut updates, "toggle-bundle", "mod-b", true).await;

    drop(client);
    drop(hosted);
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
    let _ = std::fs::remove_dir_all(&plain_dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn zero_perm_module_syncs_while_risky_sibling_waits_and_approves_inline() {
    let stamp = format!(
        "{}-{}",
        std::process::id(),
        ride_kernel::bundle::sha256_hex(b"split-module-approval-hotload")
    );
    let split_dir = std::env::temp_dir().join(format!("ride-split-bundle-{stamp}"));
    let _ = std::fs::remove_dir_all(&split_dir);
    let (daemon_home, client_home, hosted, client, url) = start_daemon_and_client(&stamp).await;
    let client_paths = RidePaths::new(&client_home);
    client.sync_bundles().await.expect("initial sync");
    let mut updates = client.modules_updated();
    let installer =
        ride_kernel::http_client::for_home(Some(url), &client_paths).expect("installer builds");

    std::fs::create_dir_all(split_dir.join("ui/safe")).unwrap();
    std::fs::create_dir_all(split_dir.join("ui/risky")).unwrap();
    std::fs::write(
        split_dir.join("ui/safe/entry.js"),
        "export function mount() { return 'safe'; }",
    )
    .unwrap();
    std::fs::write(
        split_dir.join("ui/risky/entry.js"),
        "export function mount() { return 'risky'; }",
    )
    .unwrap();
    std::fs::write(split_dir.join("mod.wasm"), listener_fixture_wasm()).unwrap();
    let split_manifest = serde_json::json!({
        "name": "split-bundle",
        "version": "0.2.0",
        "protocol": "0.2.0",
        "modules": [
            {
                "name": "safe-mod",
                "version": "0.2.0",
                "phase": "extension",
                "wasm": "mod.wasm",
                "assets": "ui/safe",
            },
            {
                "name": "risky-mod",
                "version": "0.2.0",
                "phase": "extension",
                "permissions": { "dangerous": ["host_fs"] },
                "wasm": "mod.wasm",
                "assets": "ui/risky",
            },
        ],
    });
    std::fs::write(split_dir.join("bundle.json"), split_manifest.to_string()).unwrap();
    let split_report = installer
        .bundles_install(
            pack_bundle_dir_to_oci_tar(&split_dir).expect("pack split"),
            &BTreeMap::new(),
        )
        .await
        .expect("partial-approval install succeeds");
    assert!(split_report.enabled, "{split_report:?}");
    assert_eq!(
        split_report.pending,
        BTreeMap::from([("risky-mod".to_string(), vec![DangerousPermission::HostFs])])
    );
    wait_for_module_presence(&mut updates, "split-bundle", "safe-mod", true).await;
    assert!(
        client
            .current_modules()
            .iter()
            .all(|m| !(m.bundle == "split-bundle" && m.module == "risky-mod")),
        "risky-mod stays pending and unsynced"
    );
    let inline_approved = installer
        .bundles_set_module_enabled("split-bundle", "risky-mod", true, &["host_fs".to_string()])
        .await
        .expect("inline module approve succeeds");
    assert!(inline_approved.pending.is_empty(), "{inline_approved:?}");
    wait_for_module_presence(&mut updates, "split-bundle", "risky-mod", true).await;

    drop(client);
    drop(hosted);
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
    let _ = std::fs::remove_dir_all(&split_dir);
}
