//! Core protocol assertions for `ride:kernel@0.4.0`: WIT contract purity,
//! semver matching, `call`/`publish` chain semantics, recursion, draining, and
//! real WASIp3 guest component borrow<context> tests.

use super::*;
use crate::wasm::network::{CHAIN_FINISHED, FrameMeta, NetworkHub};
use std::sync::Mutex;

#[test]
fn wit_protocol_is_purely_typed_without_shell_bloat() {
    assert_eq!(PROTOCOL_VERSION, "0.4.0");
    assert!(WIT_DEFINITION.contains("package ride:kernel@0.4.0;"));
    assert!(WIT_DEFINITION.contains("resource module-context"));
    assert!(WIT_DEFINITION.contains("interface module-guest"));
    assert!(WIT_DEFINITION.contains("call: async func"));
    assert!(WIT_DEFINITION.contains("gather: async func"));
    assert!(WIT_DEFINITION.contains("publish: async func"));
    assert!(!WIT_DEFINITION.contains("emit:"));
    assert!(!WIT_DEFINITION.contains("record frame"));
    assert!(!WIT_DEFINITION.contains("export manifest"));
    assert!(!WIT_DEFINITION.contains("capability"));
    assert!(!WIT_DEFINITION.contains("catalog"));
    assert!(!WIT_DEFINITION.contains("register-provider"));
    assert!(!WIT_DEFINITION.contains("register-tool"));
    assert!(!WIT_DEFINITION.contains("chat-row"));
    assert!(!WIT_DEFINITION.contains("interface ui"));
    assert!(!WIT_DEFINITION.contains("interface client"));
    assert!(!WIT_DEFINITION.contains("interface workspace"));
}

#[test]
fn wit_interface_names_match_with_semver_rules() {
    assert!(wit_interface_matches(
        "test:onion/limit@0.1.0",
        "test:onion/limit@0.1.9"
    ));
    assert!(wit_interface_matches(
        "test:onion/limit@1.0.0",
        "test:onion/limit@1.4.2"
    ));
    assert!(!wit_interface_matches(
        "test:onion/limit@0.1.0",
        "test:onion/limit@0.2.0"
    ));
    assert!(!wit_interface_matches(
        "test:onion/limit@1.0.0",
        "test:onion/limit@2.0.0"
    ));
    assert!(!wit_interface_matches(
        "test:onion/limit",
        "test:onion/limit@0.1.0"
    ));
}

