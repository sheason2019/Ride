//! End-to-end dual-layer WASIp3 contract tests for the Hub/Resource/Isomorphic-MQ
//! `ride:kernel-boot@0.1.2` architecture.
//!
//! Compiles BOTH `tests/fixtures/kernel-wasm` (`world ride-kernel`) AND
//! `tests/fixtures/mq-module` (`world ride-module`, pure 4-primitive MQ + WASI,
//! ZERO legacy `bus`/`process`/`sys`) to real `wasm32-wasip3` components and
//! proves:
//! 1. Shell boots Kernel WASM, schedules a sub-module via MQ -> `host-wasm::spawn`,
//!    observes readiness via MQ liveliness, verifies `/module` preopen isolation,
//!    MQ ACL identity stamping, real Wasmtime + OS metrics via `host-monitor` &
//!    `instance.metrics()`, and graceful MQ teardown -> `instance.wait_exit()`.
//! 2. Sub-modules have ZERO `host-process` WIT import; they request host process
//!    execution over MQ (`kernel/process/spawn`), Kernel enforces `host_exec` ACL
//!    and invokes its exclusive `host-process::spawn`, plus Drop-to-kill via
//!    `kernel/modules/kill`.
//! 3. Kernel HTTP interceptor enforces auth (`401`) + CSP headers and routes
//!    authenticated `/api/<mod>/*` requests to local sub-modules over MQ.
//! 4. Two independent `kernel-wasm` nodes (Central + Peer) bridge sub-module MQ
//!    traffic and liveliness strictly over a 4-primitive in-memory MQ broker.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use ride_kernel::identity::channel_pattern_matches;
use ride_kernel::mq::protocol::decode_guest_liveliness_key;
use ride_kernel::mq::{
    LivelinessEventData, MqLivelinessToken, MqMessageHandler, MqSubscription, MqTransport,
};
use ride_kernel::wasm::kernel_host::{HttpRequest, WasmKernelHandle};
use ride_kernel::wasm::{ModuleKey, WasmRuntime};

fn build_fixture(dir_name: &str, artifact_name: &str) -> Vec<u8> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = manifest_dir.join("tests/fixtures").join(dir_name);
    let target_dir = dir.join("target");
    let out = Command::new(env!("CARGO"))
        .args(["build", "--target", "wasm32-wasip3"])
        .env("CARGO_TARGET_DIR", &target_dir)
        .current_dir(&dir)
        .output()
        .expect("cargo builds wasm fixture");
    assert!(
        out.status.success(),
        "{dir_name} build failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let artifact = target_dir.join("wasm32-wasip3/debug").join(artifact_name);
    std::fs::read(&artifact).expect("read compiled wasm fixture")
}

fn kernel_wasm_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| build_fixture("kernel-wasm", "kernel_wasm.wasm"))
}

fn mq_module_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| build_fixture("mq-module", "mq_module.wasm"))
}

// --- Minimal 4-primitive in-memory MQ broker (MQTT-3.1.1 semantics, zero Zenoh) ---

struct SubEntry {
    id: u64,
    client_id: u64,
    pattern: String,
    handler: MqMessageHandler,
}

struct LiveSubEntry {
    pattern: String,
    tx: tokio::sync::mpsc::UnboundedSender<LivelinessEventData>,
}

#[derive(Default)]
struct BrokerState {
    next_id: u64,
    subs: Vec<SubEntry>,
    live: HashMap<String, LivelinessEventData>,
    live_subs: Vec<LiveSubEntry>,
}

#[derive(Clone, Default)]
struct TestMqBroker {
    state: Arc<Mutex<BrokerState>>,
}

impl TestMqBroker {
    fn connect(&self) -> Arc<dyn MqTransport> {
        let mut st = self.state.lock().unwrap();
        st.next_id += 1;
        Arc::new(TestMqClient {
            client_id: st.next_id,
            broker: Arc::clone(&self.state),
            closed: AtomicBool::new(false),
        })
    }
}

struct TestMqClient {
    client_id: u64,
    broker: Arc<Mutex<BrokerState>>,
    closed: AtomicBool,
}

struct SubGuard {
    id: u64,
    broker: Arc<Mutex<BrokerState>>,
}

impl Drop for SubGuard {
    fn drop(&mut self) {
        self.broker.lock().unwrap().subs.retain(|s| s.id != self.id);
    }
}

