//! Core protocol assertions for `ride:kernel@0.1.2`: WIT contract purity,
//! semver matching, `request`/`gather`/`publish` semantics, RAII delivery drop,
//! and guest component tests.

mod acl_test;
mod component_test;
mod drain_test;
mod v3_bus_test;

use super::*;
use std::sync::Mutex;

struct StubPermModule {
    manifest: ModuleManifest,
    grants: PermissionGrants,
}

impl BusModule for StubPermModule {
    fn manifest(&self) -> ModuleManifest {
        self.manifest.clone()
    }

    fn grants(&self) -> PermissionGrants {
        self.grants.clone()
    }
}

pub(crate) fn mount_stub_manifest(
    orch: &Orchestrator,
    manifest: ModuleManifest,
    grants: PermissionGrants,
) -> ModuleKey {
    orch.bus()
        .mount_local(Arc::new(StubPermModule { manifest, grants }))
        .unwrap()
}

pub(crate) fn stub_manifest(id: &str, ops: &[(&str, &str, &str)]) -> ModuleManifest {
    let mut channels = serde_json::Map::new();
    let mut operations = serde_json::Map::new();
    for (i, &(addr, action, mode)) in ops.iter().enumerate() {
        let ch_key = format!("ch{i}");
        channels.insert(ch_key.clone(), serde_json::json!({ "address": addr }));
        operations.insert(
            format!("op{i}"),
            serde_json::json!({
                "action": action,
                "channel": { "$ref": format!("#/channels/{ch_key}") },
                "x-mode": mode,
            }),
        );
    }
    let spec: AsyncApiSpec = serde_json::from_value(serde_json::json!({
        "asyncapi": "3.0.0",
        "info": { "title": id, "version": "0.1.0" },
        "channels": channels,
        "operations": operations,
    }))
    .expect("valid test asyncapi");
    ModuleManifest::new(id)
        .with_asyncapi(spec)
        .expect("compiled test asyncapi")
}

pub(crate) fn virtual_manifest(id: &str, virtual_channels: &[&str]) -> ModuleManifest {
    let ops: Vec<(&str, &str, &str)> = virtual_channels
        .iter()
        .map(|&addr| (addr, "send", "virtual"))
        .collect();
    stub_manifest(id, &ops)
}

pub(crate) fn mount_stub_with_channels(
    orch: &Orchestrator,
    id: &str,
    ops: &[(&str, &str, &str)],
    allow_grants: &[&str],
) -> ModuleKey {
    let manifest = stub_manifest(id, ops);
    let mut grants = PermissionGrants::new();
    for &p in allow_grants {
        grants.insert(p.to_string(), PermissionDecision::Allow);
    }
    mount_stub_manifest(orch, manifest, grants)
}

#[test]
fn wit_protocol_is_purely_typed_without_shell_bloat() {
    let wit_def = include_str!("../../../wit/kernel.wit");
    assert_eq!(PROTOCOL_VERSION, "0.1.2");
    assert!(wit_def.contains("package ride:kernel@0.1.2;"));
    assert!(wit_def.contains("resource module-context"));
    assert!(wit_def.contains("resource delivery"));
    assert!(wit_def.contains("interface module-guest"));
    assert!(wit_def.contains("request: async func"));
    assert!(wit_def.contains("gather: async func"));
    assert!(wit_def.contains("publish: async func"));
    assert!(!wit_def.contains("resource context"));
    assert!(!wit_def.contains("next:"));
    assert!(!wit_def.contains("set-attr"));
    assert!(!wit_def.contains("emit:"));
    assert!(!wit_def.contains("record frame"));
    assert!(!wit_def.contains("export manifest"));
    assert!(!wit_def.contains("capability"));
    assert!(!wit_def.contains("catalog"));
    assert!(!wit_def.contains("register-provider"));
    assert!(!wit_def.contains("register-tool"));
    assert!(!wit_def.contains("chat-row"));
    assert!(!wit_def.contains("interface ui"));
    assert!(!wit_def.contains("interface client"));
    assert!(!wit_def.contains("interface workspace"));
}

