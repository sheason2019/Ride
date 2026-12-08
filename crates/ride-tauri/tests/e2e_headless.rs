use std::path::PathBuf;
use std::sync::Arc;

use ride_client::{
    BundleSyncState, Client, MODULE_HTTP_CHANNEL, MODULE_RPC_CHANNEL, ModuleAddress,
    ScopedHttpRequest, SyncedUiModule,
};
use ride_kernel::RidePaths;
use ride_kernel::wasm::ModuleUiManifest;
use ride_tauri_lib::commands::HostState;
use ride_tauri_lib::commands::ext::{dispatch_module_ext_http, dispatch_module_rpc};
use ride_tauri_lib::protocol::media_proxy::{MediaResolver, start_media_proxy};
use ride_tauri_lib::protocol::mod_scheme::handle_mod_request_with_modules;
use tauri::http::{Request, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn raw_http(port: u16, req: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect loopback proxy");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    stream.read_to_end(&mut out).await.unwrap();
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn host_state_tracks_window_dedup_and_suspend_flush() {
    let state = HostState::default();
    let initial = state.boot_status_snapshot();
    assert!(!initial.ready);
    assert!(!initial.connection_ready);
    assert_eq!(initial.bundle_sync, BundleSyncState::Connecting);

    // Window state deduplication emits only on real (fullscreen, maximized) transitions.
    assert!(state.record_window_state(false, false));
    assert!(!state.record_window_state(false, false));
    assert!(state.record_window_state(true, false));

    // Flushing without a connected client is a safe no-op.
    state.flush_on_suspend();
    state.reconnect_if_ready();
}

#[tokio::test(flavor = "multi_thread")]
async fn host_state_connects_client_serves_staged_mod_ui_and_flushes() {
    let tmp = std::env::temp_dir().join(format!("ride-tauri-e2e-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::remove_dir_all(&tmp);
    let paths = RidePaths::new(&tmp);
    let ui_cache = tmp.join("ui-cache/persona");
    std::fs::create_dir_all(&ui_cache).unwrap();
    std::fs::write(ui_cache.join("entry.js"), b"export function mount() {}").unwrap();

    let client = Client::with_files(paths.clone(), "http://127.0.0.1:1");
    let state = HostState::default();
    state.replace_client(client);
    let snap = state.boot_status_snapshot();
    assert!(snap.ready);
    assert_eq!(snap.url, "http://127.0.0.1:1");

    // Serve cached ESM entry via ride-mod:// and reject traversal outside module cache.
    let ui: ModuleUiManifest = serde_json::from_str(
        r#"{
            "trust": "trusted",
            "mode": "esm",
            "assets": "ui/persona",
            "entry": "ui/persona/entry.js",
            "capabilities": ["context.read", "ext_http:self"],
            "routes": [{ "path": "/persona", "title": "Persona", "placement": "hidden" }]
        }"#,
    )
    .unwrap();
    let mods = vec![SyncedUiModule {
        bundle: "ride-std".into(),
        module: "ride-std-persona".into(),
        version: "0.1.0".into(),
        ui,
        ui_sha256: Some("a".repeat(64)),
        cache_dir: Some(ui_cache.clone()),
    }];

    let ok_req = Request::builder()
        .uri("ride-mod://ride-std/ride-std-persona/entry.js")
        .body(Vec::new())
        .unwrap();
    let ok_resp = handle_mod_request_with_modules(&paths, &mods, &ok_req);
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(ok_resp.body(), b"export function mount() {}");

    let evil_req = Request::builder()
        .uri("ride-mod://ride-std/ride-std-persona/../secret.txt")
        .body(Vec::new())
        .unwrap();
    let evil_resp = handle_mod_request_with_modules(&paths, &mods, &evil_req);
    assert_eq!(evil_resp.status(), StatusCode::FORBIDDEN);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn media_proxy_e2e_enforces_token_readonly_and_byte_ranges() {
    let tmp = std::env::temp_dir().join(format!("ride-proxy-e2e-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(tmp.join("agent-1/media")).unwrap();
    let payload = b"0123456789abcdefghijklmnopqrstuvwxyz";
    std::fs::write(tmp.join("agent-1/media/clip.mp4"), payload).unwrap();

    let root = tmp.clone();
    let resolver: MediaResolver = Arc::new(move |scope, rel| {
        let root = root.clone();
        Box::pin(async move {
            let p = root.join(scope).join(rel);
            p.is_file().then_some(p)
        })
    });
    let server = start_media_proxy(resolver).expect("start loopback proxy");
    let port: u16 = server
        .info
        .base_url
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let token = server.info.token.clone();

    let state = HostState::default();
    state.set_media_proxy(server);
    assert_eq!(
        state.media_proxy_info().map(|i| i.token),
        Some(token.clone())
    );

    // 1. Missing token -> 401
    let unauth = raw_http(
        port,
        &format!("GET /agent-1/media/clip.mp4 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(unauth.starts_with("HTTP/1.1 401"));

    // 2. Non-readonly method -> 405
    let post = raw_http(
        port,
        &format!("POST /agent-1/media/clip.mp4?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(post.starts_with("HTTP/1.1 405"));

    // 3. Valid Range -> 206 Partial Content
    let partial = raw_http(
        port,
        &format!(
            "GET /agent-1/media/clip.mp4?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nRange: bytes=10-15\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(partial.starts_with("HTTP/1.1 206 Partial Content"));
    assert!(partial.contains("Content-Range: bytes 10-15/36"));
    assert!(partial.ends_with("abcdef"));

    // 4. Out-of-bounds Range -> 416 Range Not Satisfiable
    let oob = raw_http(
        port,
        &format!(
            "GET /agent-1/media/clip.mp4?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nRange: bytes=999-1000\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(oob.starts_with("HTTP/1.1 416 Range Not Satisfiable"));
    assert!(oob.contains("Content-Range: bytes */36"));

    let _ = std::fs::remove_dir_all(&tmp);
}

fn load_hello_fixture_wasm() -> Vec<u8> {
    let fixture_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../ride-kernel/tests/fixtures/hello-bundle");
    let artifact = fixture_dir.join("target/wasm32-wasip2/release/hello_bundle.wasm");
    if !artifact.is_file() {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&fixture_dir)
            .env("CARGO_TARGET_DIR", fixture_dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .output()
            .expect("cargo builds hello-bundle");
        assert!(
            output.status.success(),
            "hello-bundle failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).expect("read hello_bundle.wasm")
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_without_ride_std_reaches_connection_ready_and_enforces_scoped_ipc() {
    if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
        return;
    }

    let wasm_bytes = load_hello_fixture_wasm();

    let base_tmp = std::env::temp_dir().join(format!("ride-tauri-nostd-{}", uuid::Uuid::new_v4()));
    let daemon_home = base_tmp.join("daemon");
    let client_home = base_tmp.join("client");
    let seed_src = base_tmp.join("seed");
    std::fs::create_dir_all(&daemon_home).unwrap();
    std::fs::create_dir_all(&client_home).unwrap();
    std::fs::create_dir_all(seed_src.join("ui")).unwrap();

    let manifest = serde_json::json!({
        "name": "custom-notes",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "modules": [{
            "name": "notes-mod",
            "version": "0.1.0",
            "target": "kernel",
            "phase": "extension",
            "wasm": "notes.wasm",
            "listens": [MODULE_HTTP_CHANNEL, MODULE_RPC_CHANNEL],
            "ui": {
                "trust": "sandboxed",
                "mode": "iframe",
                "assets": "ui",
                "entry": "ui/index.html",
                "capabilities": ["ext_http:self", "rpc:self"],
                "routes": [{
                    "path": "/notes",
                    "title": "Notes",
                    "title_i18n": { "zh": "笔记" },
                    "placement": "sidebar",
                    "order": 10,
                    "is_default": true
                }]
            }
        }]
    });
    std::fs::write(seed_src.join("bundle.json"), manifest.to_string()).unwrap();
    std::fs::write(seed_src.join("notes.wasm"), &wasm_bytes).unwrap();
    std::fs::write(seed_src.join("ui/index.html"), b"<html>notes</html>").unwrap();

    let daemon_paths = RidePaths::new(&daemon_home);
    let client_paths = RidePaths::new(&client_home);
    ride_kernel::bundle::seed_bundle_from_dir(&daemon_paths, &seed_src)
        .expect("seed custom bundle");

    let cfg = serde_json::json!({ "home": daemon_home.display().to_string() }).to_string();
    let hosted = ride_kernel::host::serve_wasm_daemon(
        None,
        Some(&cfg),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("daemon starts");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");
    let client = Client::with_files(client_paths, format!("http://127.0.0.1:{}", hosted.port));
    let mut conn_rx = client.connection_state();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !conn_rx.borrow().is_ready() {
            conn_rx
                .changed()
                .await
                .expect("connection_state watch open");
        }
    })
    .await
    .expect("client reaches connected state without ride-std");

    let state = HostState::default();
    state.replace_client(client.clone());
    let snap = state.boot_status_snapshot();
    assert!(snap.ready);
    assert!(snap.connection_ready);
    assert_eq!(snap.ui_module_count, 1);

    let ui_modules = client.current_ui_modules();
    let self_addr = ModuleAddress::new("custom-notes", "notes-mod");
    let other_addr = ModuleAddress::new("other-bundle", "other-mod");

    // Authorized self-scoped HTTP + RPC dispatch end-to-end without ride-std.
    let http_reply = dispatch_module_ext_http(
        &client,
        &ui_modules,
        &self_addr,
        &self_addr,
        ScopedHttpRequest {
            method: "GET".into(),
            path: "/ping".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        },
    )
    .await
    .expect("authorized self ext_http succeeds");
    assert_eq!(http_reply.status, 200);
    assert_eq!(http_reply.body["caller_bundle"], "custom-notes");
    assert_eq!(http_reply.body["caller_module"], "notes-mod");
    assert_eq!(http_reply.body["request"]["path"], "/ping");

    let rpc_reply = dispatch_module_rpc(
        &client,
        &ui_modules,
        &self_addr,
        &self_addr,
        None,
        serde_json::json!({ "op": "hello" }),
    )
    .await
    .expect("authorized self module_rpc succeeds");
    assert_eq!(rpc_reply["caller_bundle"], "custom-notes");
    assert_eq!(rpc_reply["caller_module"], "notes-mod");
    assert_eq!(rpc_reply["request"]["op"], "hello");

    // Unauthorized cross-module targets must return 403.
    let denied_http = dispatch_module_ext_http(
        &client,
        &ui_modules,
        &self_addr,
        &other_addr,
        ScopedHttpRequest {
            method: "GET".into(),
            path: "/secret".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        },
    )
    .await
    .expect_err("unauthorized cross-module ext_http must fail");
    assert_eq!(denied_http.status, Some(403));

    let denied_rpc = dispatch_module_rpc(
        &client,
        &ui_modules,
        &self_addr,
        &other_addr,
        None,
        serde_json::json!({ "op": "steal" }),
    )
    .await
    .expect_err("unauthorized cross-module module_rpc must fail");
    assert_eq!(denied_rpc.status, Some(403));

    drop(state);
    drop(client);
    drop(hosted);
    let _ = std::fs::remove_dir_all(&base_tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn ride_std_lifecycle_dynamic_ui_modules_rpc_stream_and_disable_fallback() {
    if std::env::var_os("RIDE_BUNDLE_DIR").is_some() {
        return;
    }
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let staged_dir = workspace.join("target/wasm32-wasip2/release");
    if !staged_dir.join("bundle.json").is_file()
        || !staged_dir.join("ride_std_client.wasm").is_file()
        || !staged_dir.join("ui/chat/index.html").is_file()
    {
        // Staged ride-std artifacts aren't built yet when running bare unit tests.
        return;
    }

    let base_tmp = std::env::temp_dir().join(format!("ride-tauri-std-{}", uuid::Uuid::new_v4()));
    let daemon_home = base_tmp.join("daemon");
    let client_home = base_tmp.join("client");
    std::fs::create_dir_all(&daemon_home).unwrap();
    std::fs::create_dir_all(&client_home).unwrap();

    let daemon_paths = RidePaths::new(&daemon_home);
    let client_paths = RidePaths::new(&client_home);
    ride_kernel::bundle::seed_bundle_from_dir(&daemon_paths, &staged_dir)
        .expect("seed staged ride-std");

    let cfg = serde_json::json!({ "home": daemon_home.display().to_string() }).to_string();
    let hosted = ride_kernel::host::serve_wasm_daemon(
        None,
        Some(&cfg),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("daemon starts with ride-std");
    std::fs::copy(daemon_paths.jwt_key(), client_paths.jwt_key()).expect("copy jwt-key");

    let client = Client::with_files(client_paths, format!("http://127.0.0.1:{}", hosted.port));
    client.sync_bundles().await.expect("ride-std syncs");
    assert!(client.connection_ready());

    let ui_modules = client.current_ui_modules();
    let module_names: Vec<&str> = ui_modules.iter().map(|m| m.module.as_str()).collect();
    assert!(module_names.contains(&"ride-std-chat"), "{module_names:?}");
    assert!(
        module_names.contains(&"ride-std-workspace-ui"),
        "{module_names:?}"
    );
    assert!(
        module_names.contains(&"ride-std-workspace"),
        "{module_names:?}"
    );
    assert!(
        module_names.contains(&"ride-std-persona"),
        "{module_names:?}"
    );

    // Chat module -> ride-std-client scoped RPC + stream subscription.
    let chat_addr = ModuleAddress::new("ride-std", "ride-std-chat");
    let client_addr = ModuleAddress::new("ride-std", "ride-std-client");
    let meta = dispatch_module_rpc(
        &client,
        &ui_modules,
        &chat_addr,
        &client_addr,
        None,
        serde_json::json!({ "op": "meta" }),
    )
    .await
    .expect("chat -> ride-std-client meta RPC");
    assert!(meta["efforts"].is_array());

    let mut sub = client
        .subscribe_module_stream(&chat_addr, &client_addr, "ride-std::client::stream", None)
        .await
        .expect("subscribe ride-std-client stream");
    let first_ev = tokio::time::timeout(std::time::Duration::from_secs(5), sub.recv())
        .await
        .expect("stream event arrives")
        .expect("stream stays open");
    assert_eq!(first_ev.module, "ride-std-client");
    sub.unsubscribe().await;

    // Workspace module -> ride-std-dispatch-server GET /machines.
    let workspace_ui = ModuleAddress::new("ride-std", "ride-std-workspace-ui");
    let dispatch_srv = ModuleAddress::new("ride-std", "ride-std-dispatch-server");
    let machines_reply = dispatch_module_ext_http(
        &client,
        &ui_modules,
        &workspace_ui,
        &dispatch_srv,
        ScopedHttpRequest {
            method: "GET".into(),
            path: "/machines".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        },
    )
    .await
    .expect("workspace -> dispatch GET /machines");
    assert_eq!(machines_reply.status, 200);
    assert!(machines_reply.body["machines"].is_array());

    // Disabling ride-std drops all UI modules cleanly without breaking connection.
    client
        .bundles_set_enabled("ride-std", false, &[])
        .await
        .expect("disable ride-std");
    assert!(client.connection_ready());
    assert!(client.current_ui_modules().is_empty());

    drop(client);
    drop(hosted);
    let _ = std::fs::remove_dir_all(&base_tmp);
}