#[derive(Clone)]
pub(super) enum NetworkBehavior {
    WriteAttrThenNext(&'static str, &'static str),
    WriteAttrThenEnd(&'static str, &'static str),
    WriteResponse(&'static str),
    Fail(&'static str),
    CatchThenNext(&'static str),
    CallInnerThenNext(&'static str),
    WrapWriteAttr(&'static str, &'static str, &'static str),
    WriteChainId(&'static str),
    ReverseFrame,
    NestedThenContinue,
}

pub(super) struct TestListenerModule {
    name: &'static str,
    visibility: ChannelVisibility,
    priority: i32,
    listens: Vec<String>,
    behavior: NetworkBehavior,
    visits: Arc<Mutex<Vec<String>>>,
}

impl TestListenerModule {
    pub(super) fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }
}

impl BusModule for TestListenerModule {
    fn manifest(&self) -> ModuleManifest {
        let mut manifest = ModuleManifest::new(self.name);
        for channel in &self.listens {
            manifest = manifest.with_listen_spec(
                ListenSpec::new(channel, self.visibility).with_priority(self.priority),
            );
        }
        manifest
    }

    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        self.visits
            .lock()
            .unwrap()
            .push(format!("{}:{}", self.name, invocation.channel));
        let behavior = self.behavior.clone();
        let bus = bus.clone();
        Box::pin(async move {
            let chain = invocation.chain_id;
            let next_step = invocation.step_index + 1;
            match behavior {
                NetworkBehavior::WriteAttrThenNext(key, value) => {
                    bus.network
                        .set_attr(chain, key.to_string(), value.as_bytes().to_vec());
                    bus.run_network_frame(chain, invocation.frame_id, next_step)
                        .await
                }
                NetworkBehavior::WriteAttrThenEnd(key, value) => {
                    bus.network
                        .set_attr(chain, key.to_string(), value.as_bytes().to_vec());
                    Ok(())
                }
                NetworkBehavior::WriteResponse(value) => {
                    bus.network.set_response(chain, value.as_bytes().to_vec());
                    Ok(())
                }
                NetworkBehavior::Fail(message) => Err(message.to_string()),
                NetworkBehavior::CatchThenNext(key) => {
                    let caught = bus
                        .run_network_frame(chain, invocation.frame_id, next_step)
                        .await
                        .err();
                    bus.network.set_attr(
                        chain,
                        key.to_string(),
                        caught.unwrap_or_default().into_bytes(),
                    );
                    Ok(())
                }
                NetworkBehavior::WrapWriteAttr(key, before, after) => {
                    bus.network
                        .set_attr(chain, key.to_string(), before.as_bytes().to_vec());
                    bus.run_network_frame(chain, invocation.frame_id, next_step)
                        .await?;
                    bus.network
                        .set_attr(chain, key.to_string(), after.as_bytes().to_vec());
                    Ok(())
                }
                NetworkBehavior::WriteChainId(key) => {
                    bus.network
                        .set_attr(chain, key.to_string(), chain.to_le_bytes().to_vec());
                    Ok(())
                }
                NetworkBehavior::ReverseFrame => {
                    let frame = bus.network.request(chain);
                    if frame.is_empty() {
                        return Err("slice_call delivered no frame".into());
                    }
                    let reversed: Vec<u8> = frame.into_iter().rev().collect();
                    bus.network.set_response(chain, reversed);
                    Ok(())
                }
                NetworkBehavior::CallInnerThenNext(key) => {
                    let inner = bus.network.open();
                    let wrote = bus
                        .call_on_chain(
                            inner,
                            ModuleKey::host("host"),
                            None,
                            "local/test#inner",
                            CallOptions::default(),
                        )
                        .await;
                    bus.network.retire(inner);
                    bus.network.close(inner);
                    bus.network
                        .set_attr(chain, key.to_string(), format!("{wrote:?}").into_bytes());
                    bus.run_network_frame(chain, invocation.frame_id, next_step)
                        .await
                }
                NetworkBehavior::NestedThenContinue => {
                    let inner = bus.network.open();
                    bus.call_on_chain(
                        inner,
                        ModuleKey::host("host"),
                        None,
                        "local/test#inner",
                        CallOptions::default(),
                    )
                    .await?;
                    bus.network.retire(inner);
                    bus.network.close(inner);
                    bus.run_network_frame(chain, invocation.frame_id, next_step)
                        .await
                }
            }
        })
    }
}

pub(super) fn listener(
    name: &'static str,
    visibility: ChannelVisibility,
    listens: &[&str],
    behavior: NetworkBehavior,
    visits: Arc<Mutex<Vec<String>>>,
) -> TestListenerModule {
    TestListenerModule {
        name,
        visibility,
        priority: 0,
        listens: listens.iter().map(|name| name.to_string()).collect(),
        behavior,
        visits,
    }
}

pub(super) fn network_bus(modules: Vec<TestListenerModule>) -> (Bus, Arc<NetworkHub>) {
    let mut orchestrator = Orchestrator::new();
    for module in modules {
        orchestrator = orchestrator.with_module(module);
    }
    let bus = orchestrator.bus();
    let network = Arc::clone(&bus.network);
    (bus, network)
}

#[tokio::test]
async fn slice_call_returns_the_listeners_response() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _) = network_bus(vec![listener(
        "echo-slice",
        ChannelVisibility::Public,
        &["local/test#echo-slice"],
        NetworkBehavior::ReverseFrame,
        visits,
    )]);
    let reply = bus
        .slice_call::<_, String>("local/test#echo-slice", &"abc".to_string())
        .await
        .expect("the native listener wrote a response");
    assert_eq!(reply, "cba");
}

#[tokio::test]
async fn a_listener_chain_runs_in_priority_and_topological_order() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![
        listener(
            "core",
            ChannelVisibility::Public,
            &["local/test#dispatch"],
            NetworkBehavior::WriteAttrThenEnd("core", "1"),
            visits.clone(),
        ),
        listener(
            "intercept",
            ChannelVisibility::Public,
            &["local/test#dispatch"],
            NetworkBehavior::WriteAttrThenNext("intercept", "1"),
            visits.clone(),
        )
        .with_priority(-1),
    ]);
    let chain = network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#dispatch",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &[
            "intercept:local/test#dispatch".to_string(),
            "core:local/test#dispatch".to_string()
        ]
    );
}

