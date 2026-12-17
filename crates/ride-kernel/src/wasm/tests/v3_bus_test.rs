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
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/b-ok",
        &["local/test#ext/tools"],
        |_bus, _d| Box::pin(async move { Ok(br#"["bash"]"#.to_vec()) }),
    )));
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/b-err",
        &["local/test#ext/tools"],
        |_bus, _d| Box::pin(async { Err("bad contributor".to_string()) }),
    )));
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/b-slow",
        &["local/test#ext/tools"],
        |_bus, _d| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(br#"["late"]"#.to_vec())
            })
        },
    )));

    let bus = orch.bus();
    let contributions = bus
        .gather_from(
            ModuleKey::host("host"),
            None,
            "local/test#ext/tools",
            b"{}".to_vec(),
            Some(40),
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
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/observer",
        &["host/kernel#machine/join", "host/kernel#machine/leave"],
        move |_bus, d| {
            let log = Arc::clone(&log_a);
            Box::pin(async move {
                let text = String::from_utf8(d.payload).unwrap();
                if d.meta.channel.ends_with("join") {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                log.lock()
                    .unwrap()
                    .push(format!("{}:{text}", d.meta.channel));
                Ok(Vec::new())
            })
        },
    )));

    let bus = orch.bus();
    bus.publish(
        "host/kernel#machine/join",
        Some("peer-1"),
        b"joined".to_vec(),
        Some("peer-1"),
    )
    .await
    .unwrap();
    bus.publish(
        "host/kernel#machine/leave",
        Some("peer-1"),
        b"left".to_vec(),
        Some("peer-1"),
    )
    .await
    .unwrap();
    bus.flush_observers().await;

    assert_eq!(
        log.lock().unwrap().as_slice(),
        &[
            "host/kernel#machine/join:joined".to_string(),
            "host/kernel#machine/leave:left".to_string(),
        ],
        "same ordering_key across distinct channels must serialize FIFO"
    );
}

#[tokio::test]
async fn request_prefers_exact_and_origin_owner_and_honors_target() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let orch = Orchestrator::new();

    let v_wild = Arc::clone(&visits);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/other",
        &["ghcr.io/other/worker#*"],
        move |_bus, _d| {
            let v = Arc::clone(&v_wild);
            Box::pin(async move {
                v.lock().unwrap().push("local/other".to_string());
                Ok(b"wild".to_vec())
            })
        },
    )));
    let v_owner = Arc::clone(&visits);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "ghcr.io/other/worker",
        &["ghcr.io/other/worker#work"],
        move |_bus, _d| {
            let v = Arc::clone(&v_owner);
            Box::pin(async move {
                v.lock().unwrap().push("ghcr.io/other/worker".to_string());
                Ok(b"owner".to_vec())
            })
        },
    )));

    let bus = orch.bus();
    let reply = bus
        .request_from(
            ModuleKey::host("host"),
            None,
            "ghcr.io/other/worker#work",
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
            "ghcr.io/other/worker#work",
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
            "ghcr.io/other/worker#work",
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
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/slow",
        &["local/test#slow"],
        |_bus, _d| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(b"late".to_vec())
            })
        },
    )));
    let err = orch
        .bus()
        .request_from(
            ModuleKey::host("host"),
            None,
            "local/test#slow",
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
