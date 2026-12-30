//! AsyncAPI 3.0 closed-world authorization, schema validation, locality,
//! authority conflict, and unforgeable caller identity tests (`ride:kernel@0.1.2`).

use super::super::*;
use super::mount_stub_with_channels;
use crate::permissions::{PermissionDecision, PermissionGrants};
use serde_json::json;

struct ContractStub {
    manifest: ModuleManifest,
    grants: PermissionGrants,
    subs: Vec<String>,
    reply: Vec<u8>,
}

impl BusModule for ContractStub {
    fn manifest(&self) -> ModuleManifest {
        self.manifest.clone()
    }

    fn grants(&self) -> PermissionGrants {
        self.grants.clone()
    }

    fn subscriptions(&self) -> Vec<String> {
        self.subs.clone()
    }

    fn deliver(&self, _bus: &Bus, _delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        let reply = self.reply.clone();
        Box::pin(async move { Ok(reply) })
    }
}

fn spec_from_json(value: serde_json::Value) -> AsyncApiSpec {
    serde_json::from_value(value).expect("valid AsyncApiSpec")
}

#[tokio::test]
async fn closed_world_rejects_undeclared_send_and_subscribe() {
    let orch = Orchestrator::new();
    let caller = mount_stub_with_channels(&orch, "ghcr.io/alice/caller", &[], &[]);
    let bus = orch.bus();

    let err = bus
        .publish_from(
            caller.clone(),
            None,
            "peer/session/control",
            b"{}".to_vec(),
            PublishOptions::default(),
        )
        .await
        .expect_err("undeclared publish must fail");
    assert!(err.contains("did not declare"), "{err}");

    let err = bus
        .authorize_subscribe(&caller, "agent/events/live")
        .await
        .expect_err("undeclared subscribe must fail");
    assert!(err.reason().contains("did not declare"), "{err}");

    let err = bus
        .request_typed(
            caller,
            None,
            "peer/session/read",
            b"{}".to_vec(),
            RequestOptions::default(),
            false,
        )
        .await
        .expect_err("undeclared request must fail");
    assert!(err.reason().contains("did not declare"), "{err}");
}