#[tokio::test]
async fn a_delivered_frame_reaches_its_listener_with_the_peer() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _network) = network_bus(vec![listener(
        "client",
        ChannelVisibility::Public,
        &[LINK_GONE_CHANNEL],
        NetworkBehavior::WriteAttrThenEnd("heard", "1"),
        visits.clone(),
    )]);
    bus.dispatch_ingress(LINK_GONE_CHANNEL, "machine@abc", String::new())
        .await
        .unwrap();
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &[format!("client:{LINK_GONE_CHANNEL}")]
    );
}

#[tokio::test]
async fn a_publish_reaches_every_listener_even_when_one_does_not_call_next() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _network) = network_bus(vec![
        listener(
            "first",
            ChannelVisibility::Public,
            &[LINK_GONE_CHANNEL],
            NetworkBehavior::WriteAttrThenEnd("first", "1"),
            visits.clone(),
        ),
        listener(
            "second",
            ChannelVisibility::Public,
            &[LINK_GONE_CHANNEL],
            NetworkBehavior::WriteAttrThenEnd("second", "1"),
            visits.clone(),
        ),
    ]);
    bus.publish(LINK_GONE_CHANNEL, Some("machine@abc"), Vec::new(), None)
        .await
        .unwrap();
    bus.flush_observers().await;
    let mut recorded = visits.lock().unwrap().clone();
    recorded.sort();
    assert_eq!(
        recorded,
        vec![
            format!("first:{LINK_GONE_CHANNEL}"),
            format!("second:{LINK_GONE_CHANNEL}")
        ]
    );
}

#[tokio::test]
async fn an_optional_channel_with_no_listener_is_a_no_op() {
    let (bus, network) = network_bus(vec![]);
    let chain = network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "no-such-hook",
        CallOptions {
            optional: true,
            ..CallOptions::default()
        },
    )
    .await
    .expect("the optional call itself succeeds");
    assert!(
        bus.call_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "local/test#no-such-hook",
            CallOptions::default(),
        )
        .await
        .is_err()
    );
    network.retire(chain);
    network.close(chain);
}

#[tokio::test]
async fn a_listener_keeps_working_after_next_returns() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![
        listener(
            "outer",
            ChannelVisibility::Public,
            &["local/test#rpc"],
            NetworkBehavior::CatchThenNext("after"),
            visits,
        )
        .with_priority(-1),
        listener(
            "inner",
            ChannelVisibility::Public,
            &["local/test#rpc"],
            NetworkBehavior::WriteAttrThenEnd("inner", "seen"),
            Arc::new(Mutex::new(Vec::new())),
        ),
    ]);
    let chain = network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#rpc",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        network.get_attr(chain, "inner").as_deref(),
        Some(&b"seen"[..])
    );
    assert_eq!(network.get_attr(chain, "after").as_deref(), Some(&b""[..]));
}

#[tokio::test]
async fn a_listener_that_does_not_call_next_ends_the_chain() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![
        listener(
            "first",
            ChannelVisibility::Public,
            &["local/test#agents"],
            NetworkBehavior::WriteAttrThenEnd("stop", "here"),
            visits.clone(),
        ),
        listener(
            "second",
            ChannelVisibility::Public,
            &["local/test#agents"],
            NetworkBehavior::WriteAttrThenEnd("unreachable", "no"),
            visits.clone(),
        ),
    ]);
    let chain = network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#agents",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(visits.lock().unwrap().len(), 1);
    assert!(network.get_attr(chain, "unreachable").is_none());
}

#[tokio::test]
async fn a_failing_listener_fails_the_chain_and_an_outer_one_can_catch_it() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![
        listener(
            "outer",
            ChannelVisibility::Public,
            &["local/test#models"],
            NetworkBehavior::CatchThenNext("caught"),
            visits,
        )
        .with_priority(-1),
        listener(
            "broken",
            ChannelVisibility::Public,
            &["local/test#models"],
            NetworkBehavior::Fail("nope"),
            Arc::new(Mutex::new(Vec::new())),
        ),
    ]);
    let chain = network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#models",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        network.get_attr(chain, "caught").as_deref(),
        Some(&b"nope"[..])
    );
}

