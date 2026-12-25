//! Control-plane subscribe isolation, unforgeable caller identity, and
//! addressed module routing assertions (`ride:kernel@0.1.2`).

use super::super::*;
use super::component_test::{listener_module, listener_wasm};
use super::{TestBehavior, listener, test_bus};
use crate::permissions::{PermissionDecision, PermissionGrants, PermissionUse};
use std::sync::Mutex;

#[tokio::test]
async fn guest_subscribe_policy_protects_kernel_control_plane() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let owner = runtime
        .prepare_module(
            ModuleManifest::new("local/probe-target"),
            crate::wasm::ModuleContext::new(
                "local/probe-target",
                std::env::temp_dir(),
                PermissionGrants::default(),
            ),
            bytes,
        )
        .unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(owner)).await.unwrap();
    let bus = orch.bus();
    let caller = "local/probe-target";

    for allowed in [
        "local/probe-target#internal",
        "ghcr.io/bob/api#ext/hook",
        "ghcr.io/bob/api#agents/live",
        "host/kernel#config/changed",
        "host/kernel#state/changed",
        "host/kernel#config/apply/local/probe-target",
    ] {
        assert!(
            crate::wasm::manifest::is_allowed_guest_subscribe(caller, allowed),
            "expected allowed: {allowed}"
        );
    }
    for denied in [
        "host/kernel#modules",
        "host/kernel#modules/install",
        "host/kernel#module/rpc",
        "host/kernel#module/retired",
        "host/kernel#module/stream",
        "host/kernel#ext/http",
        "host/kernel#config",
        "host/kernel#state",
        "host/kernel#permissions",
        "host/kernel#*",
        "host/kernel#config/apply/local/other",
        "ghcr.io/bob/api#rpc",
        "ghcr.io/bob/api#**",
    ] {
        assert!(
            !crate::wasm::manifest::is_allowed_guest_subscribe(caller, denied),
            "expected denied: {denied}"
        );
        assert!(
            !bus.has_module_listener("local/probe-target", denied),
            "guest cannot subscribe to control-plane `{denied}`"
        );
    }
}

#[tokio::test]
async fn guest_publish_cannot_impersonate_other_origin_or_kernel() {
    let bus = test_bus(vec![]);
    let caller = ModuleKey::new("local/untrusted");

    for forged in [
        "host/kernel#modules",
        "host/kernel#config/changed",
        "host/kernel#state/changed",
        "ghcr.io/sheason2019/ride-std-agent#agents/live",
        "local/victim#events",
    ] {
        let err = bus
            .publish_from(
                caller.clone(),
                None,
                forged,
                b"{}".to_vec(),
                PublishOptions::default(),
            )
            .await
            .expect_err("non-host guest must not publish to foreign origin");
        assert!(
            err.contains("not allowed to publish"),
            "unexpected error for `{forged}`: {err}"
        );
    }

    bus.publish_from(
        caller,
        None,
        "local/untrusted#events",
        b"ok".to_vec(),
        PublishOptions::default(),
    )
    .await
    .expect("guest can publish on its own origin");
}