#[test]
fn wit_interface_names_match_with_directional_semver_rules() {
    assert!(wit_interface_matches(
        "test:pkg/api@0.1.9",
        "test:pkg/api@0.1.0"
    ));
    assert!(!wit_interface_matches(
        "test:pkg/api@0.1.2",
        "test:pkg/api@0.1.3"
    ));
    assert!(!wit_interface_matches(
        "test:pkg/api@0.1.2-rc.1",
        "test:pkg/api@0.1.2"
    ));
    assert!(wit_interface_matches(
        "test:pkg/api@1.4.2",
        "test:pkg/api@1.0.0"
    ));
    assert!(!wit_interface_matches(
        "test:pkg/api@1.0.0",
        "test:pkg/api@1.4.2"
    ));
    assert!(!wit_interface_matches(
        "test:pkg/api@0.1.0",
        "test:pkg/api@0.2.0"
    ));
    assert!(!wit_interface_matches(
        "test:pkg/api@1.0.0",
        "test:pkg/api@2.0.0"
    ));
    assert!(!wit_interface_matches("test:pkg/api", "test:pkg/api@0.1.0"));
}

#[derive(Clone)]
pub(super) enum TestBehavior {
    Reply(&'static str),
    Fail(&'static str),
    EchoWithPeer,
    ReversePayload,
    RequestInner(&'static str),
    ReplyDropped,
}

pub(super) struct TestListenerModule {
    name: &'static str,
    subscriptions: Vec<String>,
    behavior: TestBehavior,
    visits: Arc<Mutex<Vec<String>>>,
}

impl BusModule for TestListenerModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new(self.name)
    }

    fn subscriptions(&self) -> Vec<String> {
        self.subscriptions.clone()
    }

    fn deliver(&self, bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        self.visits
            .lock()
            .unwrap()
            .push(format!("{}:{}", self.name, delivery.meta.channel));
        let behavior = self.behavior.clone();
        let bus = bus.clone();
        Box::pin(async move {
            match behavior {
                TestBehavior::Reply(value) => Ok(value.as_bytes().to_vec()),
                TestBehavior::Fail(message) => Err(message.to_string()),
                TestBehavior::EchoWithPeer => {
                    let peer = delivery.meta.peer.unwrap_or_default();
                    let body = String::from_utf8_lossy(&delivery.payload);
                    Ok(format!("{peer}:{body}").into_bytes())
                }
                TestBehavior::ReversePayload => {
                    if delivery.payload.is_empty() {
                        return Err("request delivered no payload".into());
                    }
                    Ok(delivery.payload.into_iter().rev().collect())
                }
                TestBehavior::RequestInner(channel) => {
                    let inner = bus
                        .request_from(
                            ModuleKey::new(delivery.meta.caller.as_str()),
                            delivery.meta.peer.clone(),
                            channel,
                            delivery.payload,
                            RequestOptions::default(),
                        )
                        .await?;
                    let mut out = b"outer:".to_vec();
                    out.extend_from_slice(&inner);
                    Ok(out)
                }
                TestBehavior::ReplyDropped => Ok(Vec::new()),
            }
        })
    }
}

pub(super) fn listener(
    name: &'static str,
    subscriptions: &[&str],
    behavior: TestBehavior,
    visits: Arc<Mutex<Vec<String>>>,
) -> TestListenerModule {
    TestListenerModule {
        name,
        subscriptions: subscriptions.iter().map(|s| s.to_string()).collect(),
        behavior,
        visits,
    }
}

pub(super) fn test_bus(modules: Vec<TestListenerModule>) -> Bus {
    let orchestrator = Orchestrator::new();
    for module in modules {
        orchestrator
            .mount_local(std::sync::Arc::new(module))
            .unwrap();
    }
    orchestrator.bus()
}

pub(super) async fn deliver_host(
    bus: &Bus,
    channel: &str,
    peer: &str,
    value: impl Into<Vec<u8>>,
) -> Result<Vec<u8>, String> {
    bus.request_from(
        ModuleKey::host("host"),
        Some(peer.to_string()),
        channel,
        value.into(),
        RequestOptions::default(),
    )
    .await
}

#[tokio::test]
async fn request_from_returns_the_listeners_json_response() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![listener(
        "local/echo-slice",
        &["test/ext/echo-slice"],
        TestBehavior::ReversePayload,
        visits,
    )]);
    let raw = deliver_host(
        &bus,
        "test/ext/echo-slice",
        "peer",
        serde_json::to_vec(&"abc").unwrap(),
    )
    .await
    .expect("the native listener wrote a response");
    let reply: String = serde_json::from_slice(&raw).unwrap();
    assert_eq!(reply, "cba");
}

