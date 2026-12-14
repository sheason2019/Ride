#[path = "../../ride-kernel/tests/common/oci_tar.rs"]
#[allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]
mod oci_tar;

use oci_tar::{oci_tar_bytes, ui_layer, wasm_layer};
use std::path::Path;
use std::time::Duration;

use ride_client::{BundleModulesUpdated, BundleSyncState, Client, SyncReason};
use ride_kernel::host::{RidePaths, serve_wasm_daemon};
use serde_json::json;
use tempfile::TempDir;

fn hello_fixture_wasm() -> Vec<u8> {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../ride-kernel/tests/fixtures/hello-bundle");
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
            sources.iter().any(|src| {
                std::fs::metadata(src)
                    .and_then(|m| m.modified())
                    .is_ok_and(|t| t > built)
            })
        }
        Err(_) => true,
    };
    if stale {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .output()
            .expect("cargo runs for hello-bundle");
        assert!(
            output.status.success(),
            "hello-bundle failed to build:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).expect("read hello_bundle.wasm")
}

fn with_wasm_custom_section(wasm: &[u8], tag: &[u8]) -> Vec<u8> {
    let mut out = wasm.to_vec();
    let name = b"ride.test.tag";
    let mut payload = Vec::with_capacity(1 + name.len() + tag.len());
    payload.push(name.len() as u8);
    payload.extend_from_slice(name);
    payload.extend_from_slice(tag);

    out.push(0x00);
    // LEB128 u32 length
    let mut len = payload.len();
    loop {
        let mut byte = (len & 0x7f) as u8;
        len >>= 7;
        if len != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
    out.extend_from_slice(&payload);
    out
}

fn build_hot_bundle_tar(
    version: &str,
    wasm_bytes: &[u8],
    ui_script: &str,
    capabilities: &[&str],
) -> Vec<u8> {
    let manifest = json!({
        "name": "hot-client-bundle",
        "version": version,
        "protocol": "0.1.0",
        "modules": [
            {
                "name": "hot-client-mod",
                "version": version,
                "target": "client",
                "phase": "extension",
                "wasm": "hot_client_mod.wasm",
                "ui": {
                    "trust": "sandboxed",
                    "mode": "esm",
                    "assets": "ui",
                    "entry": "ui/entry.js",
                    "capabilities": capabilities,
                    "routes": [
                        { "path": "/main", "title": "Hot Main", "placement": "sidebar", "is_default": true }
                    ]
                }
            }
        ]
    })
    .to_string();
    oci_tar_bytes(
        &manifest,
        &[
            wasm_layer(
                "hot_client_mod.wasm",
                wasm_bytes,
                "client",
                "hot-client-mod",
            ),
            ui_layer(
                "ui",
                &[("entry.js", ui_script.as_bytes())],
                "hot-client-mod",
            ),
        ],
    )
}

async fn recv_matching(
    rx: &mut tokio::sync::broadcast::Receiver<BundleModulesUpdated>,
    mut pred: impl FnMut(&BundleModulesUpdated) -> bool,
) -> BundleModulesUpdated {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !left.is_zero(),
            "timed out waiting for BundleModulesUpdated"
        );
        let item = tokio::time::timeout(left, rx.recv())
            .await
            .expect("timeout receiving update")
            .expect("broadcast open");
        if pred(&item) {
            return item;
        }
    }
}