#[tokio::test]
async fn module_channel_state_drops_non_host_module_change_notice() {
    let orch = Orchestrator::new();
    let bus = orch.bus();
    let state = Arc::new(crate::module::channel::ModuleChannelState::new(&bus));
    let ch = crate::module::channel::ModuleChannel::new(bus.clone(), state);
    let mut rx = ch.changes();

    let forged_key = crate::zenoh_proto::bus_pub_key(crate::module::MODULES_CHANNEL).unwrap();
    let forged_meta = serde_json::to_vec(&crate::zenoh_proto::WirePubMeta {
        caller: "local/attacker".into(),
        call_chain: Vec::new(),
        peer: None,
        local: true,
    })
    .unwrap();
    let forged_payload = serde_json::to_vec(&crate::module::ModuleChangeNotice {
        generation: 99,
        changed_modules: vec!["local/fake".into()],
        modules: Vec::new(),
    })
    .unwrap();
    bus.session()
        .put(&forged_key, forged_payload)
        .attachment(forged_meta)
        .await
        .unwrap();

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        rx.try_recv().is_err(),
        "non-host ModuleChangeNotice must be dropped"
    );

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
async fn non_owner_cannot_hijack_private_request_channel() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![listener(
        "local/hijacker",
        &["local/victim#private"],
        TestBehavior::Reply("hijacked"),
        Arc::clone(&visits),
    )]);

    let err = bus
        .request_from(
            ModuleKey::new("local/caller"),
            None,
            "local/victim#private",
            Vec::new(),
            RequestOptions::default(),
        )
        .await
        .expect_err("non-owner must not handle private channel requests");
    assert!(err.contains("no listener"), "{err}");
    assert!(visits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn guest_gather_cannot_spoof_live_or_kernel_notification_channels() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![listener(
        "local/sub",
        &[
            "host/kernel#config/changed",
            "host/kernel#state/changed",
            "host/kernel#config/schema",
            "ghcr.io/sheason2019/ride-std-provider#models/live",
            "ghcr.io/sheason2019/ride-std-agent#events/live",
            "ghcr.io/sheason2019/ride-std-agent#events/live/agent-1",
            "local/attacker#own",
            "local/other#ext/hook",
        ],
        TestBehavior::Reply("ok"),
        Arc::clone(&visits),
    )]);
    let attacker = ModuleKey::new("local/attacker");
    let opts = GatherOptions {
        scope: GatherScope::Local,
        timeout_ms: Some(1_000),
        trace_id: None,
    };

    for forged in [
        "host/kernel#config/changed",
        "host/kernel#state/changed",
        "ghcr.io/sheason2019/ride-std-provider#models/live",
        "ghcr.io/sheason2019/ride-std-agent#events/live",
        "ghcr.io/sheason2019/ride-std-agent#events/live/agent-1",
    ] {
        let err = bus
            .gather_from(attacker.clone(), None, forged, b"{}".to_vec(), opts)
            .await
            .expect_err("untrusted guest must not gather pub-only/notification channel");
        assert!(
            err.contains("not allowed to gather"),
            "unexpected error for `{forged}`: {err}"
        );
    }
    assert!(
        visits.lock().unwrap().is_empty(),
        "rejected gather must deliver 0 messages"
    );

    for allowed in [
        "local/attacker#own",
        "host/kernel#config/schema",
        "local/other#ext/hook",
    ] {
        let items = bus
            .gather_from(attacker.clone(), None, allowed, b"{}".to_vec(), opts)
            .await
            .expect("legitimate gather must succeed");
        assert_eq!(items.len(), 1, "expected 1 contribution on `{allowed}`");
    }
}

#[tokio::test]
async fn guest_request_cannot_spoof_non_owner_live_broadcast_even_with_target() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![listener(
        "local/sub",
        &["ghcr.io/sheason2019/ride-std-agent#events/live"],
        TestBehavior::Reply("spoofed"),
        Arc::clone(&visits),
    )]);

    let err = bus
        .request_from(
            ModuleKey::new("local/attacker"),
            None,
            "ghcr.io/sheason2019/ride-std-agent#events/live",
            b"{}".to_vec(),
            RequestOptions {
                target: Some(ModuleKey::new("local/sub")),
                ..Default::default()
            },
        )
        .await
        .expect_err("non-owner live subscriber must not accept targeted requests");
    assert!(err.contains("local/sub"), "{err}");
    assert!(visits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn guest_cannot_forge_caller_identity_across_bus_requests() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let spoofer = listener_module(&runtime, "local/real-module");
    let target = runtime
        .prepare_module(
            ModuleManifest::new("local/probe-target"),
            crate::wasm::ModuleContext::new(
                "local/probe-target",
                std::env::temp_dir(),
                PermissionGrants::default(),
            ),
            bytes,
        )
        .unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(spoofer)).await.unwrap();
    orch.mount_and_start(Arc::new(target)).await.unwrap();

    let reply = orch
        .bus()
        .request_from(
            ModuleKey::host("host"),
            None,
            "local/test#ext/spoof",
            Vec::new(),
            RequestOptions {
                target: Some(ModuleKey::new("local/real-module")),
                ..Default::default()
            },
        )
        .await
        .expect("spoof test call completes");
    assert_eq!(
        String::from_utf8(reply).unwrap(),
        "caller=local/real-module;seed=from-spoof"
    );
}

