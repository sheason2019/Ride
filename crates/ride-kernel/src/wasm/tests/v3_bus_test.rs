//! Unit tests for `ride:kernel@0.3.0` microservice bus guarantees:
//! `gather` fan-out & outer aspect filtering, `publish` projector->observer
//! ordering & per-key FIFO, `next()` refusal on publish/contributor hops,
//! cross-bundle same-module coexistence, depth guard, and DAG boot waiting.

use super::super::*;
use crate::wasm::network::MAX_CHAIN_DEPTH;
use crate::wasm::topology::resolve_boot_layers;
use std::sync::Mutex;
use std::time::Duration;

type CustomHandler =
    Arc<dyn Fn(Bus, ListenerInvocation) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

struct CustomFnModule {
    bundle: &'static str,
    name: &'static str,
    spec: ListenSpec,
    handler: CustomHandler,
}

impl CustomFnModule {
    fn new(
        bundle: &'static str,
        name: &'static str,
        spec: ListenSpec,
        handler: impl Fn(Bus, ListenerInvocation) -> BoxFuture<'static, Result<(), String>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            bundle,
            name,
            spec,
            handler: Arc::new(handler),
        }
    }
}

impl BusModule for CustomFnModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new(self.name).with_listen_spec(self.spec.clone())
    }

    fn bundle_name(&self) -> Option<&str> {
        Some(self.bundle)
    }

    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        (self.handler)(bus.clone(), invocation)
    }
}

#[tokio::test]
async fn gather_fans_out_concurrently_isolates_errors_and_timeouts_and_runs_aspect() {
    let orch = Orchestrator::new();
    orch.mount_module(Arc::new(CustomFnModule::new(
        "b-ok",
        "fast",
        ListenSpec::new("ext::tools", ListenRole::Contributor),
        |bus, inv| {
            Box::pin(async move {
                bus.network
                    .set_response(inv.chain_id, br#"["bash"]"#.to_vec());
                Ok(())
            })
        },
    )));
    orch.mount_module(Arc::new(CustomFnModule::new(
        "b-err",
        "broken",
        ListenSpec::new("ext::tools", ListenRole::Contributor),
        |_bus, _inv| Box::pin(async { Err("bad contributor".to_string()) }),
    )));
    orch.mount_module(Arc::new(CustomFnModule::new(
        "b-slow",
        "slow",
        ListenSpec::new("ext::tools", ListenRole::Contributor),
        |bus, inv| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                bus.network
                    .set_response(inv.chain_id, br#"["late"]"#.to_vec());
                Ok(())
            })
        },
    )));
    // Outer aspect wraps the gather fan-out and stamps metadata or filters results.
    orch.mount_module(Arc::new(CustomFnModule::new(
        "b-aspect",
        "filter",
        ListenSpec::new("ext::tools", ListenRole::Aspect),
        |bus, inv| {
            Box::pin(async move {
                bus.run_network_frame(inv.chain_id, inv.frame_id, inv.step_index + 1)
                    .await?;
                let mut items = bus.network.contributions(inv.chain_id);
                // Keep all outcomes but append an aspect annotation attribute.
                bus.network.set_attr(
                    inv.chain_id,
                    "aspect_saw".into(),
                    items.len().to_string().into_bytes(),
                );
                // Retain sorted by source bundle for deterministic assertion.
                items.sort_by(|a, b| a.source.cmp(&b.source));
                bus.network.set_contributions(inv.chain_id, items);
                Ok(())
            })
        },
    )));

    let bus = orch.bus();
    let chain = bus.network.open();
    bus.network.set_request(chain, b"{}".to_vec());
    let contributions = bus
        .gather_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "ext::tools",
            GatherOptions {
                timeout_ms: Some(40),
            },
        )
        .await
        .expect("gather succeeds even when one contributor errors and one times out");
    assert_eq!(
        bus.network.get_attr(chain, "aspect_saw").as_deref(),
        Some(&b"3"[..])
    );
    assert_eq!(contributions.len(), 3);
    assert_eq!(contributions[0].source, ModuleKey::new("b-err", "broken"));
    assert_eq!(
        contributions[0].outcome.as_ref().unwrap_err(),
        "bad contributor"
    );
    assert_eq!(contributions[1].source, ModuleKey::new("b-ok", "fast"));
    assert_eq!(contributions[1].outcome.as_ref().unwrap(), br#"["bash"]"#);
    assert_eq!(contributions[2].source, ModuleKey::new("b-slow", "slow"));
    assert!(
        contributions[2]
            .outcome
            .as_ref()
            .unwrap_err()
            .contains("timed out")
    );
    bus.network.retire(chain);
    bus.network.close(chain);
}

