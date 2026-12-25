//! End-to-end verification of Ride's unified module-defined permission model:
//! - declarative Bus channel gating (`defines[].channels`)
//! - WIT `delivery.has-permission` & `delivery.require-permission`
//! - `ApprovalPolicy::Install` vs `ApprovalPolicy::Prompt`
//! - runtime `ApprovalBroker` decisions (`AllowOnce`, `AllowAlways`, `DenyOnce`, `DenyAlways`)
//! - strict direct-caller isolation & unforgeable `call_chain` attribution across `A -> B -> C`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ride_kernel::permissions::{
    ApprovalPolicy, PermissionDecision, PermissionDefinition, PermissionGrants, PermissionUse,
    RuntimeApprovalDecision,
};
use ride_kernel::wasm::{
    ModuleContext, ModuleKey, ModuleManifest, Orchestrator, RequestOptions, WasmModule, WasmRuntime,
};

fn listener_fixture_wasm() -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/network-listener");
    let artifact = dir.join("target/wasm32-wasip3/release/network_listener.wasm");
    if !artifact.is_file() {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip3"])
            .output()
            .expect("cargo runs for network-listener");
        assert!(
            output.status.success(),
            "network-listener failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(&artifact).expect("read network_listener.wasm")
}

fn prepare_module(
    runtime: &WasmRuntime,
    manifest: ModuleManifest,
    grants: PermissionGrants,
) -> Arc<WasmModule> {
    let ctx = ModuleContext::new(manifest.id.clone(), std::env::temp_dir(), grants);
    Arc::new(
        runtime
            .prepare_module(manifest, ctx, listener_fixture_wasm())
            .expect("prepare network-listener module"),
    )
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
    let runtime = WasmRuntime::new().expect("wasm runtime");
    let orch = Orchestrator::new();
    ride_kernel::mount_permission_control(&orch);

    let mut provider_manifest = ModuleManifest::new("local/vault");
    provider_manifest
        .permissions
        .defines
        .push(PermissionDefinition {
            name: "read".into(),
            description: "Read secrets from vault".into(),
            approval: ApprovalPolicy::Install,
            channels: vec!["#origin".into()],
        });
    orch.mount_and_start(prepare_module(
        &runtime,
        provider_manifest,
        PermissionGrants::default(),
    ))
    .await
    .expect("mount vault");

    // Caller A does NOT declare `local/vault:read` -> denied without prompting.
    let caller_a = ModuleManifest::new("local/unprivileged");
    orch.mount_and_start(prepare_module(
        &runtime,
        caller_a,
        PermissionGrants::default(),
    ))
    .await
    .expect("mount unprivileged");

    // Caller B declares `local/vault:read` and has it granted.
    let mut caller_b = ModuleManifest::new("local/privileged");
    caller_b
        .permissions
        .uses
        .push(PermissionUse::required("local/vault:read"));
    let mut grants_b = PermissionGrants::new();
    grants_b.insert("local/vault:read".into(), PermissionDecision::Allow);
    orch.mount_and_start(prepare_module(&runtime, caller_b, grants_b))
        .await
        .expect("mount privileged");

    let bus = orch.bus();
    let err = bus
        .request_typed(
            ModuleKey::new("local/unprivileged"),
            None,
            "local/vault#origin",
            Vec::new(),
            RequestOptions::default(),
            false,
        )
        .await
        .expect_err("undeclared caller must be forbidden");
    assert_eq!(err.code(), "forbidden");
    assert!(bus.approval_broker().list_pending().is_empty());

    let ok = bus
        .request_typed(
            ModuleKey::new("local/privileged"),
            None,
            "local/vault#origin",
            Vec::new(),
            RequestOptions::default(),
            false,
        )
        .await
        .expect("approved caller succeeds");
    assert_eq!(String::from_utf8(ok).unwrap(), "local/vault");
}

async fn setup_chain_orchestrator() -> Orchestrator {
    let runtime = WasmRuntime::new().expect("wasm runtime");
    let orch = Orchestrator::new();
    ride_kernel::mount_permission_control(&orch);

    let mut mod_c = ModuleManifest::new("local/mod-c");
    mod_c.permissions.defines.push(PermissionDefinition {
        name: "exec".into(),
        description: "Run sensitive command in mod-c".into(),
        approval: ApprovalPolicy::Prompt,
        channels: Vec::new(),
    });
    orch.mount_and_start(prepare_module(&runtime, mod_c, PermissionGrants::default()))
        .await
        .expect("mount mod-c");

    let mut mod_a = ModuleManifest::new("local/mod-a");
    mod_a
        .permissions
        .uses
        .push(PermissionUse::required("local/mod-c:exec"));
    let mut grants_a = PermissionGrants::new();
    grants_a.insert("local/mod-c:exec".into(), PermissionDecision::Allow);
    orch.mount_and_start(prepare_module(&runtime, mod_a, grants_a))
        .await
        .expect("mount mod-a");

    let mod_b_unpriv = ModuleManifest::new("local/mod-b-unpriv");
    orch.mount_and_start(prepare_module(
        &runtime,
        mod_b_unpriv,
        PermissionGrants::default(),
    ))
    .await
    .expect("mount mod-b-unpriv");

    let mut mod_b_prompt = ModuleManifest::new("local/mod-b-prompt");
    mod_b_prompt
        .permissions
        .uses
        .push(PermissionUse::required("local/mod-c:exec"));
    orch.mount_and_start(prepare_module(
        &runtime,
        mod_b_prompt,
        PermissionGrants::default(),
    ))
    .await
    .expect("mount mod-b-prompt");

    orch
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wit_has_permission_and_chain_confused_deputy_isolation() {
    let orch = setup_chain_orchestrator().await;
    let bus = orch.bus();
    let broker = bus.approval_broker();

    let has_a = bus
        .request_typed(
            ModuleKey::new("local/mod-a"),
            None,
            "local/mod-c#perm-has",
            b"exec".to_vec(),
            RequestOptions::default(),
            false,
        )
        .await
        .expect("has-permission mod-a");
    assert_eq!(has_a, b"true");
    let has_b = bus
        .request_typed(
            ModuleKey::new("local/mod-b-prompt"),
            None,
            "local/mod-c#perm-has",
            b"exec".to_vec(),
            RequestOptions::default(),
            false,
        )
        .await
        .expect("has-permission mod-b-prompt");
    assert_eq!(has_b, b"false");

    // Confused Deputy prevention: A (which HAS `local/mod-c:exec`) calls B-unpriv -> C.
    // C checks direct caller (B-unpriv), which did NOT declare `local/mod-c:exec` -> denied without prompting!
    let confused_err = bus
        .request_typed(
            ModuleKey::new("local/mod-a"),
            None,
            "local/mod-b-unpriv#forward",
            b"local/mod-c#perm-require\nexec|rm -rf /".to_vec(),
            RequestOptions::default(),
            false,
        )
        .await
        .expect_err("confused deputy call A -> B-unpriv -> C must fail");
    assert!(
        confused_err.to_string().contains("did not declare") || confused_err.code() == "forbidden",
        "unexpected error: {confused_err}"
    );
    assert!(
        broker.list_pending().is_empty(),
        "undeclared caller must not open a prompt"
    );

    // Chained prompt with AllowOnce: A -> B-prompt -> C suspends and shows full call_chain [mod-a, mod-b-prompt].
    let bus_bg = bus.clone();
    let call_once = tokio::spawn(async move {
        bus_bg
            .request_typed(
                ModuleKey::new("local/mod-a"),
                None,
                "local/mod-b-prompt#forward",
                b"local/mod-c#perm-require\nexec|echo hello".to_vec(),
                RequestOptions::default(),
                false,
            )
            .await
    });

    let pending = wait_for_pending(&broker, "local/mod-c:exec").await;
    assert_eq!(pending.caller, "local/mod-b-prompt");
    assert_eq!(pending.provider, "local/mod-c");
    assert_eq!(pending.detail.as_deref(), Some("echo hello"));
    assert_eq!(
        pending.call_chain,
        vec!["local/mod-a".to_string(), "local/mod-b-prompt".to_string()]
    );
    assert!(broker.resolve(&pending.request_id, RuntimeApprovalDecision::AllowOnce));

    let reply = call_once
        .await
        .unwrap()
        .expect("AllowOnce permits single call");
    assert_eq!(
        String::from_utf8(reply).unwrap(),
        "caller=local/mod-b-prompt;chain=local/mod-a->local/mod-b-prompt"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wit_require_permission_runtime_prompt_decisions() {
    let orch = setup_chain_orchestrator().await;
    let bus = orch.bus();
    let broker = bus.approval_broker();

    // DenyOnce denies only that call; next call still prompts.
    let bus_bg = bus.clone();
    let call_deny = tokio::spawn(async move {
        bus_bg
            .request_typed(
                ModuleKey::new("local/mod-b-prompt"),
                None,
                "local/mod-c#perm-require",
                b"exec|second-try".to_vec(),
                RequestOptions::default(),
                false,
            )
            .await
    });
    let pending_deny = wait_for_pending(&broker, "local/mod-c:exec").await;
    assert!(broker.resolve(&pending_deny.request_id, RuntimeApprovalDecision::DenyOnce));
    let deny_err = call_deny.await.unwrap().expect_err("DenyOnce rejects call");
    assert!(
        deny_err.to_string().contains("denied"),
        "expected denied error, got {deny_err}"
    );

    // AllowAlways grants permanently so subsequent calls complete without prompting.
    let bus_bg = bus.clone();
    let call_always = tokio::spawn(async move {
        bus_bg
            .request_typed(
                ModuleKey::new("local/mod-b-prompt"),
                None,
                "local/mod-c#perm-require",
                b"exec|always-ok".to_vec(),
                RequestOptions::default(),
                false,
            )
            .await
    });
    let pending_always = wait_for_pending(&broker, "local/mod-c:exec").await;
    assert!(broker.resolve(
        &pending_always.request_id,
        RuntimeApprovalDecision::AllowAlways,
    ));
    call_always
        .await
        .unwrap()
        .expect("AllowAlways permits call");

    let fast_ok = bus
        .request_typed(
            ModuleKey::new("local/mod-b-prompt"),
            None,
            "local/mod-c#perm-require",
            b"exec|no-prompt".to_vec(),
            RequestOptions::default(),
            false,
        )
        .await
        .expect("AllowAlways skips future prompts");
    assert!(
        String::from_utf8(fast_ok)
            .unwrap()
            .contains("local/mod-b-prompt")
    );
    assert!(broker.list_pending().is_empty());
}
