//! End-to-end: a plain bundle directory packed with the kernel's production
//! packer installs into a running daemon and reaches a connected client with
//! no restart — the runtime-create-bundle loop, minus the agent tool that
//! drives it (Phase 2).

use std::path::Path;

use ride_client::{Client, SyncReason};
use ride_kernel::DangerousPermission;
use ride_kernel::RidePaths;
use ride_kernel::bundle::pack_bundle_dir_to_oci_tar;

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
        "version": "0.1.0",
        "protocol": "0.1.0",
        "permissions": { "dangerous": dangerous },
        "modules": [{
            "name": module,
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "ui": {
                "mode": "esm",
                "entry": "ui/entry.js",
                "assets": "ui",
                "routes": [{ "path": "/hello", "title": "Hello", "placement": "sidebar" }],
            },
        }],
    });
    std::fs::write(dir.join("bundle.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.join("ui/entry.js"), entry_content).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_installed_pure_ui_bundle_syncs_without_restart_and_respects_approval() {
    if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
        return;
    }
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
        None,
        Some(&cfg),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");

    let client = Client::with_syncing_files(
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
        .bundles_install(pack_bundle_dir_to_oci_tar(&plain_dir).expect("pack"), &[])
        .await
        .expect("install pure ui bundle");
    assert!(report.enabled, "no dangerous permissions: {report:?}");
    assert!(report.pending.is_empty(), "{report:?}");

    client.sync_bundles().await.expect("sync after install");
    let ui = client.current_ui_modules();
    let hello = ui
        .iter()
        .find(|m| m.bundle == "hello-bundle" && m.module == "hello")
        .expect("hello UI module synced from runtime install");
    let first_sha = hello.ui_sha256.clone().expect("hello has ui sha");
    let cache_dir = hello.cache_dir.clone().expect("hello unpacked to cache");
    assert!(cache_dir.join(".ui-ready").is_file());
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
        .bundles_install(pack_bundle_dir_to_oci_tar(&plain_dir).expect("repack"), &[])
        .await
        .expect("reinstall");
    assert!(report.enabled, "{report:?}");
    client.sync_bundles().await.expect("sync after reinstall");
    let ui = client.current_ui_modules();
    let hello = ui
        .iter()
        .find(|m| m.bundle == "hello-bundle" && m.module == "hello")
        .expect("hello still synced");
    assert_ne!(
        hello.ui_sha256.as_deref(),
        Some(first_sha.as_str()),
        "ui content change must move the cache key"
    );
    let cache_dir = hello.cache_dir.clone().expect("hello cache dir");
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
            .current_ui_modules()
            .iter()
            .any(|m| m.bundle == "risky-bundle"),
        "pending bundle must not sync to the client"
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
    if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
        return;
    }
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
        None,
        Some(&cfg),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");
    let url = format!("http://127.0.0.1:{}", hosted.port);

    let client = Client::with_syncing_files(client_paths.clone(), url.clone());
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
        .bundles_install(pack_bundle_dir_to_oci_tar(&plain_dir).expect("pack"), &[])
        .await
        .expect("external install");
    assert!(report.enabled, "{report:?}");

    let event = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let notice = updates.recv().await.expect("modules_updated stays open");
            if notice.reason == SyncReason::HotReload
                && notice
                    .ui_modules
                    .iter()
                    .any(|m| m.bundle == "pushed-bundle")
            {
                return notice;
            }
        }
    })
    .await
    .expect("online client receives passive HotReload without manual sync");
    let pushed = event
        .ui_modules
        .iter()
        .find(|m| m.bundle == "pushed-bundle")
        .expect("event carries pushed bundle");
    let cache_dir = pushed.cache_dir.clone().expect("pushed ui unpacked");
    assert!(cache_dir.join(".ui-ready").is_file());
    assert!(
        client
            .current_ui_modules()
            .iter()
            .any(|m| m.bundle == "pushed-bundle"),
        "client inventory updated passively"
    );

    drop(client);
    drop(hosted);
    let _ = std::fs::remove_dir_all(&daemon_home);
    let _ = std::fs::remove_dir_all(&client_home);
    let _ = std::fs::remove_dir_all(&plain_dir);
}
