#[path = "common/oci_tar.rs"]
#[allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]
mod oci_tar;

use std::collections::BTreeMap;
use std::time::Duration;

use oci_tar::{oci_tar_bytes, ui_layer, wasm_layer};

use futures::future::BoxFuture;
use ride_kernel::auth::ClientCredential;
use ride_kernel::bundle::channel::BundleChangeNotice;
use ride_kernel::host::{RidePaths, boot_thin_client_orchestrator, serve_wasm_daemon};
use ride_kernel::module_channel::{MODULE_STREAM_CHANNEL, ModuleAddress};
use ride_kernel::wasm::{
    Bus, BusModule, KernelError, ListenerInvocation, ModuleManifest, ModulePhase, ModuleTarget,
};
use serde_json::json;
use tempfile::TempDir;

fn minimal_wasm_bytes(tag: &[u8]) -> Vec<u8> {
    // Valid WebAssembly core module header (8 bytes) + custom section (id=0, name="tag", data=tag)
    let mut bytes = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    let name = b"ride-tag";
    let payload_len = 1 + name.len() + tag.len();
    bytes.push(0x00);
    bytes.push(payload_len as u8);
    bytes.push(name.len() as u8);
    bytes.extend_from_slice(name);
    bytes.extend_from_slice(tag);
    bytes
}

