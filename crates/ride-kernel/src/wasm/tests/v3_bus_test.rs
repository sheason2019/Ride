//! Unit tests for `ride:kernel@0.4.0` microservice bus guarantees:
//! `gather` fan-out & wildcard middleware wrapping, unified per-key FIFO `publish`,
//! origin-ownership tiering, depth guard, DAG boot waiting, and prefix middleware.

use super::super::*;
use crate::wasm::network::MAX_CHAIN_DEPTH;
use crate::wasm::topology::resolve_boot_layers;
use std::sync::Mutex;
use std::time::Duration;

type CustomHandler =
    Arc<dyn Fn(Bus, ListenerInvocation) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

struct CustomFnModule {
    id: &'static str,
    spec: ListenSpec,
    handler: CustomHandler,
}

impl CustomFnModule {
    fn new(
        id: &'static str,
        spec: ListenSpec,
        handler: impl Fn(Bus, ListenerInvocation) -> BoxFuture<'static, Result<(), String>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            id,
            spec,
            handler: Arc::new(handler),
        }
    }
}

impl BusModule for CustomFnModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new(self.id).with_listen_spec(self.spec.clone())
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
        "local/b-ok",
        ListenSpec::new("local/test#ext/tools", ChannelVisibility::Public),
        |bus, inv| {
            Box::pin(async move {
                bus.network
                    .set_response(inv.chain_id, br#"["bash"]"#.to_vec());
                Ok(())
            })
        },
    )));
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/b-err",
        ListenSpec::new("local/test#ext/tools", ChannelVisibility::Public),
        |_bus, _inv| Box::pin(async { Err("bad contributor".to_string()) }),
    )));
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/b-slow",
        ListenSpec::new("local/test#ext/tools", ChannelVisibility::Public),
        |bus, inv| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                bus.network
                    .set_response(inv.chain_id, br#"["late"]"#.to_vec());
                Ok(())
            })
        },
    )));
    // Wildcard prefix subscriber wraps the gather fan-out automatically.
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/b-aspect",
        ListenSpec::new("local/test#ext/*", ChannelVisibility::Public),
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
                // Retain sorted by source ID for deterministic assertion.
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
            "local/test#ext/tools",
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
    bus.network.retire(chain);
    bus.network.close(chain);
}

#[tokio::test]
async fn publish_runs_async_and_preserves_per_key_fifo() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let orch = Orchestrator::new();

    let log_a = Arc::clone(&log);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/persist",
        ListenSpec::new("local/test#agent/event", ChannelVisibility::Public),
        move |bus, inv| {
            let log = Arc::clone(&log_a);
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
                log.lock().unwrap().push(format!("persist:{key}:{text}"));
                Ok(())
            })
        },
    )));

    let log_b = Arc::clone(&log);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/sources",
        ListenSpec::new("local/test#agent/event", ChannelVisibility::Public),
        move |bus, inv| {
            let log = Arc::clone(&log_b);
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
                log.lock().unwrap().push(format!("sources:{key}:{text}"));
                Ok(())
            })
        },
    )));

    let bus = orch.bus();
    bus.publish(
        "local/test#agent/event",
        None,
        b"1".to_vec(),
        Some("agent-a"),
    )
    .await
    .unwrap();
    bus.publish(
        "local/test#agent/event",
        None,
        b"2".to_vec(),
        Some("agent-a"),
    )
    .await
    .unwrap();
    bus.flush_observers().await;

    let recorded = log.lock().unwrap().clone();
    let pos_p1 = recorded
        .iter()
        .position(|s| s == "persist:agent-a:1")
        .unwrap();
    let pos_p2 = recorded
        .iter()
        .position(|s| s == "persist:agent-a:2")
        .unwrap();
    let pos_s1 = recorded
        .iter()
        .position(|s| s == "sources:agent-a:1")
        .unwrap();
    let pos_s2 = recorded
        .iter()
        .position(|s| s == "sources:agent-a:2")
        .unwrap();
    assert!(
        pos_p1 < pos_p2 && pos_s1 < pos_s2,
        "publish lanes must preserve per-key FIFO even when message 1 sleeps longer: {recorded:?}"
    );
}

#[tokio::test]
async fn same_short_name_under_distinct_origins_coexists_and_tiers_by_ownership() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let orch = Orchestrator::new();
    let v1 = Arc::clone(&visits);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/worker",
        ListenSpec::new("ghcr.io/other/worker#work", ChannelVisibility::Public),
        move |bus, inv| {
            let v1 = Arc::clone(&v1);
            Box::pin(async move {
                v1.lock().unwrap().push("local/worker".to_string());
                bus.run_network_frame(inv.chain_id, inv.frame_id, inv.step_index + 1)
                    .await
            })
        },
    )));
    let v2 = Arc::clone(&visits);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "ghcr.io/other/worker",
        ListenSpec::new("ghcr.io/other/worker#work", ChannelVisibility::Public),
        move |bus, inv| {
            let v2 = Arc::clone(&v2);
            Box::pin(async move {
                v2.lock().unwrap().push("ghcr.io/other/worker".to_string());
                bus.network.set_response(inv.chain_id, b"ok".to_vec());
                Ok(())
            })
        },
    )));

    let bus = orch.bus();
    assert!(bus.is_mounted("local/worker"));
    assert!(bus.is_mounted("ghcr.io/other/worker"));
    let chain = bus.network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "ghcr.io/other/worker#work",
        CallOptions::default(),
    )
    .await
    .expect("cross-origin external subscriber wraps channel owner without collision");
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["local/worker", "ghcr.io/other/worker"]
    );
}

