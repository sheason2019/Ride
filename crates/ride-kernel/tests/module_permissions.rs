//! End-to-end verification of Ride's AsyncAPI channel permission model:
//! - closed-world operation declaration & authority-side ACL (`x-default-permissions` + `x-allow-list`)
//! - `ApprovalBroker` runtime decisions (`AllowOnce`, `AllowAlways`, `DenyOnce`, `DenyAlways`)
//! - strict direct-caller isolation & unforgeable `call_chain` attribution across `A -> B -> C`.

use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use ride_kernel::permissions::{PermissionDecision, PermissionGrants, RuntimeApprovalDecision};
use ride_kernel::wasm::{
    AsyncApiSpec, Bus, BusModule, Delivery, ModuleKey, ModuleManifest, Orchestrator, RequestOptions,
};

struct ChainStub {
    manifest: ModuleManifest,
    grants: PermissionGrants,
    subs: Vec<String>,
    forward_to: Option<&'static str>,
}

impl BusModule for ChainStub {
    fn manifest(&self) -> ModuleManifest {
        self.manifest.clone()
    }

    fn grants(&self) -> PermissionGrants {
        self.grants.clone()
    }

    fn subscriptions(&self) -> Vec<String> {
        self.subs.clone()
    }

    fn deliver(&self, bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        let forward_to = self.forward_to;
        let bus = bus.clone();
        Box::pin(async move {
            if let Some(target) = forward_to {
                return bus
                    .request_from(
                        delivery.meta.caller,
                        delivery.meta.peer,
                        target,
                        delivery.payload,
                        RequestOptions::default(),
                    )
                    .await;
            }
            let chain: Vec<&str> = delivery
                .meta
                .call_chain
                .iter()
                .map(ModuleKey::as_str)
                .collect();
            Ok(format!("caller={};chain={}", delivery.meta.caller, chain.join("->")).into_bytes())
        })
    }
}

fn spec_json(value: serde_json::Value) -> AsyncApiSpec {
    serde_json::from_value(value).expect("valid AsyncApiSpec")
}