fn build_client_ui_bundle_tar(
    name: &str,
    version: &str,
    wasm_tag: &[u8],
    permissions: &[&str],
    ui_body: &str,
) -> Vec<u8> {
    let manifest = json!({
        "name": name,
        "version": version,
        "protocol": "0.1.0",
        "modules": [
            {
                "name": format!("{name}-ui"),
                "version": version,
                "target": "client",
                "phase": "extension",
                "permissions": {
                    "dangerous": permissions
                },
                "wasm": "mod.wasm",
                "ui": {
                    "trust": "sandboxed",
                    "mode": "esm",
                    "assets": "ui",
                    "entry": "ui/entry.js",
                    "capabilities": ["context.read"],
                    "routes": [
                        { "path": "/main", "title": "Main", "placement": "sidebar", "is_default": true }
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
                "mod.wasm",
                &minimal_wasm_bytes(wasm_tag),
                "client",
                &format!("{name}-ui"),
            ),
            ui_layer(
                "ui",
                &[("entry.js", ui_body.as_bytes())],
                &format!("{name}-ui"),
            ),
        ],
    )
}

struct StreamProducer {
    bundle: String,
    module: String,
}

impl BusModule for StreamProducer {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new(&self.module)
            .with_target(ModuleTarget::Kernel)
            .with_phase(ModulePhase::Extension)
            .with_listen("custom::stream")
            .with_emit(MODULE_STREAM_CHANNEL)
    }

    fn bundle_name(&self) -> Option<&str> {
        Some(&self.bundle)
    }

    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        Box::pin(async move {
            bus.set_chain_value(
                invocation.chain_id,
                "response",
                serde_json::to_vec(&json!({ "subscribed": true })).unwrap(),
            );
            Ok(())
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generation_only_bumps_on_success_and_caches_client_manifest() {
    let home = TempDir::new().unwrap();
    let cfg = json!({ "home": home.path(), "config": {} }).to_string();
    let server = serve_wasm_daemon(Some(&cfg), "127.0.0.1:0".parse().unwrap())
        .await
        .expect("daemon boots");
    let url = format!("http://127.0.0.1:{}", server.port);
    let paths = RidePaths::new(home.path());
    let cred = ClientCredential::key(&paths).unwrap();
    let client_orch = boot_thin_client_orchestrator(&paths, cred, true, Some(url))
        .await
        .expect("client orchestrator");
    let channel = client_orch.bundle_channel().expect("bundle channel");
    let mut linked = channel.linked_watch();
    while !*linked.borrow() {
        linked.changed().await.unwrap();
    }
    let mut changes = channel.changes();

    let loader = server.orchestrator.bus().loader().expect("loader");
    assert_eq!(loader.generation(), 1);

    // 1. Failed install (broken archive) does NOT bump generation and does NOT broadcast Changed.
    let err = channel
        .install(b"not-an-archive".to_vec(), &BTreeMap::new())
        .await
        .expect_err("broken archive rejected");
    assert!(!err.to_string().is_empty());
    assert_eq!(loader.generation(), 1);
    assert!(
        tokio::time::timeout(Duration::from_millis(120), changes.recv())
            .await
            .is_err(),
        "failed install must not broadcast BundleMessage::Changed"
    );

    // 2. Install bundle requiring host_fs without approval -> pending (generation bumps to 2, Changed fires).
    let archive_v1 = build_client_ui_bundle_tar(
        "hot-test",
        "0.1.0",
        b"v1",
        &["host_fs"],
        "export function mount() { return () => {}; }",
    );
    let report = channel
        .install(archive_v1.clone(), &BTreeMap::new())
        .await
        .unwrap();
    assert!(!report.enabled);
    assert_eq!(loader.generation(), 2);
    let notice: BundleChangeNotice = tokio::time::timeout(Duration::from_secs(2), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.generation, 2);
    assert_eq!(notice.changed_bundles, vec!["hot-test".to_string()]);

    // 3. Failed enable (missing dangerous permission approval) must NOT bump generation or broadcast Changed.
    let err = channel
        .set_enabled("hot-test", true, &BTreeMap::new())
        .await
        .expect_err("unapproved enable refused");
    assert!(err.to_string().contains("dangerous"));
    assert_eq!(loader.generation(), 2);
    assert!(
        tokio::time::timeout(Duration::from_millis(120), changes.recv())
            .await
            .is_err(),
        "failed enable must not broadcast BundleMessage::Changed"
    );

    // 4. Approved enable -> generation bumps to 3, Changed fires, manifest + blob cache works.
    let enabled = channel
        .set_enabled(
            "hot-test",
            true,
            &BTreeMap::from([("hot-test-ui".to_string(), vec!["host_fs".to_string()])]),
        )
        .await
        .unwrap();
    assert!(enabled.enabled);
    assert_eq!(loader.generation(), 3);
    let notice = tokio::time::timeout(Duration::from_secs(2), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.generation, 3);
    assert_eq!(notice.changed_bundles, vec!["hot-test".to_string()]);

    let manifest_a = channel.client_manifest().await.unwrap();
    let manifest_b = channel.client_manifest().await.unwrap();
    assert_eq!(manifest_a.generation, 3);
    assert_eq!(manifest_a, manifest_b);
    let ui_sha = manifest_a.modules[0].ui_sha256.clone().unwrap();
    assert!(loader.client_blob(&ui_sha).unwrap().is_some());

    // 5. Disable & remove each bump generation cleanly and broadcast Changed.
    channel
        .set_enabled("hot-test", false, &BTreeMap::new())
        .await
        .unwrap();
    assert_eq!(loader.generation(), 4);
    let notice = tokio::time::timeout(Duration::from_secs(2), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.generation, 4);
    assert!(channel.client_manifest().await.unwrap().modules.is_empty());

    channel.remove("hot-test", true).await.unwrap();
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
    let cfg = json!({ "home": home.path(), "config": {} }).to_string();
    let server = serve_wasm_daemon(Some(&cfg), "127.0.0.1:0".parse().unwrap())
        .await
        .expect("daemon boots");
    server
        .orchestrator
        .mount_module(std::sync::Arc::new(StreamProducer {
            bundle: "hot-stream".to_string(),
            module: "producer".to_string(),
        }));

    let url = format!("http://127.0.0.1:{}", server.port);
    let paths = RidePaths::new(home.path());
    let cred = ClientCredential::key(&paths).unwrap();
    let client_orch = boot_thin_client_orchestrator(&paths, cred, true, Some(url))
        .await
        .expect("client orchestrator");
    let bundles = client_orch.bundle_channel().unwrap();
    let mut linked = bundles.linked_watch();
    while !*linked.borrow() {
        linked.changed().await.unwrap();
    }
    let dispatch = client_orch.module_dispatch_channel().unwrap();
    let caller = ModuleAddress::host();
    let target = ModuleAddress::new("hot-stream", "producer");

    // 1. Subscribe and verify swap closes the remote stream cleanly.
    let mut sub = dispatch
        .subscribe_module_stream(&caller, &target, "custom::stream", None)
        .await
        .expect("subscribe succeeds");
    server
        .orchestrator
        .swap_module(
            "producer",
            std::sync::Arc::new(StreamProducer {
                bundle: "hot-stream".to_string(),
                module: "producer".to_string(),
            }),
        )
        .await
        .expect("swap succeeds");
    let closed = tokio::time::timeout(Duration::from_secs(2), sub.recv())
        .await
        .expect("stream closes promptly after swap");
    assert!(closed.is_none(), "expected StreamClosed EOF after swap");

    // 2. Resubscribe on the swapped instance, then unmount -> stream closes cleanly too.
    let mut sub2 = dispatch
        .subscribe_module_stream(&caller, &target, "custom::stream", None)
        .await
        .expect("resubscribe succeeds");
    server
        .orchestrator
        .unmount_module("producer")
        .await
        .expect("unmount succeeds");
    let closed2 = tokio::time::timeout(Duration::from_secs(2), sub2.recv())
        .await
        .expect("stream closes promptly after unmount");
    assert!(closed2.is_none(), "expected StreamClosed EOF after unmount");
    let err = dispatch
        .module_rpc(&caller, &target, "custom::stream", json!({}))
        .await
        .expect_err("unmounted module refuses calls");
    assert!(!matches!(err, KernelError::Timeout(_)));
}
