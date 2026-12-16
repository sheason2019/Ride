//! Listener-declared visibility (`private` / `protect` / `public`),
//! unforgeable caller identity, and addressed module routing assertions
//! (`ride:kernel@0.4.0`).

use super::*;
use std::sync::Mutex;

#[tokio::test]
async fn private_channel_rejects_cross_module_caller_and_allows_self_and_host() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let owner = runtime
        .prepare_module(
            ModuleManifest::new("local/owner")
                .with_listen("local/test#private-ch", ChannelVisibility::Private),
            crate::wasm::BundleContext::new(
                "local/owner",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            bytes,
        )
        .unwrap();
    let caller = listener_module(
        &runtime,
        "local/caller",
        ChannelVisibility::Public,
        "local/test#call-target",
    );
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(owner)).await.unwrap();
    orch.mount_and_start(Arc::new(caller)).await.unwrap();
    let bus = orch.bus();

    // Cross-module call is rejected when target channel is `private`.
    let chain = bus.network.open();
    bus.network
        .set_attr(chain, "target_ch".into(), b"local/test#private-ch".to_vec());
    let err = bus
        .call_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "local/test#call-target",
            CallOptions::default(),
        )
        .await
        .expect_err("private channel must reject cross-module caller");
    assert!(
        err.contains("private to `local/owner`"),
        "unexpected error: {err}"
    );

    // Host caller is allowed on `private` channel.
    let host_chain = bus.network.open();
    bus.network
        .set_attr(host_chain, "seed".into(), b"from-host".to_vec());
    bus.call_on_chain(
        host_chain,
        ModuleKey::host("host"),
        None,
        "local/test#private-ch",
        CallOptions::default(),
    )
    .await
    .expect("host may invoke private channel");
    assert_eq!(
        bus.network.get_attr(host_chain, "seen").as_deref(),
        Some(&b"from-host"[..])
    );

    // Self-reentrant emit on `private` channel is allowed (`caller == listener_key`).
    let self_mod = listener_module(
        &runtime,
        "local/self-worker",
        ChannelVisibility::Private,
        "local/test#selfemit",
    );
    orch.mount_and_start(Arc::new(self_mod)).await.unwrap();
    let self_chain = bus.network.open();
    bus.call_on_chain(
        self_chain,
        ModuleKey::host("host"),
        None,
        "local/test#selfemit",
        CallOptions::default(),
    )
    .await
    .expect("self caller may invoke own private channel");
    assert_eq!(
        bus.network.get_attr(self_chain, "inner-saw").as_deref(),
        Some(&b"outer"[..])
    );
}

#[tokio::test]
async fn protected_channel_requires_user_approval_and_allows_once_approved() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let owner = listener_module(
        &runtime,
        "local/owner",
        ChannelVisibility::Protect,
        "local/test#protected-ch",
    );
    let unapproved_caller = listener_module(
        &runtime,
        "local/unapproved",
        ChannelVisibility::Public,
        "local/test#call-target",
    );
    let approved_caller = runtime
        .prepare_module(
            ModuleManifest::new("local/approved")
                .with_listen("local/test#call-target", ChannelVisibility::Public),
            crate::wasm::BundleContext::new(
                "local/approved",
                std::env::temp_dir(),
                BundlePermissions::default(),
            )
            .with_approved_channels(vec![ChannelApproval::new("local/test#protected-ch")]),
            bytes,
        )
        .unwrap();

    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(owner)).await.unwrap();
    orch.mount_and_start(Arc::new(unapproved_caller))
        .await
        .unwrap();
    orch.mount_and_start(Arc::new(approved_caller))
        .await
        .unwrap();
    let bus = orch.bus();

    let chain_denied = bus.network.open();
    bus.network.set_attr(
        chain_denied,
        "target_ch".into(),
        b"local/test#protected-ch".to_vec(),
    );
    let err = bus
        .call_on_chain(
            chain_denied,
            ModuleKey::host("host"),
            None,
            "local/test#call-target",
            CallOptions {
                target: Some(ModuleKey::new("local/unapproved")),
                ..CallOptions::default()
            },
        )
        .await
        .expect_err("unapproved caller must be refused on protected channel");
    assert!(
        err.contains("requires user approval"),
        "unexpected error: {err}"
    );

    let chain_ok = bus.network.open();
    bus.network.set_attr(
        chain_ok,
        "target_ch".into(),
        b"local/test#protected-ch".to_vec(),
    );
    bus.network
        .set_attr(chain_ok, "seed".into(), b"approved-seed".to_vec());
    bus.call_on_chain(
        chain_ok,
        ModuleKey::host("host"),
        None,
        "local/test#call-target",
        CallOptions {
            target: Some(ModuleKey::new("local/approved")),
            ..CallOptions::default()
        },
    )
    .await
    .expect("approved caller succeeds on protected channel");
    assert_eq!(
        bus.network.get_attr(chain_ok, "seen").as_deref(),
        Some(&b"approved-seed"[..])
    );
}