struct LiveGuard {
    key: String,
    broker: Arc<Mutex<BrokerState>>,
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        let mut st = self.broker.lock().unwrap();
        if let Some(mut ev) = st.live.remove(&self.key) {
            ev.alive = false;
            let key = self.key.clone();
            st.live_subs.retain(|s| {
                if channel_pattern_matches(&s.pattern, &key) {
                    s.tx.send(ev.clone()).is_ok()
                } else {
                    true
                }
            });
        }
    }
}

fn parse_live_key(key: &str) -> Result<LivelinessEventData, String> {
    let (node_id, caller, channel) = decode_guest_liveliness_key(key)?;
    Ok(LivelinessEventData {
        channel,
        caller: ModuleKey::new(caller),
        peer: (node_id != "central").then_some(node_id),
        alive: true,
    })
}

impl MqTransport for TestMqClient {
    fn publish(&self, topic: &str, payload: Vec<u8>) -> BoxFuture<'_, Result<(), String>> {
        let topic = topic.to_string();
        Box::pin(async move {
            let handlers: Vec<MqMessageHandler> = {
                let st = self.broker.lock().unwrap();
                st.subs
                    .iter()
                    .filter(|s| {
                        s.client_id != self.client_id && channel_pattern_matches(&s.pattern, &topic)
                    })
                    .map(|s| Arc::clone(&s.handler))
                    .collect()
            };
            for h in handlers {
                h(&topic, payload.clone());
            }
            Ok(())
        })
    }

    fn subscribe(
        &self,
        pattern: &str,
        handler: MqMessageHandler,
    ) -> BoxFuture<'_, Result<MqSubscription, String>> {
        let pattern = pattern.to_string();
        Box::pin(async move {
            let id = {
                let mut st = self.broker.lock().unwrap();
                st.next_id += 1;
                let id = st.next_id;
                st.subs.push(SubEntry {
                    id,
                    client_id: self.client_id,
                    pattern,
                    handler,
                });
                id
            };
            Ok(MqSubscription::new(SubGuard {
                id,
                broker: Arc::clone(&self.broker),
            }))
        })
    }

    fn declare_liveliness(&self, key: &str) -> BoxFuture<'_, Result<MqLivelinessToken, String>> {
        let key = key.to_string();
        Box::pin(async move {
            let ev = parse_live_key(&key)?;
            {
                let mut st = self.broker.lock().unwrap();
                st.live.insert(key.clone(), ev.clone());
                st.live_subs.retain(|s| {
                    if channel_pattern_matches(&s.pattern, &key) {
                        s.tx.send(ev.clone()).is_ok()
                    } else {
                        true
                    }
                });
            }
            Ok(MqLivelinessToken::new(LiveGuard {
                key,
                broker: Arc::clone(&self.broker),
            }))
        })
    }

    fn subscribe_liveliness(
        &self,
        pattern: &str,
        history: bool,
    ) -> BoxFuture<'_, Result<BoxStream<'static, LivelinessEventData>, String>> {
        let pattern = pattern.to_string();
        Box::pin(async move {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            {
                let mut st = self.broker.lock().unwrap();
                if history {
                    for (k, ev) in &st.live {
                        if channel_pattern_matches(&pattern, k) {
                            let _ = tx.send(ev.clone());
                        }
                    }
                }
                st.live_subs.push(LiveSubEntry { pattern, tx });
            }
            Ok(futures::stream::unfold(
                rx,
                |mut rx| async move { rx.recv().await.map(|ev| (ev, rx)) },
            )
            .boxed())
        })
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.closed.store(true, Ordering::Release);
        })
    }
}

static REPLY_SEQ: AtomicU64 = AtomicU64::new(1);

async fn mq_rpc(
    kernel: &WasmKernelHandle,
    topic: &str,
    mut body: serde_json::Value,
) -> serde_json::Value {
    let reply_to = format!("shell/reply/{}", REPLY_SEQ.fetch_add(1, Ordering::Relaxed));
    body["reply_to"] = serde_json::Value::String(reply_to.clone());
    let mut sub = kernel.subscribe(&reply_to).await.expect("subscribe reply");
    kernel
        .publish(topic, serde_json::to_vec(&body).unwrap())
        .await
        .expect("publish rpc");
    let msg = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("rpc reply arrives in time")
        .expect("reply stream yields");
    serde_json::from_slice(&msg.payload).expect("valid json reply")
}

