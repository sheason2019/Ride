//! Unit tests for `ride:kernel@0.1.2` flat NATS-style bus semantics:
//! `gather` fan-out & timeout isolation, unified cross-channel per-key FIFO `publish`,
//! origin-ownership routing priority, targeted delivery, and `request` timeouts.

use super::super::*;
use std::sync::Mutex;
use std::time::Duration;

type CustomHandler =
    Arc<dyn Fn(Bus, Delivery) -> BoxFuture<'static, Result<Vec<u8>, String>> + Send + Sync>;

struct CustomFnModule {
    id: &'static str,
    subscriptions: Vec<String>,
    handler: CustomHandler,
}

impl CustomFnModule {
    fn new(
        id: &'static str,
        subscriptions: &[&str],
        handler: impl Fn(Bus, Delivery) -> BoxFuture<'static, Result<Vec<u8>, String>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            id,
            subscriptions: subscriptions.iter().map(|s| s.to_string()).collect(),
            handler: Arc::new(handler),
        }
    }
}

impl BusModule for CustomFnModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new(self.id)
    }

    fn subscriptions(&self) -> Vec<String> {
        self.subscriptions.clone()
    }

    fn deliver(&self, bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        (self.handler)(bus.clone(), delivery)
    }
}

#[tokio::test]
async fn gather_fans_out_concurrently_isolates_errors_and_timeouts() {
    let orch = Orchestrator::new();
    orch.mount_local(Arc::new(CustomFnModule::new(
        "local/b-ok",
        &["test/ext/tools"],
        |_bus, _d| Box::pin(async move { Ok(br#"["bash"]"#.to_vec()) }),
    )))
    .unwrap();
    orch.mount_local(Arc::new(CustomFnModule::new(
        "local/b-err",
        &["test/ext/tools"],
        |_bus, _d| Box::pin(async { Err("bad contributor".to_string()) }),
    )))
    .unwrap();
    orch.mount_local(Arc::new(CustomFnModule::new(
        "local/b-slow",
        &["test/ext/tools"],
        |_bus, _d| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(br#"["late"]"#.to_vec())
            })
        },
    )))
    .unwrap();

    let bus = orch.bus();
    let contributions = bus
        .gather_from(
            ModuleKey::host("host"),
            None,
            "test/ext/tools",
            b"{}".to_vec(),
            GatherOptions {
                scope: GatherScope::Local,
                timeout_ms: Some(40),
                trace_id: None,
            },
        )
        .await
        .expect("gather succeeds even when one contributor errors and one times out");
    assert_eq!(contributions.len(), 3);
    assert_eq!(contributions[0].source, ModuleKey::new("local/b-err"));
    assert_eq!(
        contributions[0].outcome.as_ref().unwrap_err(),
        "bad contributor"
    );
    assert_eq!(contributions[1].source, ModuleKey::new("local/b-ok"));
    assert_eq!(contributions[1].outcome.as_ref().unwrap(), br#"["bash"]"#);
    assert_eq!(contributions[2].source, ModuleKey::new("local/b-slow"));
    assert!(
        contributions[2]
            .outcome
            .as_ref()
            .unwrap_err()
            .contains("timed out")
    );
}

#[tokio::test]
async fn publish_preserves_per_key_fifo_within_and_across_channels() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let orch = Orchestrator::new();

    let log_a = Arc::clone(&log);
    orch.mount_local(Arc::new(CustomFnModule::new(
        "local/observer",
        &["test/ext/fifo/a", "test/ext/fifo/b"],
        move |_bus, d| {
            let log = Arc::clone(&log_a);
            Box::pin(async move {
                let text = String::from_utf8(d.payload).unwrap();
                if d.meta.channel.ends_with("/a") {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                log.lock()
                    .unwrap()
                    .push(format!("{}:{text}", d.meta.channel));
                Ok(Vec::new())
            })
        },
    )))
    .unwrap();

    let bus = orch.bus();
    bus.publish(
        "test/ext/fifo/a",
        Some("peer-1"),
        b"first".to_vec(),
        Some("peer-1"),
    )
    .await
    .unwrap();
    bus.publish(
        "test/ext/fifo/b",
        Some("peer-1"),
        b"second".to_vec(),
        Some("peer-1"),
    )
    .await
    .unwrap();
    bus.flush_observers().await;

    assert_eq!(
        log.lock().unwrap().as_slice(),
        &[
            "test/ext/fifo/a:first".to_string(),
            "test/ext/fifo/b:second".to_string(),
        ],
        "same ordering_key across distinct channels must serialize FIFO"
    );
}

#[tokio::test]
async fn request_prefers_exact_and_origin_owner_and_honors_target() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let orch = Orchestrator::new();

    let v_wild = Arc::clone(&visits);
    orch.mount_local(Arc::new(CustomFnModule::new(
        "local/other",
        &["worker/ext/*"],
        move |_bus, _d| {
            let v = Arc::clone(&v_wild);
            Box::pin(async move {
                v.lock().unwrap().push("local/other".to_string());
                Ok(b"wild".to_vec())
            })
        },
    )))
    .unwrap();
    let v_owner = Arc::clone(&visits);
    orch.mount_local(Arc::new(CustomFnModule::new(
        "ghcr.io/other/worker",
        &["worker/ext/work"],
        move |_bus, _d| {
            let v = Arc::clone(&v_owner);
            Box::pin(async move {
                v.lock().unwrap().push("ghcr.io/other/worker".to_string());
                Ok(b"owner".to_vec())
            })
        },
    )))
    .unwrap();

    let bus = orch.bus();
    let reply = bus
        .request_from(
            ModuleKey::host("host"),
            None,
            "worker/ext/work",
            Vec::new(),
            RequestOptions::default(),
        )
        .await
        .expect("owner exact route wins");
    assert_eq!(reply, b"owner");
    assert_eq!(visits.lock().unwrap().as_slice(), &["ghcr.io/other/worker"]);

    let targeted = bus
        .request_from(
            ModuleKey::host("host"),
            None,
            "worker/ext/work",
            Vec::new(),
            RequestOptions {
                target: Some(ModuleKey::new("local/other")),
                ..Default::default()
            },
        )
        .await
        .expect("explicit target overrides default ranking");
    assert_eq!(targeted, b"wild");

    let err = bus
        .request_from(
            ModuleKey::host("host"),
            None,
            "worker/ext/work",
            Vec::new(),
            RequestOptions {
                target: Some(ModuleKey::new("local/missing")),
                ..Default::default()
            },
        )
        .await
        .expect_err("missing target must error");
    assert!(err.contains("does not listen"), "{err}");
}

#[tokio::test]
async fn request_timeout_triggers_clean_error() {
    let orch = Orchestrator::new();
    orch.mount_local(Arc::new(CustomFnModule::new(
        "local/slow",
        &["test/ext/slow"],
        |_bus, _d| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(b"late".to_vec())
            })
        },
    )))
    .unwrap();
    let err = orch
        .bus()
        .request_from(
            ModuleKey::host("host"),
            None,
            "test/ext/slow",
            Vec::new(),
            RequestOptions {
                timeout_ms: Some(25),
                ..Default::default()
            },
        )
        .await
        .expect_err("request times out");
    assert!(err.contains("timed out"), "{err}");
}