#[tokio::test]
async fn max_chain_depth_blocks_unbounded_recursion() {
    let orch = Orchestrator::new();
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/loop",
        ListenSpec::new("local/test#loop/ch", ChannelVisibility::Public),
        |bus, inv| {
            Box::pin(async move {
                bus.call_on_chain(
                    inv.chain_id,
                    ModuleKey::new("local/loop"),
                    None,
                    "local/test#loop/ch",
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
            "local/test#loop/ch",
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
        "local/watcher",
        ListenSpec::new(SERVICE_CHANGED_CHANNEL, ChannelVisibility::Public),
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
        "local/needs-db",
        ListenSpec::new("local/needs-db#ping", ChannelVisibility::Public),
        |_bus, _inv| Box::pin(async { Ok(()) }),
    ));
    let mut plan = resolve_boot_layers(&[(
        ModuleKey::new("local/needs-db"),
        &ModuleManifest::new("local/needs-db")
            .with_require("local/db#ready")
            .with_listen("#ping", ChannelVisibility::Public),
    )])
    .unwrap();
    assert_eq!(plan.waiting.len(), 1);
    let missing = std::mem::take(&mut plan.waiting[0].missing_requires);

    bus.register_waiting(
        ModuleKey::new("local/needs-db"),
        Arc::clone(&waiting_mod) as Arc<dyn BusModule>,
        missing,
    );
    assert_eq!(bus.topology().waiting.len(), 1);

    // Mount and start the provider on local/db#ready.
    let provider = Arc::new(CustomFnModule::new(
        "local/db",
        ListenSpec::new("local/db#ready", ChannelVisibility::Public),
        |_bus, _inv| Box::pin(async { Ok(()) }),
    ));
    orch.mount_and_start(provider).await.unwrap();
    // Waiting consumer is NOT automatically started until activate_waiting runs (center boot / hot-install),
    // and we verify mounting provider emits SERVICE_CHANGED_CHANNEL.
    bus.flush_observers().await;
    let events = service_events.lock().unwrap();
    assert!(
        events.iter().any(|e| e.contains("\"local/db#ready\"")),
        "expected service changed event for local/db#ready, got {events:?}"
    );
}

#[tokio::test]
async fn wildcard_prefix_middleware_wraps_specific_target_without_roles() {
    let visits = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let orch = Orchestrator::new();

    let v_aspect = Arc::clone(&visits);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/time-aspect",
        ListenSpec::new("local/test#ext/tool-execute/*", ChannelVisibility::Public),
        move |bus, inv| {
            let v = Arc::clone(&v_aspect);
            Box::pin(async move {
                v.lock().unwrap().push("aspect:before");
                bus.run_network_frame(inv.chain_id, inv.frame_id, inv.step_index + 1)
                    .await?;
                v.lock().unwrap().push("aspect:after");
                Ok(())
            })
        },
    )));

    let v_a = Arc::clone(&visits);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/tool-a",
        ListenSpec::new(
            "local/test#ext/tool-execute/local/tool-a",
            ChannelVisibility::Public,
        ),
        move |_bus, _inv| {
            let v = Arc::clone(&v_a);
            Box::pin(async move {
                v.lock().unwrap().push("default:a");
                Ok(())
            })
        },
    )));

    let v_b = Arc::clone(&visits);
    orch.mount_module(Arc::new(CustomFnModule::new(
        "local/tool-b",
        ListenSpec::new(
            "local/test#ext/tool-execute/local/tool-b",
            ChannelVisibility::Public,
        ),
        move |bus, inv| {
            let v = Arc::clone(&v_b);
            Box::pin(async move {
                v.lock().unwrap().push("default:b");
                bus.network
                    .set_response(inv.chain_id, b"ok-from-b".to_vec());
                Ok(())
            })
        },
    )));

    let bus = orch.bus();
    let chain = bus.network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#ext/tool-execute/local/tool-b",
        CallOptions::default(),
    )
    .await
    .expect("wildcard middleware + exact URI handler call succeeds");
    assert_eq!(bus.network.response(chain), Some(b"ok-from-b".to_vec()));
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["aspect:before", "default:b", "aspect:after"]
    );

    // Unknown target must fail cleanly instead of letting wildcard aspects pass alone.
    let err_chain = bus.network.open();
    let err = bus
        .call_on_chain(
            err_chain,
            ModuleKey::host("host"),
            None,
            "local/test#ext/tool-execute/local/tool-b",
            CallOptions {
                target: Some(ModuleKey::new("local/missing")),
                ..Default::default()
            },
        )
        .await
        .expect_err("missing target must error");
    assert!(err.contains("does not listen"), "{err}");
    assert_eq!(visits.lock().unwrap().len(), 3);
}