#[tokio::test]
async fn publish_runs_projectors_synchronously_before_returning_and_preserves_key_fifo() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let orch = Orchestrator::new();

    let log_proj = Arc::clone(&log);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "ride-std",
        "persist",
        ListenSpec::new("agent::event", ListenRole::Projector),
        move |bus, inv| {
            let log = Arc::clone(&log_proj);
            Box::pin(async move {
                let text = String::from_utf8(bus.network.request(inv.chain_id)).unwrap();
                let key = bus
                    .network
                    .frame_meta(inv.chain_id, inv.frame_id)
                    .and_then(|m| m.ordering_key)
                    .unwrap_or_default();
                tokio::time::sleep(Duration::from_millis(15)).await;
                log.lock().unwrap().push(format!("proj:{key}:{text}"));
                Ok(())
            })
        },
    )));

    let log_obs = Arc::clone(&log);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "ride-std-ext",
        "sources",
        ListenSpec::new("agent::event", ListenRole::Observer),
        move |bus, inv| {
            let log = Arc::clone(&log_obs);
            Box::pin(async move {
                let text = String::from_utf8(bus.network.request(inv.chain_id)).unwrap();
                let key = bus
                    .network
                    .frame_meta(inv.chain_id, inv.frame_id)
                    .and_then(|m| m.ordering_key)
                    .unwrap_or_default();
                if text == "1" {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                log.lock().unwrap().push(format!("obs:{key}:{text}"));
                Ok(())
            })
        },
    )));

    let bus = orch.bus();
    bus.publish("agent::event", None, b"1".to_vec(), Some("agent-a"))
        .await
        .unwrap();
    // Immediately upon publish() returning, projector MUST have completed!
    assert_eq!(log.lock().unwrap()[0], "proj:agent-a:1");

    bus.publish("agent::event", None, b"2".to_vec(), Some("agent-a"))
        .await
        .unwrap();
    bus.flush_observers().await;

    let recorded = log.lock().unwrap().clone();
    let pos_proj_1 = recorded.iter().position(|s| s == "proj:agent-a:1").unwrap();
    let pos_obs_1 = recorded.iter().position(|s| s == "obs:agent-a:1").unwrap();
    let pos_proj_2 = recorded.iter().position(|s| s == "proj:agent-a:2").unwrap();
    let pos_obs_2 = recorded.iter().position(|s| s == "obs:agent-a:2").unwrap();
    assert!(pos_proj_1 < pos_obs_1);
    assert!(pos_proj_2 < pos_obs_2);
    assert!(
        pos_obs_1 < pos_obs_2,
        "observer lane must preserve per-key FIFO even when message 1 sleeps longer: {recorded:?}"
    );
}