async fn spawn_mq_module(
    kernel: &WasmKernelHandle,
    module_id: &str,
    sandbox: &Path,
    allow_host_exec: bool,
) -> u64 {
    let mut ready_sub = kernel
        .subscribe_liveliness(format!("ready/{module_id}"), true)
        .await
        .expect("subscribe readiness liveliness");
    let resp = mq_rpc(
        kernel,
        "kernel/modules/spawn",
        serde_json::json!({
            "module_id": module_id,
            "wasm_bytes": mq_module_bytes(),
            "sandbox_dir": sandbox.to_string_lossy(),
            "memory_limit_bytes": 128u64 * 1024 * 1024,
            "allow_host_exec": allow_host_exec,
        }),
    )
    .await;
    let instance_id = resp["ok"].as_u64().expect("spawn returns instance_id");

    // Wait for module readiness strictly via MQ liveliness decoded with canonical protocol format.
    let ev = tokio::time::timeout(Duration::from_secs(5), ready_sub.next())
        .await
        .expect("module announces readiness over MQ")
        .expect("liveliness event arrives");
    assert!(ev.alive, "expected alive readiness event, got: {ev:?}");
    let (_node, caller, channel) =
        decode_guest_liveliness_key(&ev.key).expect("canonical base64url liveliness key");
    assert_eq!(caller, module_id);
    assert_eq!(channel, format!("ready/{module_id}"));
    instance_id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hub_scheduler_mq_acl_metrics_and_graceful_teardown() {
    let tmp = tempfile::tempdir().unwrap();
    let runtime = WasmRuntime::with_cache_dir(tmp.path().join("cwasm")).unwrap();
    let broker = TestMqBroker::default();
    let cfg =
        serde_json::to_vec(&serde_json::json!({ "role": "central", "node_id": "c0" })).unwrap();

    let kernel = WasmKernelHandle::start(runtime, broker.connect(), kernel_wasm_bytes(), cfg)
        .await
        .expect("kernel-wasm boots");

    // Use slash-containing module ID (`local/alpha`) to exercise base64url liveliness encoding.
    let sandbox = tmp.path().join("sandbox-alpha");
    let inst_id = spawn_mq_module(&kernel, "local/alpha", &sandbox, false).await;
    assert_eq!(
        std::fs::read_to_string(sandbox.join("started")).unwrap(),
        "local/alpha"
    );

    // 1. Pure-MQ RPC to local sub-module through Kernel hub.
    let rpc = mq_rpc(
        &kernel,
        "demo/rpc/local/alpha",
        serde_json::json!({ "body": "ping" }),
    )
    .await;
    assert_eq!(rpc["module_id"], "local/alpha");
    assert_eq!(rpc["echo"], "ping");

    // 2. MQ interceptor ACL stamps caller `"local/alpha"` and rejects `forbidden/secret`.
    let forb = mq_rpc(
        &kernel,
        "demo/try-forbidden/local/alpha",
        serde_json::json!({ "body": "" }),
    )
    .await;
    let err_text = forb["result"].as_str().unwrap();
    assert!(
        err_text.contains("forbidden") && err_text.contains("local/alpha"),
        "expected ACL rejection stamped with local/alpha, got: {err_text}"
    );

    // 3. Real host OS + Wasmtime linear-memory metrics via `host-monitor` & `instance.metrics()`.
    let metrics = mq_rpc(&kernel, "kernel/metrics", serde_json::json!({})).await;
    assert_eq!(metrics["sys"]["os"], std::env::consts::OS);
    let inst_list = metrics["instances"].as_array().unwrap();
    assert_eq!(inst_list.len(), 1);
    assert_eq!(inst_list[0]["instance_id"], inst_id);
    assert_eq!(inst_list[0]["module_id"], "local/alpha");
    assert!(
        inst_list[0]["memory_bytes"].as_u64().unwrap() > 0,
        "expected real non-zero WASM linear memory metric, got: {}",
        inst_list[0]
    );

    // 4. Graceful teardown strictly over MQ -> `instance.wait_exit()` fires `kernel/events/exited`.
    let mut exit_sub = kernel.subscribe("kernel/events/exited").await.unwrap();
    kernel
        .publish("kernel/teardown/local/alpha", Vec::new())
        .await
        .unwrap();
    let exited_msg = tokio::time::timeout(Duration::from_secs(5), exit_sub.next())
        .await
        .expect("wait_exit resolves promptly")
        .unwrap();
    let exited: serde_json::Value = serde_json::from_slice(&exited_msg.payload).unwrap();
    assert_eq!(exited["instance_id"], inst_id);
    assert_eq!(exited["ok"], true);
    assert_eq!(
        std::fs::read_to_string(sandbox.join("torndown")).unwrap(),
        "local/alpha"
    );

    kernel.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sub_module_requests_host_process_over_mq_with_acl_and_kill() {
    let tmp = tempfile::tempdir().unwrap();
    let runtime = WasmRuntime::with_cache_dir(tmp.path().join("cwasm")).unwrap();
    let broker = TestMqBroker::default();
    let cfg =
        serde_json::to_vec(&serde_json::json!({ "role": "central", "node_id": "c1" })).unwrap();

    let kernel = WasmKernelHandle::start(runtime, broker.connect(), kernel_wasm_bytes(), cfg)
        .await
        .expect("kernel-wasm boots");

    // Neither module imports `host-process`; only `priv-mod` has Kernel ACL `host_exec`.
    let priv_id = spawn_mq_module(&kernel, "priv-mod", &tmp.path().join("sb-priv"), true).await;
    let unpriv_id =
        spawn_mq_module(&kernel, "unpriv-mod", &tmp.path().join("sb-unpriv"), false).await;

    // 1. Unprivileged sub-module requesting process spawn over MQ is rejected by Kernel ACL.
    let denied = mq_rpc(
        &kernel,
        "demo/exec/unpriv-mod",
        serde_json::json!({ "command": "sh", "args": ["-c", "echo nope"] }),
    )
    .await;
    let err = denied["error"].as_str().unwrap();
    assert!(
        err.contains("forbidden") && err.contains("unpriv-mod"),
        "expected ACL denial for unpriv-mod, got: {err}"
    );

    // 2. Privileged sub-module requests host process over MQ -> Kernel invokes native `host-process`.
    let ok = mq_rpc(
        &kernel,
        "demo/exec/priv-mod",
        serde_json::json!({ "command": "sh", "args": ["-c", "echo hello-via-mq"] }),
    )
    .await;
    assert_eq!(ok["exit"], 0);
    assert_eq!(ok["stdout"].as_str().unwrap().trim(), "hello-via-mq");

    // 3. Hard-kill via `kernel/modules/kill` must truly terminate the Store, resolve `wait_exit`,
    //    retract its liveliness token, and evict it from `kernel/metrics`.
    let mut exit_sub = kernel.subscribe("kernel/events/exited").await.unwrap();
    let mut live_sub = kernel
        .subscribe_liveliness("ready/unpriv-mod", true)
        .await
        .unwrap();
    let initial_live = tokio::time::timeout(Duration::from_secs(3), live_sub.next())
        .await
        .expect("initial liveliness snapshot")
        .unwrap();
    assert!(initial_live.alive);

    let killed = mq_rpc(
        &kernel,
        "kernel/modules/kill",
        serde_json::json!({ "instance_id": unpriv_id }),
    )
    .await;
    assert_eq!(killed["ok"], true);

    let exited_msg = tokio::time::timeout(Duration::from_secs(3), exit_sub.next())
        .await
        .expect("killed instance wait_exit must resolve promptly")
        .unwrap();
    let exited: serde_json::Value = serde_json::from_slice(&exited_msg.payload).unwrap();
    assert_eq!(exited["instance_id"], unpriv_id);
    assert_eq!(exited["ok"], false);

    let gone_live = tokio::time::timeout(Duration::from_secs(3), live_sub.next())
        .await
        .expect("killed instance must drop liveliness")
        .unwrap();
    assert!(!gone_live.alive);
    let (_, gone_caller, gone_ch) = decode_guest_liveliness_key(&gone_live.key).unwrap();
    assert_eq!(gone_caller, "unpriv-mod");
    assert_eq!(gone_ch, "ready/unpriv-mod");

    let metrics = mq_rpc(&kernel, "kernel/metrics", serde_json::json!({})).await;
    let remaining: Vec<u64> = metrics["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["instance_id"].as_u64())
        .collect();
    assert_eq!(remaining, vec![priv_id]);

    kernel.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_interceptor_enforces_auth_csp_and_routes_over_mq() {
    let tmp = tempfile::tempdir().unwrap();
    let runtime = WasmRuntime::with_cache_dir(tmp.path().join("cwasm")).unwrap();
    let broker = TestMqBroker::default();
    let cfg =
        serde_json::to_vec(&serde_json::json!({ "role": "central", "node_id": "c2" })).unwrap();

    let kernel = WasmKernelHandle::start(runtime, broker.connect(), kernel_wasm_bytes(), cfg)
        .await
        .expect("kernel-wasm boots");

    let _id = spawn_mq_module(&kernel, "alpha", &tmp.path().join("sb-http"), false).await;

    // 1. Unauthenticated request blocked inside Kernel HTTP interceptor (`401` + CSP).
    let unauth = kernel
        .handle_http(HttpRequest {
            method: "GET".into(),
            path: "/api/alpha/ping".into(),
            headers: Vec::new(),
            body: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(unauth.status, 401);
    assert!(
        unauth
            .headers
            .iter()
            .any(|(k, _)| k == "content-security-policy")
    );

    // 2. Authenticated request routed by Kernel over MQ to `alpha`, stamped with CSP & hub header.
    let authed = kernel
        .handle_http(HttpRequest {
            method: "GET".into(),
            path: "/api/alpha/ping".into(),
            headers: vec![("x-ride-token".into(), "secret".into())],
            body: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(authed.status, 200);
    assert_eq!(
        String::from_utf8(authed.body).unwrap(),
        "http-ok:alpha:GET:/api/alpha/ping"
    );
    assert!(
        authed
            .headers
            .iter()
            .any(|(k, v)| k == "x-intercepted-by" && v == "ride-kernel")
    );

    // 3. Authenticated request to unmounted module returns `502` promptly (never hangs).
    let missing = tokio::time::timeout(
        Duration::from_millis(200),
        kernel.handle_http(HttpRequest {
            method: "GET".into(),
            path: "/api/missing/ping".into(),
            headers: vec![("x-ride-token".into(), "secret".into())],
            body: Vec::new(),
        }),
    )
    .await
    .expect("unmounted module HTTP route must fail fast")
    .unwrap();
    assert_eq!(missing.status, 502);

    kernel.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_wasm_kernels_bridge_sub_module_mq_and_liveliness() {
    let tmp = tempfile::tempdir().unwrap();
    let runtime = WasmRuntime::with_cache_dir(tmp.path().join("cwasm")).unwrap();
    let broker = TestMqBroker::default();

    let central = WasmKernelHandle::start(
        runtime.clone(),
        broker.connect(),
        kernel_wasm_bytes(),
        serde_json::to_vec(&serde_json::json!({ "role": "central", "node_id": "c0" })).unwrap(),
    )
    .await
    .expect("central kernel boots");

    let peer = WasmKernelHandle::start(
        runtime,
        broker.connect(),
        kernel_wasm_bytes(),
        serde_json::to_vec(&serde_json::json!({ "role": "peer", "node_id": "peer-1" })).unwrap(),
    )
    .await
    .expect("peer kernel boots");

    let _id = spawn_mq_module(&central, "alpha", &tmp.path().join("sb-central"), false).await;

    // 1. Peer Shell -> Peer Kernel WASM -> 4-primitive external MQ -> Central Kernel WASM
    //    -> local `alpha` mq-module -> reply back across external MQ -> Peer Shell!
    let mut peer_reply_sub = peer.subscribe("peer/rpc/reply").await.unwrap();
    peer.publish(
        "remote/central/demo/rpc/alpha",
        serde_json::to_vec(&serde_json::json!({
            "reply_to": "remote/peer-1/peer/rpc/reply",
            "body": "hello-across-kernels",
        }))
        .unwrap(),
    )
    .await
    .unwrap();
    let reply_msg = tokio::time::timeout(Duration::from_secs(5), peer_reply_sub.next())
        .await
        .expect("cross-kernel sub-module reply arrives")
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&reply_msg.payload).unwrap();
    assert_eq!(json["module_id"], "alpha");
    assert_eq!(json["echo"], "hello-across-kernels");

    // 2. Cross-kernel liveliness over 4-primitive external MQ using canonical base64url keys.
    let mut live = central
        .subscribe_liveliness("demo/*", true)
        .await
        .expect("central subscribes liveliness");
    let tok = peer
        .declare_liveliness("demo/worker")
        .await
        .expect("peer declares liveliness");
    let born = tokio::time::timeout(Duration::from_secs(3), live.next())
        .await
        .unwrap()
        .unwrap();
    assert!(born.alive);
    assert_eq!(
        decode_guest_liveliness_key(&born.key).unwrap(),
        (
            "peer-1".to_string(),
            "host/shell".to_string(),
            "demo/worker".to_string()
        )
    );

    peer.drop_liveliness(tok);
    let gone = tokio::time::timeout(Duration::from_secs(3), live.next())
        .await
        .unwrap()
        .unwrap();
    assert!(!gone.alive);
    assert_eq!(
        decode_guest_liveliness_key(&gone.key).unwrap(),
        (
            "peer-1".to_string(),
            "host/shell".to_string(),
            "demo/worker".to_string()
        )
    );

    peer.shutdown().await;
    central.shutdown().await;
}