#[tokio::test]
async fn an_uncaught_failure_reaches_the_emitter() {
    let (bus, network) = network_bus(vec![listener(
        "broken",
        ChannelVisibility::Public,
        &["local/test#models"],
        NetworkBehavior::Fail("kaboom"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let chain = network.open();
    assert_eq!(
        bus.call_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "local/test#models",
            CallOptions::default(),
        )
        .await
        .unwrap_err(),
        "kaboom".to_string()
    );
}

#[tokio::test]
async fn a_listener_can_emit_a_chain_of_its_own() {
    let (bus, network) = network_bus(vec![
        listener(
            "outer",
            ChannelVisibility::Public,
            &["local/test#agent-events"],
            NetworkBehavior::CallInnerThenNext("inner-outcome"),
            Arc::new(Mutex::new(Vec::new())),
        ),
        listener(
            "inner",
            ChannelVisibility::Public,
            &["local/test#inner"],
            NetworkBehavior::WriteAttrThenEnd("inner-wrote", "yes"),
            Arc::new(Mutex::new(Vec::new())),
        ),
    ]);
    let chain = network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#agent-events",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        network.get_attr(chain, "inner-outcome").as_deref(),
        Some(&b"Ok(())"[..])
    );
}

#[tokio::test]
async fn two_chains_never_share_bytes() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![listener(
        "writer",
        ChannelVisibility::Public,
        &["local/test#rpc"],
        NetworkBehavior::WriteAttrThenEnd("k", "v"),
        visits,
    )]);
    let first = network.open();
    let second = network.open();
    let (left, right) = futures::future::join(
        bus.call_on_chain(
            first,
            ModuleKey::host("host"),
            None,
            "local/test#rpc",
            CallOptions::default(),
        ),
        bus.call_on_chain(
            second,
            ModuleKey::host("host"),
            None,
            "local/test#rpc",
            CallOptions::default(),
        ),
    )
    .await;
    left.unwrap();
    right.unwrap();
    assert_eq!(network.get_attr(first, "k").as_deref(), Some(&b"v"[..]));
    assert_eq!(network.get_attr(second, "k").as_deref(), Some(&b"v"[..]));
    assert_ne!(first, second);
    network.close(first);
    assert!(network.get_attr(first, "k").is_none());
    assert!(network.get_attr(second, "k").is_some());
}