async fn wait_initial_connect(
    client: &Client,
    updates_rx: &mut tokio::sync::broadcast::Receiver<BundleModulesUpdated>,
) {
    let mut conn_rx = client.connection_state();
    if client.applied_generation() == 0 {
        let init = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match updates_rx.try_recv() {
                    Ok(u) if u.reason == SyncReason::InitialConnect => return u,
                    Ok(_) => continue,
                    Err(_) => {
                        if client.applied_generation() >= 1 && client.connection_ready() {
                            return BundleModulesUpdated {
                                generation: client.applied_generation(),
                                reason: SyncReason::InitialConnect,
                                changed_bundles: Vec::new(),
                                ui_modules: client.current_ui_modules(),
                                tui_modules: client.current_tui_modules(),
                                client_modules: client.current_client_modules(),
                                warning: None,
                            };
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
            }
        })
        .await
        .expect("timed out waiting for InitialConnect");
        assert!(init.generation >= 1);
    }
    while !client.connection_ready() {
        conn_rx.changed().await.unwrap();
    }
    assert!(client.applied_generation() >= 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_hot_swap_keeps_websocket_connected_and_emits_structured_updates() {
    let daemon_home = TempDir::new().unwrap();
    let client_home = TempDir::new().unwrap();
    let admin_home = TempDir::new().unwrap();
    let cfg = json!({ "home": daemon_home.path(), "config": {} }).to_string();
    let server = serve_wasm_daemon(Some(&cfg), "127.0.0.1:0".parse().unwrap())
        .await
        .expect("daemon starts");
    let daemon_paths = RidePaths::new(daemon_home.path());
    let client_paths = RidePaths::new(client_home.path());
    let admin_paths = RidePaths::new(admin_home.path());
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).unwrap();
    std::fs::copy(daemon_paths.jwt_key(), admin_paths.jwt_key()).unwrap();

    let client = Client::with_files(client_paths, format!("http://127.0.0.1:{}", server.port));
    let mut updates_rx = client.modules_updated();
    wait_initial_connect(&client, &mut updates_rx).await;
    let admin = Client::with_files(admin_paths, format!("http://127.0.0.1:{}", server.port));

    // Track connection state transitions from here on: hot-swap must NEVER drop the WebSocket!
    let mut conn_rx = client.connection_state();
    let conn_guard = tokio::spawn(async move {
        while conn_rx.changed().await.is_ok() {
            let state = conn_rx.borrow().clone();
            assert!(
                matches!(state, ride_client::ConnectionState::Connected { .. }),
                "connection dropped during hot-swap: {state:?}"
            );
        }
    });

    let base_wasm = hello_fixture_wasm();
    let wasm_v1 = with_wasm_custom_section(&base_wasm, b"v1");
    let wasm_v2 = with_wasm_custom_section(&base_wasm, b"v2");

    // 1. Install v1 from remote peer (admin) -> client receives HotReload purely over WebSocket!
    let archive_v1 = build_hot_bundle_tar(
        "0.1.0",
        &wasm_v1,
        "export const ver = 1;",
        &["context.read"],
    );
    admin
        .bundles_install(archive_v1.clone(), &Default::default())
        .await
        .unwrap();
    let ev1 = recv_matching(&mut updates_rx, |u| {
        u.reason == SyncReason::HotReload
            && u.changed_bundles.iter().any(|b| b == "hot-client-bundle")
    })
    .await;
    assert_eq!(ev1.ui_modules.len(), 1);
    assert!(
        ev1.warning.is_none(),
        "unexpected warning: {:?}",
        ev1.warning
    );
    assert_eq!(ev1.client_modules.len(), 1);
    let sha_v1 = ev1.ui_modules[0].ui_sha256.clone().unwrap();
    let wasm_sha_v1 = ev1.client_modules[0].sha256.clone();

    // 2. Upgrade in-place to v2 (new wasm + new UI + added capability) -> generation increments, new ui_sha256.
    let archive_v2 = build_hot_bundle_tar(
        "0.2.0",
        &wasm_v2,
        "export const ver = 2;",
        &["context.read", "topic:read:shared.*"],
    );
    admin
        .bundles_install(archive_v2, &Default::default())
        .await
        .unwrap();
    let ev2 = recv_matching(&mut updates_rx, |u| {
        u.reason == SyncReason::HotReload && u.generation > ev1.generation
    })
    .await;
    assert!(
        ev2.warning.is_none(),
        "unexpected warning: {:?}",
        ev2.warning
    );
    assert_eq!(ev2.ui_modules.len(), 1);
    assert_eq!(ev2.client_modules.len(), 1);
    let sha_v2 = ev2.ui_modules[0].ui_sha256.clone().unwrap();
    assert_ne!(sha_v1, sha_v2);
    assert_ne!(wasm_sha_v1, ev2.client_modules[0].sha256);
    assert!(
        ev2.ui_modules[0]
            .ui
            .capabilities
            .contains(&"topic:read:shared.*".to_string())
    );
    assert!(
        ev2.client_modules[0]
            .capabilities
            .contains(&"topic:read:shared.*".to_string())
    );

    // 3. Downgrade back to v1 via local client -> Manual sync + generation deduplication (no duplicate HotReload).
    client
        .bundles_install(archive_v1, &Default::default())
        .await
        .unwrap();
    let ev3 = recv_matching(&mut updates_rx, |u| {
        u.reason == SyncReason::Manual && u.generation > ev2.generation
    })
    .await;
    assert!(
        ev3.warning.is_none(),
        "unexpected warning: {:?}",
        ev3.warning
    );
    assert_eq!(
        ev3.ui_modules[0].ui_sha256.as_deref(),
        Some(sha_v1.as_str())
    );
    assert_eq!(ev3.client_modules[0].sha256, wasm_sha_v1);

    // 4. Failed install while running -> does NOT break ConnectionState or existing modules!
    let err = admin
        .bundles_install(b"corrupt-archive-bytes".to_vec(), &Default::default())
        .await
        .expect_err("corrupt archive rejected");
    assert!(!err.to_string().is_empty());
    assert!(client.connection_ready());
    let sync_now = client.sync_state().borrow().clone();
    assert!(
        matches!(sync_now, BundleSyncState::Ready { .. }),
        "unexpected sync state after failed install: {sync_now:?}"
    );
    assert_eq!(client.current_client_modules().len(), 1);
    assert_eq!(client.current_ui_modules().len(), 1);

    // 5. Disable & re-enable & remove from admin -> client hot-reloads over WebSocket.
    admin
        .bundles_set_enabled("hot-client-bundle", false, &Default::default())
        .await
        .unwrap();
    let ev4 = recv_matching(&mut updates_rx, |u| {
        u.reason == SyncReason::HotReload && u.generation > ev3.generation
    })
    .await;
    assert!(ev4.ui_modules.is_empty());

    admin
        .bundles_set_enabled("hot-client-bundle", true, &Default::default())
        .await
        .unwrap();
    let ev5 = recv_matching(&mut updates_rx, |u| {
        u.reason == SyncReason::HotReload && u.generation > ev4.generation
    })
    .await;
    assert_eq!(ev5.ui_modules.len(), 1);

    admin
        .bundles_remove("hot-client-bundle", true)
        .await
        .unwrap();
    let ev6 = recv_matching(&mut updates_rx, |u| {
        u.reason == SyncReason::HotReload && u.generation > ev5.generation
    })
    .await;
    assert!(ev6.ui_modules.is_empty());
    assert!(client.connection_ready());

    conn_guard.abort();
}
