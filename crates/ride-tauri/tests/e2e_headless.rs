use std::sync::Arc;

use ride_kernel::zenoh_net::resolve_confined_file;
use ride_kernel::{KernelConfig, KernelRuntime, ModuleSyncState, RidePaths};
use ride_tauri_lib::commands::HostState;
use ride_tauri_lib::ext_host::{TauriHostExtension, TauriWebRegistry};

#[test]
fn host_state_tracks_window_dedup_and_suspend_flush() {
    let state = HostState::default();
    let initial = state.boot_status_snapshot();
    assert!(!initial.ready);
    assert!(!initial.connection_ready);
    assert_eq!(initial.module_sync, ModuleSyncState::Connecting);

    // Window state deduplication emits only on real (fullscreen, maximized) transitions.
    assert!(state.record_window_state(false, false));
    assert!(!state.record_window_state(false, false));
    assert!(state.record_window_state(true, false));

    // Flushing without a connected peer is a safe no-op.
    state.flush_on_suspend();
    state.reconnect_if_ready();
}

#[tokio::test(flavor = "multi_thread")]
async fn host_state_connects_peer_and_reports_http_url() {
    let tmp = std::env::temp_dir().join(format!("ride-tauri-e2e-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::remove_dir_all(&tmp);
    let paths = RidePaths::new(&tmp);

    let peer =
        KernelRuntime::start(KernelConfig::peer("http://127.0.0.1:1").with_paths(paths.clone()))
            .await
            .unwrap();
    let state = HostState::default();
    state.replace_peer(peer, Arc::new(TauriWebRegistry::new()));
    let snap = state.boot_status_snapshot();
    assert!(snap.ready);
    assert_eq!(snap.url, "http://127.0.0.1:1");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn resolve_confined_file_enforces_sandbox_and_rejects_traversal() {
    let tmp = std::env::temp_dir().join(format!("ride-confined-{}", uuid::Uuid::new_v4()));
    let media_dir = tmp.join("agent-1/media");
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::write(media_dir.join("clip.mp4"), b"video-bytes").unwrap();
    std::fs::write(tmp.join("secret.txt"), b"secret").unwrap();

    let ok = resolve_confined_file(&tmp, "agent-1/media/clip.mp4").expect("valid file resolves");
    assert_eq!(std::fs::read(&ok).unwrap(), b"video-bytes");
    assert_eq!(
        resolve_confined_file(&tmp, "agent-1/../../secret.txt")
            .unwrap_err()
            .as_u16(),
        403
    );
    assert_eq!(
        resolve_confined_file(&tmp, "/etc/passwd")
            .unwrap_err()
            .as_u16(),
        403
    );
    assert_eq!(
        resolve_confined_file(&tmp, "agent-1/media/missing.mp4")
            .unwrap_err()
            .as_u16(),
        404
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

fn load_hello_fixture_wasm() -> Vec<u8> {
    let fixture_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../ride-kernel/tests/fixtures/hello-module");
    let artifact = fixture_dir.join("target/wasm32-wasip3/release/hello_module.wasm");
    if !artifact.is_file() {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&fixture_dir)
            .env("CARGO_TARGET_DIR", fixture_dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip3"])
            .output()
            .expect("cargo builds hello-module");
        assert!(
            output.status.success(),
            "hello-module failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).expect("read hello_module.wasm")
}

#[tokio::test(flavor = "multi_thread")]
async fn central_without_ride_std_reaches_connection_ready_and_assigns_module_origin() {
    let wasm_bytes = load_hello_fixture_wasm();

    let base_tmp = std::env::temp_dir().join(format!("ride-tauri-nostd-{}", uuid::Uuid::new_v4()));
    let central_home = base_tmp.join("central");
    let peer_home = base_tmp.join("peer");
    let seed_src = base_tmp.join("seed");
    std::fs::create_dir_all(&central_home).unwrap();
    std::fs::create_dir_all(&peer_home).unwrap();
    std::fs::create_dir_all(seed_src.join("ui")).unwrap();

    let manifest = serde_json::json!({
        "id": "local/custom-notes",
        "version": "0.1.0",
        "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
        "wasm": "notes.wasm",
        "assets": "ui",
        "listens": [
            "local/custom-notes#rpc"
        ]
    });
    std::fs::write(seed_src.join("module.json"), manifest.to_string()).unwrap();
    std::fs::write(seed_src.join("notes.wasm"), &wasm_bytes).unwrap();
    std::fs::write(seed_src.join("ui/index.html"), b"<html>notes</html>").unwrap();

    let central_paths = RidePaths::new(&central_home);
    let peer_paths = RidePaths::new(&peer_home);
    ride_kernel::module::seed_module_from_dir(&central_paths, &seed_src)
        .expect("seed custom module");

    let hosted = KernelRuntime::start(
        KernelConfig::central(&central_home)
            .with_bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0))),
    )
    .await
    .expect("central starts");
    let port = hosted.port().unwrap();
    central_paths
        .copy_local_auth_to(&peer_paths)
        .expect("copy local auth");
    let registry = Arc::new(TauriWebRegistry::new());
    let ext = Arc::new(TauriHostExtension::new(Arc::clone(&registry)));
    let peer = KernelRuntime::start(
        KernelConfig::peer(format!("http://127.0.0.1:{port}"))
            .with_paths(peer_paths)
            .with_extensions(vec![ext]),
    )
    .await
    .expect("peer starts");
    let mut conn_rx = peer.connection_state();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !conn_rx.borrow().is_ready() {
            conn_rx
                .changed()
                .await
                .expect("connection_state watch open");
        }
    })
    .await
    .expect("peer reaches connected state without ride-std");

    let state = HostState::default();
    state.replace_peer(peer.clone(), registry);
    let snap = state.boot_status_snapshot();
    assert!(snap.ready);
    assert!(snap.connection_ready);

    let modules = peer.current_modules();
    assert_eq!(modules.len(), 1);
    let sk = ride_kernel::storage_key("local/custom-notes");
    assert_eq!(
        modules[0].central_origin_url.as_deref(),
        Some(format!("http://{sk}.localhost:{port}").as_str())
    );
    assert!(modules[0].peer_origin_url.is_some());

    drop(state);
    drop(peer);
    drop(hosted);
    let _ = std::fs::remove_dir_all(&base_tmp);
}
