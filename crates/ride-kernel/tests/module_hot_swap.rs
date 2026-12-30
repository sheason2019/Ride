#[path = "common/oci_tar.rs"]
#[allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]
mod oci_tar;

use std::time::Duration;

use oci_tar::{assets_layer, oci_tar_bytes, wasm_layer};

use futures::future::BoxFuture;
use ride_kernel::ModuleRpcExt;
use ride_kernel::module::channel::ModuleChangeNotice;
use ride_kernel::wasm::{Bus, BusModule, Delivery, KernelError, ModuleManifest};
use ride_kernel::{KernelConfig, KernelRuntime, RidePaths};
use serde_json::json;
use tempfile::TempDir;

fn fixture_wasm_bytes() -> Vec<u8> {
    static WASM: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    WASM.get_or_init(|| {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/network-listener");
        let artifact = dir.join("target/wasm32-wasip3/release/network_listener.wasm");
        if !artifact.is_file() {
            let output = std::process::Command::new(env!("CARGO"))
                .current_dir(&dir)
                .env("CARGO_TARGET_DIR", dir.join("target"))
                .args(["build", "--release", "--target", "wasm32-wasip3"])
                .output()
                .expect("cargo runs for network-listener");
            assert!(
                output.status.success(),
                "network-listener failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::read(&artifact).expect("network_listener.wasm")
    })
    .clone()
}

fn build_peer_module_tar(
    id: &str,
    version: &str,
    permissions: &[&str],
    assets_body: &str,
) -> Vec<u8> {
    let channels: serde_json::Map<String, serde_json::Value> = permissions
        .iter()
        .enumerate()
        .map(|(i, p)| (format!("p{i}"), json!({ "address": p })))
        .collect();
    let operations: serde_json::Map<String, serde_json::Value> = permissions
        .iter()
        .enumerate()
        .map(|(i, _)| {
            (
                format!("op{i}"),
                json!({
                    "action": "send",
                    "channel": { "$ref": format!("#/channels/p{i}") },
                    "x-mode": "virtual"
                }),
            )
        })
        .collect();
    let manifest = json!({
        "id": id,
        "version": version,
        "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
        "wasm": "mod.wasm",
        "assets": "ui",
        "asyncapi": {
            "asyncapi": "3.0.0",
            "info": { "title": id, "version": version },
            "channels": channels,
            "operations": operations
        }
    })
    .to_string();
    oci_tar_bytes(
        &manifest,
        &[
            wasm_layer("mod.wasm", &fixture_wasm_bytes()),
            assets_layer("ui", &[("entry.js", assets_body.as_bytes())]),
        ],
    )
}

struct StreamProducer {
    id: String,
}

impl BusModule for StreamProducer {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new(&self.id)
    }

    fn subscriptions(&self) -> Vec<String> {
        vec![format!("{}/stream", self.id)]
    }

    fn deliver_stream(
        &self,
        _bus: &Bus,
        _delivery: Delivery,
    ) -> BoxFuture<'_, Result<ride_kernel::wasm::DeliveryStream, String>> {
        use futures::StreamExt;
        Box::pin(async move { Ok(futures::stream::pending().boxed()) })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generation_only_bumps_on_success_and_caches_peer_manifest() {
    let home = TempDir::new().unwrap();
    let server = KernelRuntime::start(
        KernelConfig::central(home.path())
            .with_bind("127.0.0.1:0".parse().unwrap())
            .with_initial_config(json!({})),
    )
    .await
    .expect("central boots");
    let url = format!("http://127.0.0.1:{}", server.port().unwrap());
    let paths = RidePaths::new(home.path());
    let peer = KernelRuntime::start(KernelConfig::peer(url).with_paths(paths))
        .await
        .expect("peer runtime");
    let channel = peer.module_channel().expect("module channel");
    let mut conn = peer.connection_state();
    while !conn.borrow().is_ready() {
        conn.changed().await.unwrap();
    }
    let mut changes = channel.changes();

    let loader = ride_kernel::bus_loader(&server.orchestrator().bus()).expect("loader");
    assert_eq!(loader.generation(), 1);

    // 1. Failed install (broken archive) does NOT bump generation and does NOT broadcast Changed.
    let err = channel
        .install(b"not-an-archive".to_vec(), &[])
        .await
        .expect_err("broken archive rejected");
    assert!(!err.to_string().is_empty());
    assert_eq!(loader.generation(), 1);
    assert!(
        tokio::time::timeout(Duration::from_millis(120), changes.recv())
            .await
            .is_err(),
        "failed install must not broadcast ModuleMessage::Changed"
    );

    // 2. Install module requiring host/kernel:fs without approval -> pending (generation bumps to 2, Changed fires).
    let archive_v1 = build_peer_module_tar(
        "local/hot-test",
        "0.2.0",
        &["kernel/host/fs"],
        "export function mount() { return () => {}; }",
    );
    let report = channel.install(archive_v1.clone(), &[]).await.unwrap();
    assert!(!report.enabled);
    assert_eq!(loader.generation(), 2);
    let notice: ModuleChangeNotice = tokio::time::timeout(Duration::from_secs(2), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.generation, 2);
    assert_eq!(notice.changed_modules, vec!["local/hot-test".to_string()]);

    // 3. Failed enable (missing permission approval) must NOT bump generation or broadcast Changed.
    let err = channel
        .set_enabled("local/hot-test", true, &[])
        .await
        .expect_err("unapproved enable refused");
    assert!(err.to_string().contains("nobody approved"), "{err}");
    assert_eq!(loader.generation(), 2);
    assert!(
        tokio::time::timeout(Duration::from_millis(120), changes.recv())
            .await
            .is_err(),
        "failed enable must not broadcast ModuleMessage::Changed"
    );

    // 4. Approved enable -> generation bumps to 3, Changed fires, manifest + blob cache works.
    let enabled = channel
        .set_enabled("local/hot-test", true, &["kernel/host/fs".to_string()])
        .await
        .unwrap();
    assert!(enabled.enabled);
    assert_eq!(loader.generation(), 3);
    let notice = tokio::time::timeout(Duration::from_secs(2), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.generation, 3);
    assert_eq!(notice.changed_modules, vec!["local/hot-test".to_string()]);

    let manifest_a = channel.peer_manifest().await.unwrap();
    let manifest_b = channel.peer_manifest().await.unwrap();
    assert_eq!(manifest_a.generation, 3);
    assert_eq!(manifest_a, manifest_b);
    let assets_sha = manifest_a.modules[0].assets_sha256.clone().unwrap();
    assert!(!assets_sha.is_empty());
    assert!(
        loader.peer_blob(&assets_sha).unwrap().is_some(),
        "assets blob is served via peer_blob for peer-side caching"
    );

    // 5. Disable & remove each bump generation cleanly and broadcast Changed.
    channel
        .set_enabled("local/hot-test", false, &[])
        .await
        .unwrap();
    assert_eq!(loader.generation(), 4);
    let notice = tokio::time::timeout(Duration::from_secs(2), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.generation, 4);
    assert!(channel.peer_manifest().await.unwrap().modules.is_empty());

    channel.remove("local/hot-test", true).await.unwrap();
    assert_eq!(loader.generation(), 5);
    let notice = tokio::time::timeout(Duration::from_secs(2), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.generation, 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn swap_and_unmount_close_active_remote_module_streams() {
    let home = TempDir::new().unwrap();
    let server = KernelRuntime::start(
        KernelConfig::central(home.path())
            .with_bind("127.0.0.1:0".parse().unwrap())
            .with_initial_config(json!({})),
    )
    .await
    .expect("central boots");
    server
        .orchestrator()
        .mount(std::sync::Arc::new(StreamProducer {
            id: "local/hot-stream-producer".to_string(),
        }))
        .await
        .expect("mount producer");

    let url = format!("http://127.0.0.1:{}", server.port().unwrap());
    let paths = RidePaths::new(home.path());
    let peer = KernelRuntime::start(KernelConfig::peer(url).with_paths(paths))
        .await
        .expect("peer runtime");
    let mut conn = peer.connection_state();
    while !conn.borrow().is_ready() {
        conn.changed().await.unwrap();
    }
    let caller = ride_kernel::ModuleKey::host("kernel");
    let target = ride_kernel::ModuleKey::new("local/hot-stream-producer");
    let opts = || ride_kernel::RequestOptions {
        node: ride_kernel::wasm::RequestNode::Auto,
        allow_draining: false,
        target: Some(target.clone()),
        timeout_ms: Some(10_000),
        trace_id: None,
    };

    // 1. Subscribe and verify swap closes the remote stream cleanly.
    let (_, mut stream) = peer
        .bus()
        .request_stream_typed(
            caller.clone(),
            Some("local".to_string()),
            "local/hot-stream-producer/stream",
            Vec::new(),
            opts(),
            false,
        )
        .await
        .expect("subscribe succeeds");
    server
        .orchestrator()
        .swap(
            "local/hot-stream-producer",
            std::sync::Arc::new(StreamProducer {
                id: "local/hot-stream-producer".to_string(),
            }),
        )
        .await
        .expect("swap succeeds");
    let closed = tokio::time::timeout(
        Duration::from_secs(2),
        futures::StreamExt::next(&mut stream),
    )
    .await
    .expect("stream closes promptly after swap");
    assert!(closed.is_none(), "expected StreamClosed EOF after swap");

    // 2. Resubscribe on the swapped instance, then unmount -> stream closes cleanly too.
    let (_, mut stream2) = peer
        .bus()
        .request_stream_typed(
            caller.clone(),
            Some("local".to_string()),
            "local/hot-stream-producer/stream",
            Vec::new(),
            opts(),
            false,
        )
        .await
        .expect("resubscribe succeeds");
    server
        .orchestrator()
        .unmount("local/hot-stream-producer")
        .await
        .expect("unmount succeeds");
    let closed2 = tokio::time::timeout(
        Duration::from_secs(2),
        futures::StreamExt::next(&mut stream2),
    )
    .await
    .expect("stream closes promptly after unmount");
    assert!(closed2.is_none(), "expected StreamClosed EOF after unmount");
    let err = peer
        .bus()
        .request_typed(
            caller,
            Some("local".to_string()),
            "local/hot-stream-producer/stream",
            serde_json::to_vec(&json!({})).unwrap(),
            opts(),
            false,
        )
        .await
        .expect_err("unmounted module refuses calls");
    assert!(!matches!(err, KernelError::Timeout(_)));
}