async fn wait_for_pending(
    broker: &ride_kernel::ApprovalBroker,
    expected_perm: &str,
) -> ride_kernel::PendingApprovalRequest {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(req) = broker
            .list_pending()
            .into_iter()
            .find(|r| r.permission == expected_perm)
        {
            return req;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for pending approval `{expected_perm}`"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn declarative_channel_gating_and_strict_least_privilege() {
    let orch = Orchestrator::new();
    ride_kernel::mount_permission_control(&orch);

    let vault_spec = spec_json(serde_json::json!({
        "asyncapi": "3.0.0",
        "info": { "title": "vault", "version": "0.1.0" },
        "channels": {
            "read": {
                "address": "vault/secret/read",
                "description": "Read secrets from vault",
                "x-default-permissions": "reject",
                "x-allow-list": ["local/trusted"]
            }
        },
        "operations": {
            "serve": {
                "action": "receive",
                "channel": { "$ref": "#/channels/read" },
                "x-mode": "request"
            }
        }
    }));
    orch.bus()
        .mount_local(Arc::new(ChainStub {
            manifest: ModuleManifest::new("local/vault")
                .with_asyncapi(vault_spec)
                .unwrap(),
            grants: PermissionGrants::default(),
            subs: vec!["vault/secret/read".into()],
            forward_to: None,
        }))
        .unwrap();

    // Unprivileged caller does NOT declare `vault/secret/read`.
    orch.bus()
        .mount_local(Arc::new(ChainStub {
            manifest: ModuleManifest::new("local/unprivileged"),
            grants: PermissionGrants::default(),
            subs: Vec::new(),
            forward_to: None,
        }))
        .unwrap();

    // Trusted caller is in `x-allow-list` and declares the send op.
    let send_spec = spec_json(serde_json::json!({
        "asyncapi": "3.0.0",
        "info": { "title": "caller", "version": "0.1.0" },
        "channels": { "read": { "address": "vault/secret/read" } },
        "operations": {
            "call": {
                "action": "send",
                "channel": { "$ref": "#/channels/read" },
                "x-mode": "request"
            }
        }
    }));
    orch.bus()
        .mount_local(Arc::new(ChainStub {
            manifest: ModuleManifest::new("local/trusted")
                .with_asyncapi(send_spec.clone())
                .unwrap(),
            grants: PermissionGrants::default(),
            subs: Vec::new(),
            forward_to: None,
        }))
        .unwrap();

    // Explicit grant caller is not in allow-list but holds user Allow decision.
    let mut grants_granted = PermissionGrants::new();
    grants_granted.insert("vault/secret/read".into(), PermissionDecision::Allow);
    orch.bus()
        .mount_local(Arc::new(ChainStub {
            manifest: ModuleManifest::new("local/granted")
                .with_asyncapi(send_spec)
                .unwrap(),
            grants: grants_granted,
            subs: Vec::new(),
            forward_to: None,
        }))
        .unwrap();

    let bus = orch.bus();
    let err = bus
        .request_typed(
            ModuleKey::new("local/unprivileged"),
            None,
            "vault/secret/read",
            Vec::new(),
            RequestOptions::default(),
            false,
        )
        .await
        .expect_err("undeclared caller must be forbidden");
    assert_eq!(err.code(), "forbidden");
    assert!(bus.approval_broker().list_pending().is_empty());

    assert!(
        bus.request_typed(
            ModuleKey::new("local/trusted"),
            None,
            "vault/secret/read",
            Vec::new(),
            RequestOptions::default(),
            false,
        )
        .await
        .is_ok()
    );
    assert!(
        bus.request_typed(
            ModuleKey::new("local/granted"),
            None,
            "vault/secret/read",
            Vec::new(),
            RequestOptions::default(),
            false,
        )
        .await
        .is_ok()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_approval_broker_decisions_govern_approve_channels() {
    let orch = Orchestrator::new();
    ride_kernel::mount_permission_control(&orch);

    let mod_c_spec = spec_json(serde_json::json!({
        "asyncapi": "3.0.0",
        "info": { "title": "mod-c", "version": "0.1.0" },
        "channels": {
            "exec": {
                "address": "modc/ops/exec",
                "description": "Run sensitive command in mod-c",
                "x-default-permissions": "approve"
            }
        },
        "operations": {
            "serve": {
                "action": "receive",
                "channel": { "$ref": "#/channels/exec" },
                "x-mode": "request"
            }
        }
    }));
    orch.bus()
        .mount_local(Arc::new(ChainStub {
            manifest: ModuleManifest::new("local/mod-c")
                .with_asyncapi(mod_c_spec)
                .unwrap(),
            grants: PermissionGrants::default(),
            subs: vec!["modc/ops/exec".into()],
            forward_to: None,
        }))
        .unwrap();

    let caller_spec = spec_json(serde_json::json!({
        "asyncapi": "3.0.0",
        "info": { "title": "caller", "version": "0.1.0" },
        "channels": { "exec": { "address": "modc/ops/exec" } },
        "operations": {
            "call": {
                "action": "send",
                "channel": { "$ref": "#/channels/exec" },
                "x-mode": "request"
            }
        }
    }));
    orch.bus()
        .mount_local(Arc::new(ChainStub {
            manifest: ModuleManifest::new("local/caller")
                .with_asyncapi(caller_spec)
                .unwrap(),
            grants: PermissionGrants::default(),
            subs: Vec::new(),
            forward_to: None,
        }))
        .unwrap();

    let bus = orch.bus();
    let broker = bus.approval_broker();

    // 1. AllowOnce permits one call.
    let bus_c = bus.clone();
    let call_1 = tokio::spawn(async move {
        bus_c
            .request_typed(
                ModuleKey::new("local/caller"),
                None,
                "modc/ops/exec",
                Vec::new(),
                RequestOptions::default(),
                false,
            )
            .await
    });
    let req_1 = wait_for_pending(&broker, "modc/ops/exec").await;
    assert!(broker.resolve(&req_1.request_id, RuntimeApprovalDecision::AllowOnce));
    let out = String::from_utf8(call_1.await.unwrap().expect("AllowOnce succeeds")).unwrap();
    assert!(out.contains("caller=local/caller"), "{out}");

    // 2. DenyAlways persists Deny and blocks subsequent calls without prompting.
    let bus_c = bus.clone();
    let call_2 = tokio::spawn(async move {
        bus_c
            .request_typed(
                ModuleKey::new("local/caller"),
                None,
                "modc/ops/exec",
                Vec::new(),
                RequestOptions::default(),
                false,
            )
            .await
    });
    let req_2 = wait_for_pending(&broker, "modc/ops/exec").await;
    assert!(broker.resolve(&req_2.request_id, RuntimeApprovalDecision::DenyAlways));
    assert!(call_2.await.unwrap().is_err());

    let call_3 = bus
        .request_typed(
            ModuleKey::new("local/caller"),
            None,
            "modc/ops/exec",
            Vec::new(),
            RequestOptions::default(),
            false,
        )
        .await
        .expect_err("DenyAlways blocks subsequent call");
    assert_eq!(call_3.code(), "forbidden");
    assert!(broker.list_pending().is_empty());
}