#[tokio::test]
async fn targeted_request_routes_only_to_addressed_module() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![
        listener(
            "local/mod-a",
            &["local/test#ext/ping"],
            TestBehavior::Reply("from-a"),
            Arc::clone(&visits),
        ),
        listener(
            "local/mod-b",
            &["local/test#ext/ping"],
            TestBehavior::Reply("from-b"),
            Arc::clone(&visits),
        ),
    ]);

    let reply = super::deliver_host_to(&bus, "local/mod-b", "local/test#ext/ping", "peer-1", "hi")
        .await
        .expect("directed delivery succeeds");
    assert_eq!(reply, b"from-b");
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["local/mod-b:local/test#ext/ping"]
    );

    let err = super::deliver_host_to(&bus, "local/missing", "local/test#ext/ping", "peer-1", "hi")
        .await
        .expect_err("unknown target module must be rejected");
    assert!(err.contains("local/missing"), "{err}");
}

async fn get_config_section(bus: &Bus, caller: &str, section: &str) -> Result<Vec<u8>, String> {
    let payload = serde_json::to_vec(&serde_json::json!({
        "op": "get",
        "section": section,
    }))
    .expect("encode config request");
    bus.request_from(
        ModuleKey::new(caller),
        None,
        crate::shared_config::KERNEL_CONFIG_CHANNEL,
        payload,
        RequestOptions::default(),
    )
    .await
}

struct ConfigStartStub {
    id: &'static str,
    uses: Vec<String>,
    check_allow: Option<&'static str>,
    check_deny: Option<&'static str>,
    captured_bus: Option<Arc<Mutex<Option<Bus>>>>,
    entered: Option<Arc<tokio::sync::Notify>>,
    resume: Option<Arc<tokio::sync::Notify>>,
    fail_after_read: bool,
}

impl BusModule for ConfigStartStub {
    fn manifest(&self) -> ModuleManifest {
        let mut m = ModuleManifest::new(self.id);
        m.permissions.uses = self
            .uses
            .iter()
            .map(|p| PermissionUse::required(p.clone()))
            .collect();
        m
    }

    fn grants(&self) -> PermissionGrants {
        self.uses
            .iter()
            .map(|p| (p.clone(), PermissionDecision::Allow))
            .collect()
    }

    fn start(&self, bus: &Bus) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        let id = self.id;
        let check_allow = self.check_allow;
        let check_deny = self.check_deny;
        let captured_bus = self.captured_bus.clone();
        let entered = self.entered.clone();
        let resume = self.resume.clone();
        let fail_after_read = self.fail_after_read;
        Box::pin(async move {
            if let Some(slot) = captured_bus {
                *slot.lock().unwrap() = Some(bus.clone());
            }
            if let Some(sec) = check_allow {
                get_config_section(&bus, id, sec).await?;
            }
            if let Some(sec) = check_deny {
                let err = get_config_section(&bus, id, sec)
                    .await
                    .expect_err("denied section must fail");
                assert!(err.contains(&format!("host/kernel:config/{sec}")), "{err}");
            }
            if let Some(n) = entered {
                n.notify_one();
            }
            if let Some(r) = resume {
                r.notified().await;
            }
            if fail_after_read {
                return Err("intentional start failure".into());
            }
            Ok(())
        })
    }
}