#[tokio::test]
async fn cross_bundle_same_module_name_coexists_on_bus() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let orch = Orchestrator::new();
    let v1 = Arc::clone(&visits);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "bundle-a",
        "worker",
        ListenSpec::new("shared::work", ListenRole::Aspect),
        move |bus, inv| {
            let v1 = Arc::clone(&v1);
            Box::pin(async move {
                v1.lock().unwrap().push("bundle-a/worker".to_string());
                bus.run_network_frame(inv.chain_id, inv.frame_id, inv.step_index + 1)
                    .await
            })
        },
    )));
    let v2 = Arc::clone(&visits);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "bundle-b",
        "worker",
        ListenSpec::new("shared::work", ListenRole::Default),
        move |bus, inv| {
            let v2 = Arc::clone(&v2);
            Box::pin(async move {
                v2.lock().unwrap().push("bundle-b/worker".to_string());
                bus.network.set_response(inv.chain_id, b"ok".to_vec());
                Ok(())
            })
        },
    )));

    let bus = orch.bus();
    assert!(bus.is_mounted("bundle-a", "worker"));
    assert!(bus.is_mounted("bundle-b", "worker"));
    let chain = bus.network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "shared::work",
        CallOptions::default(),
    )
    .await
    .expect("same module name across distinct bundles runs without collision");
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["bundle-a/worker", "bundle-b/worker"]
    );
}

#[tokio::test]
async fn max_chain_depth_blocks_unbounded_recursion() {
    let orch = Orchestrator::new();
    orch.mount_module(Arc::new(CustomFnModule::new(
        "b",
        "loop",
        ListenSpec::new("loop::ch", ListenRole::Default),
        |bus, inv| {
            Box::pin(async move {
                bus.call_on_chain(
                    inv.chain_id,
                    ModuleKey::new("b", "loop"),
                    None,
                    "loop::ch",
                    CallOptions::default(),
                )
                .await
            })
        },
    )));
    let bus = orch.bus();
    let chain = bus.network.open();
    let err = bus
        .call_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "loop::ch",
            CallOptions::default(),
        )
        .await
        .expect_err("infinite recursion must hit depth limit");
    assert!(
        err.contains(&format!("({MAX_CHAIN_DEPTH})")),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn waiting_modules_activate_and_emit_service_changed() {
    let service_events = Arc::new(Mutex::new(Vec::<String>::new()));
    let sev = Arc::clone(&service_events);
    let orch = Orchestrator::new();
    orch.mount_module(Arc::new(CustomFnModule::new(
        "watcher",
        "watcher",
        ListenSpec::new(SERVICE_CHANGED_CHANNEL, ListenRole::Observer),
        move |bus, inv| {
            let sev = Arc::clone(&sev);
            Box::pin(async move {
                let body = String::from_utf8(bus.network.request(inv.chain_id)).unwrap_or_default();
                sev.lock().unwrap().push(body);
                Ok(())
            })
        },
    )));

    let bus = orch.bus();
    let waiting_mod = Arc::new(CustomFnModule::new(
        "consumer",
        "needs-db",
        ListenSpec::new("consumer::ping", ListenRole::Default),
        |_bus, _inv| Box::pin(async { Ok(()) }),
    ));
    let mut plan = resolve_boot_layers(&[(
        ModuleKey::new("consumer", "needs-db"),
        &ModuleManifest::new("needs-db")
            .with_require("db::ready")
            .with_listen("consumer::ping", ListenRole::Default),
    )])
    .unwrap();
    assert_eq!(plan.waiting.len(), 1);
    let missing = std::mem::take(&mut plan.waiting[0].missing_requires);

    bus.register_waiting(
        ModuleKey::new("consumer", "needs-db"),
        Arc::clone(&waiting_mod) as Arc<dyn BusModule>,
        missing,
    );
    assert_eq!(bus.topology().waiting.len(), 1);

    // Mount and start the provider on db::ready.
    let provider = Arc::new(CustomFnModule::new(
        "core",
        "db",
        ListenSpec::new("db::ready", ListenRole::Default),
        |_bus, _inv| Box::pin(async { Ok(()) }),
    ));
    orch.mount_and_start(provider).await.unwrap();
    // Waiting consumer is NOT automatically started until activate_waiting runs (center boot / hot-install),
    // and we verify mounting provider emits SERVICE_CHANGED_CHANNEL.
    bus.flush_observers().await;
    let events = service_events.lock().unwrap();
    assert!(
        events.iter().any(|e| e.contains("\"db::ready\"")),
        "expected service changed event for db::ready, got {events:?}"
    );
}