#[tokio::test]
async fn a_channel_nobody_declares_is_refused() {
    let (bus, network) = network_bus(vec![listener(
        "only",
        ChannelVisibility::Public,
        &["local/test#models"],
        NetworkBehavior::WriteAttrThenEnd("k", "v"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let chain = network.open();
    assert_eq!(
        bus.call_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "local/test#nobody",
            CallOptions::default(),
        )
        .await
        .unwrap_err(),
        "no listener subscribes to channel `local/test#nobody`".to_string()
    );
}

#[tokio::test]
async fn a_retired_chain_keeps_its_bytes_for_the_emitter() {
    let (bus, network) = network_bus(vec![listener(
        "writer",
        ChannelVisibility::Public,
        &["local/test#models"],
        NetworkBehavior::WriteAttrThenEnd("kept", "value"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let chain = network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#models",
        CallOptions::default(),
    )
    .await
    .unwrap();
    network.retire(chain);
    assert_eq!(
        network.get_attr(chain, "kept").as_deref(),
        Some(&b"value"[..])
    );
}

fn open_models_frame() -> (Bus, Arc<NetworkHub>, u64, u64) {
    let (bus, network) = network_bus(vec![listener(
        "writer",
        ChannelVisibility::Public,
        &["local/test#models"],
        NetworkBehavior::WriteAttrThenEnd("k", "v"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let chain = network.open();
    let frame = network
        .begin(
            chain,
            FrameMeta {
                channel: "local/test#models".into(),
                caller: ModuleKey::host("host"),
                peer: None,
                ordering_key: None,
                trace_id: chain,
            },
            vec![],
        )
        .unwrap();
    (bus, network, chain, frame)
}

#[tokio::test]
async fn a_borrow_outliving_its_chain_is_told_so() {
    let (bus, network, chain, frame) = open_models_frame();
    network.retire(chain);
    assert_eq!(
        bus.run_network_frame(chain, frame, 0).await.unwrap_err(),
        CHAIN_FINISHED
    );
    assert_eq!(
        network
            .step_with_draining(chain, frame, 0)
            .err()
            .expect("retired chain error")
            .reason(),
        CHAIN_FINISHED.to_string()
    );
}

#[tokio::test]
async fn a_nested_emit_walks_its_own_chain_and_returns_to_the_outer_one() {
    let (bus, network) = network_bus(vec![
        listener(
            "outer",
            ChannelVisibility::Public,
            &["local/test#rpc"],
            NetworkBehavior::NestedThenContinue,
            Arc::new(Mutex::new(Vec::new())),
        )
        .with_priority(-1),
        listener(
            "tail",
            ChannelVisibility::Public,
            &["local/test#rpc"],
            NetworkBehavior::WriteAttrThenEnd("outer-tail", "ran"),
            Arc::new(Mutex::new(Vec::new())),
        ),
        listener(
            "inner-hop",
            ChannelVisibility::Public,
            &["local/test#inner"],
            NetworkBehavior::WrapWriteAttr("inner-key", "inner-before", "inner-after"),
            Arc::new(Mutex::new(Vec::new())),
        ),
        listener(
            "inner-tail",
            ChannelVisibility::Public,
            &["local/test#inner"],
            NetworkBehavior::WriteAttrThenEnd("inner-tail", "ran"),
            Arc::new(Mutex::new(Vec::new())),
        ),
    ]);
    let chain = network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#rpc",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        network.get_attr(chain, "outer-tail").as_deref(),
        Some(&b"ran"[..])
    );
}

#[tokio::test]
async fn a_wrapped_listener_writes_before_and_after_next() {
    let (bus, network) = network_bus(vec![
        listener(
            "wrapper",
            ChannelVisibility::Public,
            &["local/test#agent-events"],
            NetworkBehavior::WrapWriteAttr("key", "before", "after"),
            Arc::new(Mutex::new(Vec::new())),
        )
        .with_priority(-1),
        listener(
            "middle",
            ChannelVisibility::Public,
            &["local/test#agent-events"],
            NetworkBehavior::WriteAttrThenEnd("middle-saw", "ran"),
            Arc::new(Mutex::new(Vec::new())),
        ),
    ]);
    let chain = network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#agent-events",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        network.get_attr(chain, "key").as_deref(),
        Some(&b"after"[..])
    );
    assert_eq!(
        network.get_attr(chain, "middle-saw").as_deref(),
        Some(&b"ran"[..])
    );
}

#[tokio::test]
async fn concurrent_chains_on_one_channel_keep_their_own_bytes() {
    let (bus, network) = network_bus(vec![listener(
        "writer",
        ChannelVisibility::Public,
        &["local/test#dispatch"],
        NetworkBehavior::WriteChainId("who"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let first = network.open();
    let second = network.open();
    let (left, right) = futures::future::join(
        bus.call_on_chain(
            first,
            ModuleKey::host("host"),
            None,
            "local/test#dispatch",
            CallOptions::default(),
        ),
        bus.call_on_chain(
            second,
            ModuleKey::host("host"),
            None,
            "local/test#dispatch",
            CallOptions::default(),
        ),
    )
    .await;
    left.unwrap();
    right.unwrap();
    assert_eq!(
        network.get_attr(first, "who"),
        Some(first.to_le_bytes().to_vec())
    );
    assert_eq!(
        network.get_attr(second, "who"),
        Some(second.to_le_bytes().to_vec())
    );
}

#[tokio::test]
async fn dropping_a_context_closes_its_chain() {
    let (bus, network) = network_bus(vec![listener(
        "writer",
        ChannelVisibility::Public,
        &["local/test#models"],
        NetworkBehavior::WriteAttrThenEnd("k", "v"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let chain = network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#models",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert!(network.get_attr(chain, "k").is_some());
    network.close(chain);
    assert!(network.get_attr(chain, "k").is_none());
}

#[tokio::test]
async fn a_closed_chain_reports_rather_than_panics() {
    let (bus, network, chain, frame) = open_models_frame();
    network.close(chain);
    assert_eq!(
        bus.run_network_frame(chain, frame, 0).await.unwrap_err(),
        "network context is no longer live".to_string()
    );
}

#[tokio::test]
async fn bytes_survive_a_round_trip_that_is_not_utf8() {
    let (_, network) = network_bus(vec![]);
    let chain = network.open();
    let payload = vec![0xff, 0x00, 0xfe, 0x80];
    network.set_attr(chain, "blob".into(), payload.clone());
    assert_eq!(network.get_attr(chain, "blob"), Some(payload));
}

mod acl_test;
mod component_test;
mod drain_test;
mod v3_bus_test;
use component_test::{listener_module, listener_wasm};