#[tokio::test]
async fn a_delivered_frame_reaches_its_listener_with_the_peer() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![listener(
        "local/chat",
        &["test/ext/chat"],
        TestBehavior::EchoWithPeer,
        visits.clone(),
    )]);
    let reply = deliver_host(&bus, "test/ext/chat", "peer-7", "hello")
        .await
        .expect("listener handles delivery");
    assert_eq!(reply, b"peer-7:hello");
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["local/chat:test/ext/chat"]
    );
}

#[tokio::test]
async fn a_publish_reaches_every_listener_asynchronously() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![
        listener(
            "local/first",
            &["test/ext/models"],
            TestBehavior::Fail("subscriber error is isolated"),
            visits.clone(),
        ),
        listener(
            "local/second",
            &["test/ext/models"],
            TestBehavior::Reply("ok"),
            visits.clone(),
        ),
    ]);
    bus.publish("test/ext/models", Some("peer"), b"refresh".to_vec(), None)
        .await
        .expect("publish returns Ok immediately");
    bus.flush_observers().await;
    let mut seen = visits.lock().unwrap().clone();
    seen.sort();
    assert_eq!(
        seen,
        vec![
            "local/first:test/ext/models".to_string(),
            "local/second:test/ext/models".to_string(),
        ]
    );
}

#[tokio::test]
async fn a_failing_listener_returns_its_error() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![listener(
        "local/broken",
        &["test/ext/fail"],
        TestBehavior::Fail("broken disk"),
        visits,
    )]);
    let err = deliver_host(&bus, "test/ext/fail", "peer", "body")
        .await
        .expect_err("failure returns Err");
    assert_eq!(err, "broken disk");
}

#[tokio::test]
async fn a_channel_nobody_subscribes_is_refused() {
    let bus = test_bus(Vec::new());
    let err = deliver_host(&bus, "test/ext/ghost", "peer", "hello")
        .await
        .expect_err("no subscriber exists");
    assert!(err.contains("no listener subscribes to channel"), "{err}");
}

#[tokio::test]
async fn a_listener_can_request_another_channel_from_inside_deliver() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![
        listener(
            "local/outer",
            &["test/ext/outer"],
            TestBehavior::RequestInner("test/ext/inner"),
            visits.clone(),
        ),
        listener(
            "local/inner",
            &["test/ext/inner"],
            TestBehavior::EchoWithPeer,
            visits.clone(),
        ),
    ]);
    let reply = deliver_host(&bus, "test/ext/outer", "peer-2", "ping")
        .await
        .expect("nested request succeeds");
    assert_eq!(reply, b"outer:peer-2:ping");
}

#[tokio::test]
async fn binary_bytes_survive_a_round_trip_that_is_not_utf8() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![listener(
        "local/bin",
        &["test/ext/bin"],
        TestBehavior::ReversePayload,
        visits,
    )]);
    let raw = vec![0xff, 0x00, 0xfe, 0x80];
    let reply = bus
        .request_from(
            ModuleKey::host("host"),
            None,
            "test/ext/bin",
            raw.clone(),
            RequestOptions::default(),
        )
        .await
        .expect("binary payload survives");
    assert_eq!(reply, vec![0x80, 0xfe, 0x00, 0xff]);
}

#[tokio::test]
async fn delivery_drop_resolves_with_empty_ok() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![listener(
        "local/silent",
        &["test/ext/silent"],
        TestBehavior::ReplyDropped,
        visits,
    )]);
    let reply = deliver_host(&bus, "test/ext/silent", "peer", Vec::new())
        .await
        .expect("empty Ok reply succeeds");
    assert!(reply.is_empty());
}