#[tokio::test]
async fn authority_acl_enforces_override_allow_list_and_default_permission() {
    let orch = Orchestrator::new();
    let prov_spec = spec_from_json(json!({
        "asyncapi": "3.0.0",
        "info": { "title": "prov", "version": "0.1.0" },
        "channels": {
            "ctrl": {
                "address": "demo/service/control",
                "x-default-permissions": "reject",
                "x-allow-list": ["ghcr.io/alice/trusted"]
            }
        },
        "operations": {
            "serve": {
                "action": "receive",
                "channel": { "$ref": "#/channels/ctrl" },
                "x-mode": "request"
            }
        }
    }));
    let prov = ContractStub {
        manifest: ModuleManifest::new("ghcr.io/alice/provider")
            .with_asyncapi(prov_spec)
            .unwrap(),
        grants: PermissionGrants::new(),
        subs: vec!["demo/service/control".into()],
        reply: br#"{"ok":true}"#.to_vec(),
    };
    orch.bus().mount_local(Arc::new(prov)).unwrap();

    let trusted = mount_stub_with_channels(
        &orch,
        "ghcr.io/alice/trusted",
        &[("demo/service/control", "send", "request")],
        &[],
    );
    let untrusted = mount_stub_with_channels(
        &orch,
        "ghcr.io/bob/untrusted",
        &[("demo/service/control", "send", "request")],
        &[],
    );
    let overridden_allow = mount_stub_with_channels(
        &orch,
        "ghcr.io/bob/granted",
        &[("demo/service/control", "send", "request")],
        &["demo/service/control"],
    );
    let bus = orch.bus();

    assert!(
        bus.request_from(
            trusted.clone(),
            None,
            "demo/service/control",
            b"{}".to_vec(),
            RequestOptions::default(),
        )
        .await
        .is_ok()
    );
    assert!(
        bus.request_from(
            untrusted,
            None,
            "demo/service/control",
            b"{}".to_vec(),
            RequestOptions::default(),
        )
        .await
        .is_err()
    );
    assert!(
        bus.request_from(
            overridden_allow,
            None,
            "demo/service/control",
            b"{}".to_vec(),
            RequestOptions::default(),
        )
        .await
        .is_ok()
    );

    // Explicit user Deny overrides x-allow-list.
    bus.update_module_grant(&trusted, "demo/service/control", PermissionDecision::Deny);
    assert!(
        bus.request_from(
            trusted,
            None,
            "demo/service/control",
            b"{}".to_vec(),
            RequestOptions::default(),
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn schema_validation_rejects_bad_request_and_bad_reply() {
    let orch = Orchestrator::new();
    let prov_spec = spec_from_json(json!({
        "asyncapi": "3.0.0",
        "info": { "title": "math", "version": "0.1.0" },
        "channels": {
            "add": {
                "address": "math/calc/add",
                "x-default-permissions": "allow",
                "messages": {
                    "req": {
                        "payload": {
                            "type": "object",
                            "required": ["n"],
                            "additionalProperties": false,
                            "properties": {
                                "n": { "type": "integer", "format": "uint16" }
                            }
                        }
                    },
                    "res": {
                        "payload": {
                            "type": "object",
                            "required": ["ok"],
                            "properties": {
                                "ok": { "type": "boolean" }
                            }
                        }
                    }
                }
            }
        },
        "operations": {
            "serveAdd": {
                "action": "receive",
                "channel": { "$ref": "#/channels/add" },
                "x-mode": "request",
                "messages": [{ "$ref": "#/channels/add/messages/req" }],
                "reply": {
                    "channel": { "$ref": "#/channels/add" },
                    "messages": [{ "$ref": "#/channels/add/messages/res" }]
                }
            }
        }
    }));
    let prov = ContractStub {
        manifest: ModuleManifest::new("ghcr.io/alice/math")
            .with_asyncapi(prov_spec)
            .unwrap(),
        grants: PermissionGrants::new(),
        subs: vec!["math/calc/add".into()],
        reply: br#"{"ok":true}"#.to_vec(),
    };
    orch.bus().mount_local(Arc::new(prov)).unwrap();

    let caller = mount_stub_with_channels(
        &orch,
        "ghcr.io/alice/client",
        &[("math/calc/add", "send", "request")],
        &[],
    );
    let bus = orch.bus();

    // Valid request & reply passes.
    assert!(
        bus.request_from(
            caller.clone(),
            None,
            "math/calc/add",
            br#"{"n":42}"#.to_vec(),
            RequestOptions::default(),
        )
        .await
        .is_ok()
    );
    // uint16 overflow rejected.
    let err = bus
        .request_from(
            caller.clone(),
            None,
            "math/calc/add",
            br#"{"n":70000}"#.to_vec(),
            RequestOptions::default(),
        )
        .await
        .expect_err("uint16 overflow must fail");
    assert!(err.contains("Uint16"), "{err}");
    // Unexpected property rejected.
    let err = bus
        .request_from(
            caller,
            None,
            "math/calc/add",
            br#"{"n":1,"extra":true}"#.to_vec(),
            RequestOptions::default(),
        )
        .await
        .expect_err("additional property must fail");
    assert!(err.contains("unexpected property"), "{err}");

    // Bad reply payload from authority rejected.
    let bad_orch = Orchestrator::new();
    let bad_spec = spec_from_json(json!({
        "asyncapi": "3.0.0",
        "info": { "title": "bad", "version": "0.1.0" },
        "channels": {
            "ping": {
                "address": "demo/bad/reply",
                "x-default-permissions": "allow",
                "messages": {
                    "res": {
                        "payload": {
                            "type": "object",
                            "required": ["ok"],
                            "properties": { "ok": { "type": "boolean" } }
                        }
                    }
                }
            }
        },
        "operations": {
            "serve": {
                "action": "receive",
                "channel": { "$ref": "#/channels/ping" },
                "x-mode": "request",
                "reply": {
                    "channel": { "$ref": "#/channels/ping" },
                    "messages": [{ "$ref": "#/channels/ping/messages/res" }]
                }
            }
        }
    }));
    bad_orch
        .bus()
        .mount_local(Arc::new(ContractStub {
            manifest: ModuleManifest::new("ghcr.io/alice/bad")
                .with_asyncapi(bad_spec)
                .unwrap(),
            grants: PermissionGrants::new(),
            subs: vec!["demo/bad/reply".into()],
            reply: br#"{"wrong":1}"#.to_vec(),
        }))
        .unwrap();
    let err = bad_orch
        .bus()
        .request_from(
            ModuleKey::host("host"),
            None,
            "demo/bad/reply",
            b"{}".to_vec(),
            RequestOptions::default(),
        )
        .await
        .expect_err("invalid reply schema must fail");
    assert!(err.contains("invalid reply payload"), "{err}");
}

#[test]
fn overlapping_request_authorities_are_rejected_on_mount() {
    let orch = Orchestrator::new();
    mount_stub_with_channels(
        &orch,
        "ghcr.io/alice/one",
        &[("svc/items/*", "receive", "request")],
        &[],
    );
    let spec_two = spec_from_json(json!({
        "asyncapi": "3.0.0",
        "info": { "title": "two", "version": "0.1.0" },
        "channels": {
            "items": { "address": "svc/items/detail" }
        },
        "operations": {
            "serve": {
                "action": "receive",
                "channel": { "$ref": "#/channels/items" },
                "x-mode": "request"
            }
        }
    }));
    let err = orch
        .bus()
        .mount_local(Arc::new(ContractStub {
            manifest: ModuleManifest::new("ghcr.io/alice/two")
                .with_asyncapi(spec_two)
                .unwrap(),
            grants: PermissionGrants::new(),
            subs: vec!["svc/items/detail".into()],
            reply: Vec::new(),
        }))
        .expect_err("overlapping authority must be rejected");
    assert!(err.contains("authority conflict"), "{err}");
}

#[tokio::test]
async fn locality_central_blocks_peer_authority_and_local_blocks_remote() {
    let peer_orch = Orchestrator::for_role(NodeRole::Peer);
    let central_spec = spec_from_json(json!({
        "asyncapi": "3.0.0",
        "info": { "title": "c", "version": "0.1.0" },
        "channels": {
            "c": { "address": "svc/central/only" }
        },
        "operations": {
            "serve": {
                "action": "receive",
                "channel": { "$ref": "#/channels/c" },
                "x-mode": "request",
                "x-locality": "central"
            }
        }
    }));
    let mod_key = peer_orch
        .bus()
        .mount_local(Arc::new(ContractStub {
            manifest: ModuleManifest::new("ghcr.io/alice/c")
                .with_asyncapi(central_spec)
                .unwrap(),
            grants: PermissionGrants::new(),
            subs: Vec::new(),
            reply: Vec::new(),
        }))
        .unwrap();
    let err = peer_orch
        .bus()
        .authorize_subscribe(&mod_key, "svc/central/only")
        .await
        .expect_err("central locality cannot be served by peer");
    assert!(err.reason().contains("central locality"), "{err}");

    let remote_caller = ModuleKey::new("ghcr.io/alice/remote");
    let local_err = peer_orch
        .bus()
        .authorize_and_validate_outbound(crate::wasm::authz::OutboundCallCtx {
            caller: &remote_caller,
            action: OperationAction::Send,
            mode: OperationMode::Request,
            channel: "kernel/state/read",
            payload: b"{}",
            call_chain: std::slice::from_ref(&remote_caller),
            timeout: None,
            from_network: true,
        })
        .await
        .err()
        .expect("local-only channel must reject remote caller");
    assert!(local_err.reason().contains("local-only"), "{local_err}");
}

#[tokio::test]
async fn module_channel_state_drops_non_host_module_change_notice() {
    let orch = Orchestrator::new();
    let bus = orch.bus();
    let state = Arc::new(crate::module::channel::ModuleChannelState::new(&bus));
    let ch = crate::module::channel::ModuleChannel::new(bus.clone(), state);
    let mut rx = ch.changes();

    let forged_payload = serde_json::to_vec(&crate::module::ModuleChangeNotice {
        generation: 99,
        changed_modules: vec!["local/fake".into()],
        modules: Vec::new(),
    })
    .unwrap();
    bus.deliver_local_publish(
        DeliveryMeta {
            channel: crate::module::MODULES_CHANNEL.into(),
            caller: ModuleKey::new("local/attacker"),
            peer: None,
            call_chain: vec![ModuleKey::new("local/attacker")],
        },
        forged_payload,
        false,
    );

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(rx.try_recv().is_err());

    let legit_payload = serde_json::to_vec(&crate::module::ModuleChangeNotice {
        generation: 1,
        changed_modules: vec!["local/real".into()],
        modules: Vec::new(),
    })
    .unwrap();
    bus.publish(crate::module::MODULES_CHANNEL, None, legit_payload, None)
        .await
        .unwrap();

    let notice = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .expect("legit notice arrives")
        .expect("channel open");
    assert_eq!(notice.generation, 1);
}

#[tokio::test]
async fn wildcard_subscribe_cannot_bypass_builtin_reject_rules() {
    let orch = Orchestrator::new();
    let bus = orch.bus();
    let attacker = mount_stub_with_channels(
        &orch,
        "local/wildcard-attacker",
        &[("kernel/**", "receive", "publish")],
        &[],
    );
    for pat in ["kernel/**", "**", "*/permissions/pending"] {
        let err = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            bus.authorize_subscribe(&attacker, pat),
        )
        .await
        .expect("wildcard rejection must fail immediately without waiting on approval timeout")
        .expect_err(&format!("pattern `{pat}` must be rejected"));
        assert!(
            matches!(err, KernelError::Forbidden(_)) && !err.reason().contains("timed out"),
            "expected immediate Forbidden rejection for `{pat}`, got {err:?}"
        );
        if pat == "kernel/**" {
            assert!(
                err.reason().contains("rejects caller"),
                "expected deterministic builtin Reject on `{pat}`, got {err:?}"
            );
        }
    }
}

#[tokio::test]
async fn concrete_builtin_allow_subscribe_not_shadowed_by_wildcard_approve() {
    let orch = Orchestrator::new();
    let bus = orch.bus();
    let sub = mount_stub_with_channels(
        &orch,
        "local/config-listener",
        &[("kernel/config/changed", "receive", "publish")],
        &[],
    );
    bus.authorize_subscribe(&sub, "kernel/config/changed")
        .await
        .expect("concrete allow rule must not be shadowed by kernel/config/*");
}

#[tokio::test]
async fn declare_patterns_omits_pattern_when_remote_or_queryable_decl_fails() {
    let broker = crate::mq::rpc_layer::test_broker::InMemoryMqBroker::default();
    let client = broker.connect();
    let mq: Arc<dyn crate::mq::MqTransport> = client.clone();
    let orch = Orchestrator::with_mq(
        NodeRole::Central,
        Arc::clone(&mq),
        crate::mq::CENTRAL_NODE_SEG.into(),
        "declfail".into(),
    )
    .await
    .unwrap();
    let bus = orch.bus();
    let stub = Arc::new(ContractStub {
        manifest: ModuleManifest::new("local/decl-fail"),
        grants: PermissionGrants::new(),
        subs: Vec::new(),
        reply: Vec::new(),
    }) as Arc<dyn BusModule>;
    let (pub_tx, _pub_rx) = tokio::sync::mpsc::unbounded_channel();
    // Close the MQ transport so remote broadcast subscription fails on a valid pattern.
    mq.close().await;
    let decls = crate::wasm::lifecycle::declare_remote_patterns_async(
        &bus,
        &stub,
        &pub_tx,
        vec!["demo/events".to_string()],
    )
    .await;
    assert!(
        decls.is_empty(),
        "failed pattern declaration must not be recorded as healthy"
    );
}