#[tokio::test]
async fn public_channel_allows_cross_module_and_cannot_forge_caller_identity() {
    let Some(bytes) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let spoofer = runtime
        .prepare_module(
            ModuleManifest::new("local/real-module")
                .with_listen("local/test#spoof", ChannelVisibility::Public),
            crate::wasm::BundleContext::new(
                "local/real-module",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            bytes,
        )
        .unwrap();
    let probe_listener = listener_module(
        &runtime,
        "local/probe-target",
        ChannelVisibility::Public,
        "local/test#probe",
    );
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(spoofer)).await.unwrap();
    orch.mount_and_start(Arc::new(probe_listener))
        .await
        .unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    bus.call_on_chain(
        chain,
        ModuleKey::host("host"),
        None,
        "local/test#spoof",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        bus.network.get_attr(chain, "observed_caller").as_deref(),
        Some(&b"local/real-module"[..])
    );
}

#[tokio::test]
async fn deliver_to_module_routes_only_to_addressed_module() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _) = network_bus(vec![
        listener(
            "local/mod-a",
            ChannelVisibility::Public,
            &["local/test#ping"],
            NetworkBehavior::WriteAttrThenEnd("handled", "from-a"),
            Arc::clone(&visits),
        ),
        listener(
            "local/mod-b",
            ChannelVisibility::Public,
            &["local/test#ping"],
            NetworkBehavior::WriteAttrThenEnd("handled", "from-b"),
            Arc::clone(&visits),
        ),
    ]);

    let reply = bus
        .deliver_to_module("local/mod-b", "local/test#ping", "peer-1", "hi".into())
        .await
        .expect("directed delivery succeeds");
    assert_eq!(
        reply.attrs.get("handled").map(Vec::as_slice),
        Some(&b"from-b"[..])
    );
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["local/mod-b:local/test#ping"]
    );

    let err = bus
        .deliver_to_module("local/missing", "local/test#ping", "peer-1", "hi".into())
        .await
        .expect_err("unknown target module must be rejected");
    assert!(err.contains("local/missing"), "{err}");
}

struct OwnerStub(&'static str, &'static str);

impl BusModule for OwnerStub {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new(self.0).with_provides(self.1)
    }
}

#[tokio::test]
async fn can_subscribe_and_origin_owner_access_enforce_unified_policy() {
    let m = ModuleManifest::new("ghcr.io/alice/mod");
    assert!(m.can_subscribe("ghcr.io/alice/mod#internal"));
    assert!(m.can_subscribe("ghcr.io/bob/api#ext/hook"));
    assert!(m.can_subscribe("host/kernel#ext/http"));
    assert!(m.can_subscribe("host/kernel#machine/join"));
    assert!(!m.can_subscribe("host/kernel#bundles"));
    assert!(!m.can_subscribe("host/kernel#*"));
    assert!(!m.can_subscribe("ghcr.io/bob/api#core"));

    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _) = network_bus(vec![listener(
        "local/ext",
        ChannelVisibility::Private,
        &["ghcr.io/acme/api#ext/hook"],
        NetworkBehavior::WriteAttrThenEnd("ok", "1"),
        visits,
    )]);
    bus.mount_local(Arc::new(OwnerStub(
        "ghcr.io/acme/provider",
        "ghcr.io/acme/api@0.1.0",
    )))
    .unwrap();

    bus.call_on_chain(
        bus.network.open(),
        ModuleKey::new("ghcr.io/acme/provider"),
        None,
        "ghcr.io/acme/api#ext/hook",
        CallOptions::default(),
    )
    .await
    .expect("origin owner can invoke private extension channel");

    let err = bus
        .call_on_chain(
            bus.network.open(),
            ModuleKey::new("local/intruder"),
            None,
            "ghcr.io/acme/api#ext/hook",
            CallOptions::default(),
        )
        .await
        .expect_err("unrelated caller cannot invoke private extension channel");
    assert!(err.contains("is private to `local/ext`"), "{err}");
}