#[tokio::test]
async fn installing_module_has_own_permissions_during_probe_mount_and_swap() {
    use tokio::sync::Notify;

    let tmp_cfg = std::env::temp_dir().join(format!(
        "ride-acl-installing-caps-{}.json",
        uuid::Uuid::new_v4()
    ));
    let orch = Orchestrator::new();
    crate::shared_config::mount_shared_config(
        &orch,
        crate::shared_config::SharedConfigStore::new(tmp_cfg.clone()),
    );
    let bus = orch.bus();

    // 1. probe -> ctx.ready() gap -> mount_probed keeps candidate permissions alive.
    let probed_bus = Arc::new(Mutex::new(None));
    let with_perm: Arc<dyn BusModule> = Arc::new(ConfigStartStub {
        id: "local/provider-stub",
        uses: vec!["host/kernel:config/providers".into()],
        check_allow: Some("providers"),
        check_deny: None,
        captured_bus: Some(Arc::clone(&probed_bus)),
        entered: None,
        resume: None,
        fail_after_read: false,
    });
    bus.probe(&with_perm)
        .await
        .expect("probe with declared permission succeeds");
    // Gap after probe() dropped Busy and before mount_probed() inserts into table.modules.
    let gap_bus = probed_bus.lock().unwrap().clone().expect("captured bus");
    get_config_section(&gap_bus, "local/provider-stub", "providers")
        .await
        .expect("post-probe pre-mount_probed background task retains permissions");
    bus.mount_probed(with_perm)
        .await
        .expect("mount_probed succeeds");

    // 2. Candidate missing `host/kernel:config/providers` is still denied during probe.
    let without_perm: Arc<dyn BusModule> = Arc::new(ConfigStartStub {
        id: "local/no-cap-stub",
        uses: Vec::new(),
        check_allow: Some("providers"),
        check_deny: None,
        captured_bus: None,
        entered: None,
        resume: None,
        fail_after_read: false,
    });
    let err = bus
        .probe(&without_perm)
        .await
        .expect_err("probe without permission must fail");
    assert!(err.contains("host/kernel:config/providers"), "{err}");

    // 3. Concurrent swap isolation: v1 (`config/mcp`) vs mid-flight v2 (`config/providers`).
    let v1_bus_slot = Arc::new(Mutex::new(None));
    let v1: Arc<dyn BusModule> = Arc::new(ConfigStartStub {
        id: "local/upgradable",
        uses: vec!["host/kernel:config/mcp".into()],
        check_allow: Some("mcp"),
        check_deny: Some("providers"),
        captured_bus: Some(Arc::clone(&v1_bus_slot)),
        entered: None,
        resume: None,
        fail_after_read: false,
    });
    bus.mount(v1).await.expect("mount v1 succeeds");
    let v1_bus = v1_bus_slot.lock().unwrap().clone().expect("v1 bus");

    let entered = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let v2_fail: Arc<dyn BusModule> = Arc::new(ConfigStartStub {
        id: "local/upgradable",
        uses: vec!["host/kernel:config/providers".into()],
        check_allow: Some("providers"),
        check_deny: Some("mcp"),
        captured_bus: None,
        entered: Some(Arc::clone(&entered)),
        resume: Some(Arc::clone(&resume)),
        fail_after_read: true,
    });

    let (swap_res, ()) = tokio::join!(bus.swap("local/upgradable", v2_fail), async {
        entered.notified().await;
        // While v2_fail.start() is suspended: v1 keeps `mcp` and does NOT gain `providers`.
        get_config_section(&v1_bus, "local/upgradable", "mcp")
            .await
            .expect("v1 retains mcp during concurrent v2 start");
        let err = get_config_section(&v1_bus, "local/upgradable", "providers")
            .await
            .expect_err("v1 must not inherit v2 providers permission");
        assert!(err.contains("host/kernel:config/providers"), "{err}");
        resume.notify_one();
    });
    let err = swap_res.expect_err("v2_fail start failure aborts swap");
    assert!(err.contains("intentional start failure"), "{err}");
    assert!(
        bus.module_permissions(&ModuleKey::new("local/upgradable"))
            .unwrap()
            .declares_use("host/kernel:config/mcp")
    );

    // 4. After successful swap to v2 (`config/providers`), draining v1 keeps its own `mcp` scope.
    let v2_ok: Arc<dyn BusModule> = Arc::new(ConfigStartStub {
        id: "local/upgradable",
        uses: vec!["host/kernel:config/providers".into()],
        check_allow: Some("providers"),
        check_deny: Some("mcp"),
        captured_bus: None,
        entered: None,
        resume: None,
        fail_after_read: false,
    });
    bus.swap("local/upgradable", v2_ok)
        .await
        .expect("swap to v2_ok succeeds");
    get_config_section(&v1_bus, "local/upgradable", "mcp")
        .await
        .expect("draining v1 retains its instance-scoped mcp permission");
    assert!(
        bus.module_permissions(&ModuleKey::new("local/upgradable"))
            .unwrap()
            .declares_use("host/kernel:config/providers")
    );

    let _ = std::fs::remove_file(tmp_cfg);
}
