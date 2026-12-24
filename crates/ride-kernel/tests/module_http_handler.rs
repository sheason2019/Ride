use std::sync::Arc;

use ride_kernel::identity::storage_key;
use ride_kernel::locator::module_origin_url;
use ride_kernel::wasm::{ModuleContext, ModuleManifest, ModulePermissions, WasmRuntime};
use ride_kernel::{KernelConfig, KernelRuntime};
use tempfile::TempDir;

fn http_echo_fixture_wasm() -> Vec<u8> {
    static WASM: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    WASM.get_or_init(|| {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/http-echo");
        let artifact = dir.join("target/wasm32-wasip3/release/http_echo.wasm");
        let src_mtime = std::fs::metadata(dir.join("src/lib.rs"))
            .and_then(|m| m.modified())
            .ok();
        let artifact_mtime = std::fs::metadata(&artifact).and_then(|m| m.modified()).ok();
        let stale = match (src_mtime, artifact_mtime) {
            (Some(src), Some(art)) => src > art,
            _ => true,
        };
        if stale {
            let output = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip3"])
                .output()
                .expect("cargo runs for http-echo fixture");
            assert!(
                output.status.success(),
                "http-echo fixture build failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::read(&artifact).expect("http_echo.wasm")
    })
    .clone()
}

struct HttpEchoHarness {
    _home: TempDir,
    server: KernelRuntime,
    port: u16,
    base_url: String,
    mod_id: &'static str,
    sk: String,
    mod_origin: String,
    module: Arc<ride_kernel::wasm::WasmModule>,
}

async fn boot_http_echo_server() -> HttpEchoHarness {
    ride_kernel::ensure_rustls_provider();
    let home = TempDir::new().expect("temp home");
    let server = KernelRuntime::start(
        KernelConfig::center_from_home(home.path().to_path_buf())
            .unwrap()
            .with_port(0),
    )
    .await
    .expect("center boots");
    let port = server.port().expect("center port");
    let base_url = format!("http://127.0.0.1:{port}");

    let mod_id = "local/http-echo";
    let sk = storage_key(mod_id);
    let sandbox = home.path().join("sandboxes").join(&sk);
    let wasm = http_echo_fixture_wasm();
    let runtime = WasmRuntime::with_cache_dir(home.path().join("cwasm")).expect("wasm runtime");
    let module = Arc::new(
        runtime
            .prepare_module(
                ModuleManifest::new(mod_id).with_wasm("http_echo.wasm"),
                ModuleContext::new(mod_id, sandbox, ModulePermissions::default()),
                &wasm,
            )
            .expect("prepare http-echo module"),
    );
    server
        .orchestrator()
        .mount_and_start(Arc::clone(&module) as Arc<dyn ride_kernel::wasm::BusModule>)
        .await
        .expect("mount and start http-echo");

    let mod_origin = module_origin_url(&base_url, &sk).expect("module origin");
    assert_eq!(mod_origin, format!("http://{sk}.localhost:{port}"));

    HttpEchoHarness {
        _home: home,
        server,
        port,
        base_url,
        mod_id,
        sk,
        mod_origin,
        module,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wasip3_module_captures_arbitrary_http_requests_on_its_own_subdomain_origin() {
    let h = boot_http_echo_server().await;
    let client = reqwest::Client::new();

    // 1. Arbitrary method, nested path, query string, headers, and request body.
    let resp = client
        .post(format!("{}/webhooks/custom/v1?foo=bar&n=2", h.mod_origin))
        .header("x-client-token", "secret-1")
        .body("hello-wasip3")
        .send()
        .await
        .expect("POST arbitrary path");
    assert_eq!(resp.status(), reqwest::StatusCode::CREATED);
    assert_eq!(
        resp.headers()
            .get("x-echo-handler")
            .and_then(|v| v.to_str().ok()),
        Some("wasip3")
    );
    let body = resp.text().await.unwrap();
    assert!(body.contains("method=POST\n"), "body={body}");
    assert!(
        body.contains("path=/webhooks/custom/v1?foo=bar&n=2\n"),
        "body={body}"
    );
    assert!(
        body.contains(&format!("authority={}.localhost:{}\n", h.sk, h.port)),
        "body={body}"
    );
    assert!(body.contains("token=secret-1\n"), "body={body}");
    assert!(body.contains("started=1\n"), "body={body}");
    assert!(body.contains("seq=1\n"), "body={body}");
    assert!(body.ends_with("body=hello-wasip3"), "body={body}");

    // 2. Streaming SSE response body flows through Axum without buffering errors.
    let stream_resp = client
        .get(format!("{}/stream", h.mod_origin))
        .send()
        .await
        .expect("GET /stream");
    assert_eq!(stream_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        stream_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    assert_eq!(
        stream_resp.text().await.unwrap(),
        "data: chunk-1\n\ndata: chunk-2\n\n"
    );

    // 3. Even kernel apex paths (/zenoh, /blobs/...) belong to the module on its own subdomain.
    let shadow_resp = client
        .get(format!("{}/zenoh", h.mod_origin))
        .send()
        .await
        .expect("GET /zenoh on module subdomain");
    assert_eq!(shadow_resp.status(), reqwest::StatusCode::OK);
    let shadow_body = shadow_resp.text().await.unwrap();
    assert!(shadow_body.contains("path=/zenoh\n"), "body={shadow_body}");
    assert!(shadow_body.contains("seq=3\n"), "body={shadow_body}");

    // 4. Remote sslip.io Host header routes identically to the module.
    let sslip_host = format!("{}.192-168-1-10.sslip.io:{}", h.sk, h.port);
    let sslip_resp = client
        .put(format!("{}/api/items/42", h.base_url))
        .header("host", &sslip_host)
        .body("payload")
        .send()
        .await
        .expect("PUT with sslip.io Host");
    assert_eq!(sslip_resp.status(), reqwest::StatusCode::OK);
    let sslip_body = sslip_resp.text().await.unwrap();
    assert!(sslip_body.contains("method=PUT\n"), "body={sslip_body}");
    assert!(
        sslip_body.contains("path=/api/items/42\n"),
        "body={sslip_body}"
    );
    assert!(
        sslip_body.contains(&format!("authority={sslip_host}\n")),
        "body={sslip_body}"
    );

    // 5. Default 0.0.0.0 center also binds IPv6 [::1]:port so *.localhost works directly over IPv6.
    if std::net::TcpListener::bind("[::1]:0").is_ok() {
        let v6_resp = client
            .get(format!("http://[::1]:{}/ipv6-direct", h.port))
            .header("host", format!("{}.localhost:{}", h.sk, h.port))
            .send()
            .await
            .expect("GET directly over IPv6 [::1]");
        assert_eq!(v6_resp.status(), reqwest::StatusCode::OK);
        let v6_body = v6_resp.text().await.unwrap();
        assert!(v6_body.contains("path=/ipv6-direct\n"), "body={v6_body}");
    }

    h.server.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wasip3_http_handler_drains_inflight_requests_and_rejects_new_ones_during_unmount() {
    let h = boot_http_echo_server().await;
    let client = reqwest::Client::new();

    let slow_client = client.clone();
    let slow_url = format!("{}/slow", h.mod_origin);
    let slow_task = tokio::spawn(async move {
        let resp = slow_client.get(slow_url).send().await.expect("GET /slow");
        let status = resp.status();
        let text = resp.text().await.expect("slow body");
        (status, text)
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    let unmount_task = tokio::spawn({
        let orch = h.server.orchestrator().clone();
        let mod_id = h.mod_id;
        async move { orch.unmount_module(mod_id).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    let during_drain = ride_kernel::wasm::BusModule::handle_http(
        h.module.as_ref(),
        http::Request::builder()
            .uri("/while-draining")
            .body(axum::body::Body::empty())
            .unwrap(),
    )
    .await;
    assert!(
        matches!(
            during_drain,
            Err(ride_kernel::wasm::HttpDispatchError::Unavailable(_))
        ),
        "expected Unavailable during drain, got {during_drain:?}"
    );

    let (slow_status, slow_text) = slow_task.await.expect("slow join");
    assert_eq!(slow_status, reqwest::StatusCode::OK);
    assert_eq!(slow_text, "slow-done");
    unmount_task
        .await
        .expect("unmount join")
        .expect("unmount http-echo");

    let gone = client
        .get(format!("{}/after-unmount", h.mod_origin))
        .send()
        .await
        .expect("GET after unmount");
    assert_eq!(gone.status(), reqwest::StatusCode::NOT_FOUND);

    h.server.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wasip3_sse_disconnect_cleans_up_guest_task_and_unmount_drains_promptly() {
    let h = boot_http_echo_server().await;
    let client = reqwest::Client::new();

    // 1. Open SSE stream, verify active count == 1, then drop HTTP client -> count returns to 0.
    let mut sse_resp = client
        .get(format!("{}/sse-infinite", h.mod_origin))
        .send()
        .await
        .expect("GET /sse-infinite");
    assert_eq!(sse_resp.status(), reqwest::StatusCode::OK);
    let first = sse_resp
        .chunk()
        .await
        .expect("first SSE chunk")
        .expect("non-empty first chunk");
    assert!(
        String::from_utf8_lossy(&first).contains("data: open"),
        "unexpected first chunk: {first:?}"
    );
    let active_while_open = client
        .get(format!("{}/sse-active", h.mod_origin))
        .send()
        .await
        .expect("GET /sse-active")
        .text()
        .await
        .unwrap();
    assert_eq!(active_while_open, "1");

    drop(sse_resp);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let active_now = client
            .get(format!("{}/sse-active", h.mod_origin))
            .send()
            .await
            .expect("GET /sse-active after drop")
            .text()
            .await
            .unwrap();
        if active_now == "0" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "SSE guest task leaked after client disconnect (active={active_now})"
        );
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }

    // 2. Open a second SSE stream and unmount while it is still open -> must drain promptly (< 2s),
    // not stall for the 5s DRAIN_TIMEOUT, and close the stream cleanly.
    let mut sse_open = client
        .get(format!("{}/sse-infinite", h.mod_origin))
        .send()
        .await
        .expect("GET /sse-infinite #2");
    assert_eq!(sse_open.status(), reqwest::StatusCode::OK);
    let _ = sse_open.chunk().await.expect("first chunk #2");

    let started = std::time::Instant::now();
    h.server
        .orchestrator()
        .unmount_module(h.mod_id)
        .await
        .expect("unmount with open SSE");
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "unmount stalled with open SSE: {elapsed:?}"
    );

    // Remaining chunks drain to EOF or clean disconnect without hanging.
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while let Ok(Some(_)) = sse_open.chunk().await {}
    })
    .await
    .expect("SSE stream terminates after unmount");

    h.server.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn asset_only_bundle_update_swaps_http_handler_module_and_serves_fresh_assets() {
    ride_kernel::ensure_rustls_provider();
    let home = TempDir::new().expect("temp home");
    let client_home = TempDir::new().expect("temp client home");
    let daemon_paths = ride_kernel::RidePaths::new(home.path());
    let client_paths = ride_kernel::RidePaths::new(client_home.path());
    let server = KernelRuntime::start(
        KernelConfig::center(home.path())
            .with_bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0))),
    )
    .await
    .expect("center boots");
    daemon_paths
        .copy_local_auth_to(&client_paths)
        .expect("copy local auth");
    let port = server.port().expect("center port");
    let base_url = format!("http://127.0.0.1:{port}");
    let peer = KernelRuntime::start(KernelConfig::peer(&base_url).with_paths(client_paths))
        .await
        .expect("peer boots");

    let mod_id = "local/http-echo-assets";
    let wasm = http_echo_fixture_wasm();
    let pack = |asset_text: &str| {
        let dir = TempDir::new().expect("stage dir");
        std::fs::write(dir.path().join("http_echo.wasm"), &wasm).unwrap();
        std::fs::create_dir_all(dir.path().join("ui")).unwrap();
        std::fs::write(dir.path().join("ui/index.txt"), asset_text).unwrap();
        let manifest = serde_json::json!({
            "id": mod_id,
            "version": "0.1.0",
            "protocol": ride_kernel::PROTOCOL_VERSION,
            "wasm": "http_echo.wasm",
            "assets": "ui"
        });
        std::fs::write(
            dir.path().join("module.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        ride_kernel::module::pack_module_dir_to_oci_tar(dir.path()).expect("pack OCI tar")
    };

    let rep1 = peer
        .modules_install(pack("asset-v1"), &[])
        .await
        .expect("install v1");
    assert!(rep1.enabled, "v1 enabled: {rep1:?}");

    let sk = storage_key(mod_id);
    let mod_origin = module_origin_url(&base_url, &sk).expect("module origin");
    let client = reqwest::Client::new();
    let body1 = client
        .get(format!("{mod_origin}/asset-text"))
        .send()
        .await
        .expect("GET /asset-text v1")
        .text()
        .await
        .unwrap();
    assert_eq!(body1, "asset-v1");

    // Re-install with identical WASM bytes and updated assets only -> must swap Center WASM instance
    // so /assets preopen serves the new asset content.
    let rep2 = peer
        .modules_install(pack("asset-v2"), &[])
        .await
        .expect("install v2");
    assert!(rep2.enabled, "v2 enabled: {rep2:?}");

    let body2 = client
        .get(format!("{mod_origin}/asset-text"))
        .send()
        .await
        .expect("GET /asset-text v2")
        .text()
        .await
        .unwrap();
    assert_eq!(body2, "asset-v2");

    peer.shutdown();
    server.shutdown();
}