struct StreamingFnModule {
    id: &'static str,
    subscriptions: Vec<String>,
}

impl BusModule for StreamingFnModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new(self.id)
    }

    fn subscriptions(&self) -> Vec<String> {
        self.subscriptions.clone()
    }

    fn deliver_stream(
        &self,
        _bus: &Bus,
        delivery: Delivery,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Vec<u8>, String>>, String>> {
        Box::pin(async move {
            if delivery.payload == b"fail-open" {
                return Err("open refused".to_string());
            }
            let items = if delivery.payload == b"fail-mid" {
                vec![Ok(b"c1".to_vec()), Err("mid failed".to_string())]
            } else {
                vec![Ok(b"c1".to_vec()), Ok(b"c2".to_vec()), Ok(b"c3".to_vec())]
            };
            Ok(futures::stream::iter(items).boxed())
        })
    }
}

#[tokio::test]
async fn request_stream_delivers_chunks_and_propagates_errors() {
    use futures::StreamExt;
    let orch = Orchestrator::new();
    orch.mount_local(Arc::new(StreamingFnModule {
        id: "local/streamer",
        subscriptions: vec![
            "streamer/a/b/c".into(),
            "streamer/open".into(),
            "streamer/mid".into(),
        ],
    }))
    .unwrap();
    let bus = orch.bus();

    let mut s = bus
        .request_stream_from_chain(
            ModuleKey::host("host"),
            vec![ModuleKey::host("host")],
            None,
            "streamer/a/b/c",
            Vec::new(),
            RequestOptions::default(),
        )
        .await
        .expect("stream opens");
    let mut got = Vec::new();
    while let Some(chunk) = s.next().await {
        got.push(chunk.unwrap());
    }
    assert_eq!(got, vec![b"c1".to_vec(), b"c2".to_vec(), b"c3".to_vec()]);

    let open_err = bus
        .request_stream_from_chain(
            ModuleKey::host("host"),
            vec![ModuleKey::host("host")],
            None,
            "streamer/open",
            b"fail-open".to_vec(),
            RequestOptions::default(),
        )
        .await;
    assert!(open_err.is_err());

    let mut mid = bus
        .request_stream_from_chain(
            ModuleKey::host("host"),
            vec![ModuleKey::host("host")],
            None,
            "streamer/mid",
            b"fail-mid".to_vec(),
            RequestOptions::default(),
        )
        .await
        .expect("mid-stream opens");
    assert_eq!(mid.next().await.unwrap().unwrap(), b"c1");
    assert_eq!(mid.next().await.unwrap().unwrap_err(), "mid failed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn liveliness_enforces_asyncapi_acl_and_history_on_local_bus() {
    let orch = Orchestrator::new();
    let bus = orch.bus();
    let spec: AsyncApiSpec = serde_json::from_value(serde_json::json!({
        "asyncapi": "3.0.0",
        "info": { "title": "svc", "version": "0.1.0" },
        "channels": {
            "w1": { "address": "svc/workers/w1" }
        },
        "operations": {
            "announce": {
                "action": "send",
                "channel": { "$ref": "#/channels/w1" },
                "x-mode": "liveliness"
            }
        }
    }))
    .unwrap();
    let owner_manifest = ModuleManifest::new("local/svc")
        .with_asyncapi(spec)
        .unwrap();
    let other_manifest = ModuleManifest::new("local/intruder");
    crate::wasm::tests::mount_stub_manifest(&orch, owner_manifest.clone(), PermissionGrants::new());
    crate::wasm::tests::mount_stub_manifest(&orch, other_manifest.clone(), PermissionGrants::new());

    assert!(
        bus.declare_liveliness(&ModuleKey::new("local/intruder"), "svc/workers/w1")
            .await
            .is_err()
    );
    assert!(
        bus.declare_liveliness(&ModuleKey::new("local/svc"), "kernel/link/up")
            .await
            .is_err()
    );
    assert!(
        bus.declare_liveliness(&ModuleKey::new("local/svc"), "svc/*")
            .await
            .is_err()
    );

    let token = bus
        .declare_liveliness(&ModuleKey::new("local/svc"), "svc/workers/w1")
        .await
        .expect("owner declares liveliness");

    let mut rx = bus
        .subscribe_liveliness("svc/workers/*", true)
        .await
        .expect("subscribe liveliness");
    let first = tokio::time::timeout(std::time::Duration::from_secs(3), rx.next())
        .await
        .expect("history event within timeout")
        .expect("history replays live token");
    assert!(first.alive);
    assert_eq!(first.channel, "svc/workers/w1");

    drop(token);
    let second = tokio::time::timeout(std::time::Duration::from_secs(3), rx.next())
        .await
        .expect("delete event within timeout")
        .expect("undeclare emits alive=false");
    assert!(!second.alive);
    assert_eq!(second.channel, "svc/workers/w1");
    drop(rx);
}

#[tokio::test]
async fn paste_channel_enforces_dispatch_authority_and_chat_optional_dependency() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dispatch_json = crate::asyncapi::bundle::bundle_manifest_file(
        &repo_root.join("crates/ride-std-ext/ride-std-ext-dispatch/module.json"),
        None,
    )
    .unwrap()
    .json;
    let chat_json = crate::asyncapi::bundle::bundle_manifest_file(
        &repo_root.join("crates/ride-std/ride-std-chat/module.json"),
        None,
    )
    .unwrap()
    .json;
    let dispatch_manifest = ModuleManifest::parse(&dispatch_json).unwrap();
    let chat_manifest = ModuleManifest::parse(&chat_json).unwrap();

    let chat_compiled =
        CompiledAsyncApi::compile(chat_manifest.asyncapi.as_ref().unwrap()).unwrap();
    assert!(
        chat_compiled
            .required_upstream_calls()
            .iter()
            .all(|op| op.pattern != "peer/ext/paste"),
        "peer/ext/paste must stay optional for ride-std-chat"
    );

    let rogue_spec: AsyncApiSpec = serde_json::from_value(serde_json::json!({
        "asyncapi": "3.0.0",
        "info": { "title": "rogue", "version": "0.1.0" },
        "channels": {
            "paste": { "address": "peer/ext/paste" }
        },
        "operations": {
            "callPaste": {
                "action": "send",
                "channel": { "$ref": "#/channels/paste" },
                "x-mode": "request",
                "x-locality": "local"
            }
        }
    }))
    .unwrap();
    let rogue_manifest = ModuleManifest::new("local/rogue")
        .with_asyncapi(rogue_spec)
        .unwrap();

    let orch = Orchestrator::new();
    let bus = orch.bus();
    crate::wasm::tests::mount_stub_manifest(&orch, dispatch_manifest, PermissionGrants::new());
    crate::wasm::tests::mount_stub_manifest(&orch, chat_manifest, PermissionGrants::new());
    crate::wasm::tests::mount_stub_manifest(&orch, rogue_manifest, PermissionGrants::new());

    let auth = bus.find_channel_authority("peer/ext/paste").unwrap();
    assert_eq!(auth.provider, "ghcr.io/sheason2019/ride-std-ext-dispatch");
    assert_eq!(auth.default_permission, DefaultPermission::Approve);
    assert_eq!(auth.allow_list, vec!["ghcr.io/sheason2019/ride-std-chat"]);

    let chat_ok = bus
        .authorize_and_validate_outbound(crate::wasm::authz::OutboundCallCtx {
            caller: &ModuleKey::new("ghcr.io/sheason2019/ride-std-chat"),
            action: OperationAction::Send,
            mode: OperationMode::Request,
            channel: "peer/ext/paste",
            payload: br#"{"text":"/tmp/x.png"}"#,
            call_chain: &[ModuleKey::new("ghcr.io/sheason2019/ride-std-chat")],
            timeout: Some(std::time::Duration::from_millis(50)),
            from_network: false,
        })
        .await;
    if let Err(err) = chat_ok {
        panic!("chat must be allowed: {err}");
    }

    let rogue_err = bus
        .authorize_and_validate_outbound(crate::wasm::authz::OutboundCallCtx {
            caller: &ModuleKey::new("local/rogue"),
            action: OperationAction::Send,
            mode: OperationMode::Request,
            channel: "peer/ext/paste",
            payload: br#"{"text":"/tmp/x.png"}"#,
            call_chain: &[ModuleKey::new("local/rogue")],
            timeout: Some(std::time::Duration::from_millis(50)),
            from_network: false,
        })
        .await;
    assert!(rogue_err.is_err(), "rogue caller must not pass ACL");
}
