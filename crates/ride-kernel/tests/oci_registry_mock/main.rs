//! Phase 4 E2E gate: headless Axum Mock OCI Registry v2 + separate CDN server.
//! Covers 401 Bearer handshake, 307 CDN redirect without auth leakage, 429 retry,
//! incremental CAS layer delta, HEAD-only up-to-date upgrade, `@sha256:` pinning,
//! protocol mismatch preflight, mirror prefix rewriting, tamper rejection,
//! offline CAS rollback, and `gc_blobs`.

mod server;

use std::sync::atomic::Ordering;

use ride_kernel::VIRTUAL_HOST_FS;
use ride_kernel::module::ModuleSource;
use serde_json::json;

use server::{new_harness, publish_module, start_mock_servers};

#[tokio::test(flavor = "multi_thread")]
async fn mock_oci_e2e_auth_redirect_429_incremental_head_pin_rollback_gc() {
    let (state, reg_addr, reg_handle, cdn_handle) = start_mock_servers().await;
    let default_tag = format!("protocol-{}", ride_kernel::wasm::PROTOCOL_VERSION);
    let canonical_id = format!("{reg_addr}/org/hello-oci");
    let rev1 = publish_module(
        &state,
        "org/hello-oci",
        &canonical_id,
        &default_tag,
        "0.1.0",
        ride_kernel::wasm::PROTOCOL_VERSION,
        b"export function mount() { return () => {}; }",
    );
    state.remaining_429s.store(1, Ordering::SeqCst);

    let tmp = tempfile::tempdir().unwrap();
    let (orch, loader) = new_harness(tmp.path());
    let spec = canonical_id.clone();

    // 1. Inspect remote: 401 -> Bearer token -> 429 retry -> manifest+config+metadata only (0 CDN wasm/assets hits).
    let preview = loader.inspect_remote(&spec).await.expect("inspect_remote");
    assert_eq!(preview.id, canonical_id);
    assert_eq!(preview.version, "0.1.0");
    assert!(preview.missing_layer_count >= 2);
    assert_eq!(state.cdn_saw_auth.load(Ordering::SeqCst), 0);
    assert_eq!(
        state
            .blob_cdn_hits
            .lock()
            .unwrap()
            .get(&rev1.wasm_digest)
            .copied()
            .unwrap_or(0),
        0
    );

    // 2. Install remote -> pulls layers via 307 CDN redirect without auth leakage.
    let approve = vec![VIRTUAL_HOST_FS.to_string()];
    let report1 = loader
        .install_remote(&orch.bus(), &spec, &approve)
        .await
        .expect("install_remote v0.1.0");
    assert!(report1.enabled);
    assert_eq!(state.cdn_saw_auth.load(Ordering::SeqCst), 0);
    assert_eq!(
        state.blob_cdn_hits.lock().unwrap().get(&rev1.wasm_digest),
        Some(&1)
    );
    assert_eq!(
        state.blob_cdn_hits.lock().unwrap().get(&rev1.assets_digest),
        Some(&1)
    );

    // 3. Subscribe a candidate catalog advertising v0.1.0; up-to-date catalog upgrade
    //    must issue only 1 catalog HEAD and zero manifest/blob GETs.
    let catalog_v1 = json!({
        "schema": 1,
        "name": "Test Catalog",
        "modules": [{
            "id": canonical_id,
            "reference": format!("{canonical_id}:{default_tag}"),
            "name": "Hello OCI",
            "version": "0.1.0",
            "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
            "permissions": [VIRTUAL_HOST_FS]
        }]
    });
    server::publish_candidate_catalog(&state, "org/catalog", &default_tag, &catalog_v1);
    let catalog_ref = format!("{reg_addr}/org/catalog");
    loader
        .candidate_subscribe(&catalog_ref)
        .await
        .expect("subscribe catalog v1");

    let gets_before = state.manifest_get_hits.load(Ordering::SeqCst);
    let heads_before = state.manifest_head_hits.load(Ordering::SeqCst);
    let up_to_date = loader
        .candidate_upgrade(&orch.bus(), true)
        .await
        .expect("catalog upgrade when unchanged");
    assert_eq!(up_to_date.succeeded, 0);
    assert_eq!(up_to_date.failed, 0);
    assert_eq!(
        state.manifest_head_hits.load(Ordering::SeqCst),
        heads_before + 1
    );
    assert_eq!(state.manifest_get_hits.load(Ordering::SeqCst), gets_before);

    // 4. Incremental catalog upgrade to v0.1.1 (wasm unchanged, UI layer changed -> 0 new wasm CDN GETs!).
    let rev2 = publish_module(
        &state,
        "org/hello-oci",
        &canonical_id,
        "0.1.1",
        "0.1.1",
        ride_kernel::wasm::PROTOCOL_VERSION,
        b"export function mount() { console.log('v2'); return () => {}; }",
    );
    assert_eq!(rev1.wasm_digest, rev2.wasm_digest);
    assert_ne!(rev1.assets_digest, rev2.assets_digest);
    let catalog_v2 = json!({
        "schema": 1,
        "name": "Test Catalog",
        "modules": [{
            "id": canonical_id,
            "reference": format!("{canonical_id}:0.1.1"),
            "name": "Hello OCI",
            "version": "0.1.1",
            "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
            "permissions": [VIRTUAL_HOST_FS]
        }]
    });
    server::publish_candidate_catalog(&state, "org/catalog", &default_tag, &catalog_v2);
    let upgraded = loader
        .candidate_upgrade(&orch.bus(), true)
        .await
        .expect("catalog upgrade v0.1.1");
    assert_eq!(upgraded.succeeded, 1, "{upgraded:?}");
    assert_eq!(upgraded.failed, 0, "{upgraded:?}");
    let report2 = upgraded.results[0].report.as_ref().expect("upgrade report");
    assert_eq!(report2.version, "0.1.1");
    assert!(
        report2.enabled,
        "upgrade inherits previously approved host/kernel:fs"
    );
    assert_eq!(
        state.blob_cdn_hits.lock().unwrap().get(&rev1.wasm_digest),
        Some(&1),
        "unchanged wasm layer must not be re-downloaded"
    );
    assert_eq!(
        state.blob_cdn_hits.lock().unwrap().get(&rev2.assets_digest),
        Some(&1)
    );

    // 5. Shut down registry & CDN completely -> offline CAS rollback to v0.1.0 + GC.
    reg_handle.abort();
    cdn_handle.abort();
    let rolled = loader
        .rollback(&orch.bus(), &canonical_id)
        .await
        .expect("offline rollback");
    assert_eq!(rolled.version, "0.1.0");
    assert!(rolled.enabled);
    let gc = loader.gc_blobs().await.expect("gc_blobs");
    assert!(
        gc.removed_blobs >= 2,
        "expected orphaned v0.1.1 blobs removed: {gc:?}"
    );
    assert!(gc.kept_blobs >= 3);
    assert!(gc.freed_bytes > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_oci_mirror_pinning_origin_binding_protocol_and_tamper() {
    let (state, reg_addr, _reg_handle, _cdn_handle) = start_mock_servers().await;
    // Mirror maps `ghcr.io` -> `http://{reg_addr}/mirror`; logical canonical ID stays `ghcr.io/acme/std`.
    let rev = publish_module(
        &state,
        "mirror/acme/std",
        "ghcr.io/acme/std",
        "v0.1.0",
        "0.1.0",
        ride_kernel::wasm::PROTOCOL_VERSION,
        b"export function mount() { return () => {}; }",
    );
    // Origin-binding violation: remote manifest claims an unrelated `id`.
    let _spoofed = publish_module(
        &state,
        "mirror/acme/spoofed",
        "ghcr.io/other/imposter",
        "v0.1.0",
        "0.1.0",
        ride_kernel::wasm::PROTOCOL_VERSION,
        b"export function mount() {}",
    );

    // Protocol mismatch must fail at config check with zero layer downloads.
    let bad_proto_id = format!("{reg_addr}/mirror/acme/badproto");
    let bad_proto = publish_module(
        &state,
        "mirror/acme/badproto",
        &bad_proto_id,
        "v9.0.0",
        "9.0.0",
        "99.0.0",
        b"export function mount() {}",
    );
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("config.json"),
        serde_json::to_vec_pretty(&json!({
            "oci_mirrors": { "ghcr.io": format!("http://{reg_addr}/mirror") }
        }))
        .unwrap(),
    )
    .unwrap();

    let (orch, loader) = new_harness(tmp.path());
    let err_proto = loader
        .inspect_remote(&format!("{reg_addr}/mirror/acme/badproto:v9.0.0"))
        .await
        .unwrap_err();
    assert!(err_proto.contains("99.0.0"), "{err_proto}");
    assert_eq!(
        state
            .blob_cdn_hits
            .lock()
            .unwrap()
            .get(&bad_proto.wasm_digest)
            .copied()
            .unwrap_or(0),
        0
    );

    let approve = vec![VIRTUAL_HOST_FS.to_string()];
    let preview = loader
        .inspect_remote("acme/std@v0.1.0")
        .await
        .expect("preview via mirror");
    assert_eq!(preview.id, "ghcr.io/acme/std");

    // Origin Binding rejects spoofed `id`.
    let err_origin = loader
        .install_remote(&orch.bus(), "acme/spoofed@v0.1.0", &approve)
        .await
        .unwrap_err();
    assert!(
        err_origin.contains("origin") || err_origin.contains("ghcr.io/acme/spoofed"),
        "expected origin binding error, got: {err_origin}"
    );

    // Tampered blob from CDN is rejected before staging.
    state.tampered_blobs.lock().unwrap().insert(
        rev.assets_digest.clone(),
        b"corrupt-tampered-bytes".to_vec(),
    );
    let err_tamper = loader
        .install_remote(&orch.bus(), "acme/std@v0.1.0", &approve)
        .await
        .unwrap_err();
    assert!(
        err_tamper.contains("Invalid digest") || err_tamper.contains("mismatch"),
        "{err_tamper}"
    );
    state.tampered_blobs.lock().unwrap().clear();

    // Pinned @sha256: install succeeds and records OCI source.
    let pinned_spec = format!("acme/std@{}", rev.manifest_digest);
    let installed = loader
        .install_remote(&orch.bus(), &pinned_spec, &approve)
        .await
        .expect("pinned install succeeds");
    assert!(installed.enabled);
    assert!(matches!(
        loader.list().unwrap().first().unwrap().source,
        ModuleSource::Oci { .. }
    ));
}

struct CandidateFixture {
    safe_id: String,
    risky_id: String,
    missing_id: String,
    incompat_id: String,
    catalog_ref: String,
    catalog_digest: String,
}

fn seed_mock_candidate_fixture(state: &server::MockState, reg_addr: &str) -> CandidateFixture {
    let default_tag = format!("protocol-{}", ride_kernel::wasm::PROTOCOL_VERSION);
    let safe_id = format!("{reg_addr}/store/mod-safe");
    let risky_id = format!("{reg_addr}/store/mod-risky");
    let missing_id = format!("{reg_addr}/store/mod-missing");
    let incompat_id = format!("{reg_addr}/store/mod-old");

    server::publish_module_with_perms(
        state,
        "store/mod-safe",
        &safe_id,
        ("0.1.0", "0.1.0", ride_kernel::wasm::PROTOCOL_VERSION),
        b"export function mount() { return () => {}; }",
        &[],
    );
    server::publish_module_with_perms(
        state,
        "store/mod-risky",
        &risky_id,
        ("0.1.0", "0.1.0", ride_kernel::wasm::PROTOCOL_VERSION),
        b"export function mount() { return () => {}; }",
        &[VIRTUAL_HOST_FS],
    );

    let catalog_json = json!({
        "schema": 1,
        "name": "Acme Store",
        "description": "Test OCI candidate catalog",
        "updated_at": "2026-12-23T00:00:00Z",
        "modules": [
            {
                "id": safe_id,
                "reference": format!("{safe_id}:0.1.0"),
                "name": "Safe Module",
                "summary": "Zero install permissions",
                "version": "0.1.0",
                "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
                "category": "core",
                "tags": ["safe"],
                "permissions": []
            },
            {
                "id": risky_id,
                "reference": format!("{risky_id}:0.1.0"),
                "name": "Risky Module",
                "summary": "Needs host/kernel:fs approval",
                "version": "0.1.0",
                "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
                "category": "tools",
                "tags": ["fs"],
                "permissions": [VIRTUAL_HOST_FS]
            },
            {
                "id": incompat_id,
                "reference": format!("{incompat_id}:0.1.0"),
                "name": "Legacy Module",
                "summary": "Old protocol",
                "version": "0.1.0",
                "protocol": "0.0.1",
                "category": "legacy"
            }
        ]
    });
    let catalog_digest =
        server::publish_candidate_catalog(state, "store/candidates", &default_tag, &catalog_json);

    CandidateFixture {
        safe_id,
        risky_id,
        missing_id,
        incompat_id,
        catalog_ref: format!("{reg_addr}/store/candidates"),
        catalog_digest,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_oci_candidate_subscribe_head_refresh_gc_and_batch_install() {
    let (state, reg_addr, _reg_handle, _cdn_handle) = start_mock_servers().await;
    let tmp = tempfile::tempdir().unwrap();
    let (orch, loader) = new_harness(tmp.path());
    let fx = seed_mock_candidate_fixture(&state, &reg_addr);
    let (safe_id, risky_id, missing_id, incompat_id, catalog_ref, catalog_digest) = (
        fx.safe_id,
        fx.risky_id,
        fx.missing_id,
        fx.incompat_id,
        fx.catalog_ref,
        fx.catalog_digest,
    );

    // 1. Default empty snapshot (no built-in sources).
    let empty = loader.candidate_snapshot().expect("empty snapshot");
    assert!(empty.sources.is_empty());
    assert!(empty.modules.is_empty());

    // 2. Subscribe pulls and caches catalog.
    let source = loader
        .candidate_subscribe(&catalog_ref)
        .await
        .expect("subscribe succeeds");
    assert_eq!(source.name, "Acme Store");
    assert_eq!(source.module_count, 3);
    assert_eq!(source.digest.as_deref(), Some(catalog_digest.as_str()));

    let snap = loader.candidate_snapshot().expect("cached snapshot");
    assert_eq!(snap.modules.len(), 3);
    assert_eq!(
        snap.modules
            .iter()
            .find(|m| m.id == incompat_id)
            .unwrap()
            .status,
        ride_kernel::CandidateInstallStatus::Incompatible
    );

    // 3. Unchanged refresh uses HEAD-only without GETting the manifest again.
    let gets_before = state.manifest_get_hits.load(Ordering::SeqCst);
    let heads_before = state.manifest_head_hits.load(Ordering::SeqCst);
    let refreshed = loader.candidate_refresh(None).await.expect("head refresh");
    assert_eq!(refreshed.modules.len(), 3);
    assert_eq!(
        state.manifest_head_hits.load(Ordering::SeqCst),
        heads_before + 1
    );
    assert_eq!(state.manifest_get_hits.load(Ordering::SeqCst), gets_before);

    // 4. GC keeps cached candidate manifest & layer blobs alive.
    let gc = loader.gc_blobs().await.expect("gc");
    assert!(
        gc.kept_blobs >= 2,
        "candidate blobs must survive GC: {gc:?}"
    );
    assert_eq!(loader.candidate_snapshot().unwrap().modules.len(), 3);

    // 5. Batch install: safe enables immediately, risky stays pending, missing fails in isolation.
    let batch = loader
        .install_remote_batch(
            &orch.bus(),
            &[
                format!("{safe_id}:0.1.0"),
                format!("{risky_id}:0.1.0"),
                format!("{missing_id}:0.1.0"),
            ],
        )
        .await
        .expect("batch install returns partial report");
    assert_eq!(batch.succeeded, 2);
    assert_eq!(batch.failed, 1);

    let safe_res = batch.results[0].report.as_ref().expect("safe report");
    assert!(safe_res.enabled);

    let risky_res = batch.results[1].report.as_ref().expect("risky report");
    assert!(risky_res.enabled);

    assert!(batch.results[2].report.is_none());
    assert!(batch.results[2].error.is_some());

    let after_install = loader.candidate_snapshot().expect("snapshot after install");
    assert_eq!(
        after_install
            .modules
            .iter()
            .find(|m| m.id == safe_id)
            .unwrap()
            .status,
        ride_kernel::CandidateInstallStatus::Installed
    );
    assert_eq!(
        after_install
            .modules
            .iter()
            .find(|m| m.id == risky_id)
            .unwrap()
            .status,
        ride_kernel::CandidateInstallStatus::Installed
    );

    // 6. Disabling hides modules; unsubscribing removes config & cache.
    let disabled = loader
        .candidate_set_enabled(&catalog_ref, false)
        .await
        .expect("disable source");
    assert!(!disabled.enabled);
    assert!(loader.candidate_snapshot().unwrap().modules.is_empty());

    loader
        .candidate_unsubscribe(&catalog_ref)
        .await
        .expect("unsubscribe");
    assert!(loader.candidate_snapshot().unwrap().sources.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_oci_batch_install_handles_intra_batch_deps_and_refresh_failure() {
    let (state, reg_addr, _reg_handle, _cdn_handle) = start_mock_servers().await;
    let default_tag = format!("protocol-{}", ride_kernel::wasm::PROTOCOL_VERSION);

    let dep_id = format!("{reg_addr}/store/mod-dep");
    let consumer_id = format!("{reg_addr}/store/mod-consumer");

    server::publish_module_with_asyncapi_json(
        &state,
        "store/mod-dep",
        &dep_id,
        ("0.1.0", "0.1.0", ride_kernel::wasm::PROTOCOL_VERSION),
        b"export function mount() { return () => {}; }",
        json!({
            "asyncapi": "3.0.0",
            "info": { "title": "mod-dep", "version": "0.1.0" },
            "channels": {
                "api": { "address": "store/dep/api", "x-default-permissions": "allow" }
            },
            "operations": {
                "serve": { "action": "receive", "channel": { "$ref": "#/channels/api" }, "x-mode": "request" }
            }
        }),
    );
    server::publish_module_with_asyncapi_json(
        &state,
        "store/mod-consumer",
        &consumer_id,
        ("0.1.0", "0.1.0", ride_kernel::wasm::PROTOCOL_VERSION),
        b"export function mount() { return () => {}; }",
        json!({
            "asyncapi": "3.0.0",
            "info": { "title": "mod-consumer", "version": "0.1.0" },
            "channels": {
                "api": { "address": "store/dep/api" }
            },
            "operations": {
                "call": { "action": "send", "channel": { "$ref": "#/channels/api" }, "x-mode": "request" }
            }
        }),
    );

    let tmp = tempfile::tempdir().unwrap();
    let (orch, loader) = new_harness(tmp.path());

    // Batch installing [consumer, dep] where consumer depends on dep must succeed for both
    // without clobbering staging dirs, and both must remain `explicit == true`.
    let batch = loader
        .install_remote_batch(
            &orch.bus(),
            &[format!("{consumer_id}:0.1.0"), format!("{dep_id}:0.1.0")],
        )
        .await
        .expect("intra-batch dependency install succeeds");
    assert_eq!(batch.succeeded, 2, "{batch:?}");
    assert_eq!(batch.failed, 0, "{batch:?}");

    let views = loader.list_views().unwrap();
    let consumer = views.iter().find(|v| v.id == consumer_id).unwrap();
    let dep = views.iter().find(|v| v.id == dep_id).unwrap();
    assert!(consumer.explicit && consumer.enabled);
    assert!(dep.explicit && dep.enabled);

    // When a subscribed catalog disappears from the remote registry, refresh records last_error
    // and candidate_upgrade(true) must fail closed instead of claiming up-to-date.
    let catalog_json = json!({
        "schema": 1,
        "name": "Ephemeral Store",
        "modules": []
    });
    server::publish_candidate_catalog(&state, "store/ephemeral", &default_tag, &catalog_json);
    let ephemeral_ref = format!("{reg_addr}/store/ephemeral");
    loader
        .candidate_subscribe(&ephemeral_ref)
        .await
        .expect("subscribe succeeds while catalog exists");

    state
        .manifests
        .lock()
        .unwrap()
        .retain(|k, _| !k.starts_with("store/ephemeral:"));

    let refreshed = loader
        .candidate_refresh(Some(&ephemeral_ref))
        .await
        .expect("refresh returns snapshot with error");
    assert!(
        refreshed.sources[0].last_error.is_some(),
        "refresh must record remote error when catalog disappears: {:?}",
        refreshed.sources[0]
    );

    // When every enabled catalog fails refresh, candidate_upgrade(true) must fail closed.
    let err = loader
        .candidate_upgrade(&orch.bus(), true)
        .await
        .expect_err("candidate_upgrade must not claim up-to-date when all catalog refreshes fail");
    assert!(
        err.contains("failed to refresh candidate catalogs"),
        "{err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_oci_candidate_upgrade_preserves_transitive_dep_explicit_flag() {
    let (state, reg_addr, _reg_handle, _cdn_handle) = start_mock_servers().await;
    let default_tag = format!("protocol-{}", ride_kernel::wasm::PROTOCOL_VERSION);
    let tmp = tempfile::tempdir().unwrap();
    let (orch, loader) = new_harness(tmp.path());

    let trans_dep_id = format!("{reg_addr}/store/trans-dep");
    let trans_parent_id = format!("{reg_addr}/store/trans-parent");
    let dep_asyncapi = json!({
        "asyncapi": "3.0.0",
        "info": { "title": "trans-dep", "version": "0.1.0" },
        "channels": {
            "api": { "address": "store/trans/api", "x-default-permissions": "allow" }
        },
        "operations": {
            "serve": { "action": "receive", "channel": { "$ref": "#/channels/api" }, "x-mode": "request" }
        }
    });
    server::publish_module_with_asyncapi_json(
        &state,
        "store/trans-dep",
        &trans_dep_id,
        ("0.1.0", "0.1.0", ride_kernel::wasm::PROTOCOL_VERSION),
        b"export function mount() { return () => {}; }",
        dep_asyncapi.clone(),
    );
    server::publish_module_with_asyncapi_json(
        &state,
        "store/trans-parent",
        &trans_parent_id,
        ("0.1.0", "0.1.0", ride_kernel::wasm::PROTOCOL_VERSION),
        b"export function mount() { return () => {}; }",
        json!({
            "asyncapi": "3.0.0",
            "info": { "title": "trans-parent", "version": "0.1.0" },
            "channels": {
                "api": { "address": "store/trans/api" }
            },
            "operations": {
                "call": { "action": "send", "channel": { "$ref": "#/channels/api" }, "x-mode": "request" }
            }
        }),
    );
    let initial_catalog = json!({
        "schema": 1,
        "name": "Upgrade Store",
        "modules": [{
            "id": trans_dep_id,
            "reference": format!("{trans_dep_id}:0.1.0"),
            "name": "Trans Dep",
            "version": "0.1.0",
            "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
            "provides_channels": ["store/trans/api"]
        }]
    });
    server::publish_candidate_catalog(&state, "store/upgrade", &default_tag, &initial_catalog);
    loader
        .candidate_subscribe(&format!("{reg_addr}/store/upgrade"))
        .await
        .expect("subscribe initial catalog");
    loader
        .install_remote(&orch.bus(), &format!("{trans_parent_id}:0.1.0"), &[])
        .await
        .expect("install parent + transitive dep");
    assert!(
        !loader
            .list_views()
            .unwrap()
            .into_iter()
            .find(|v| v.id == trans_dep_id)
            .unwrap()
            .explicit
    );

    server::publish_module_with_asyncapi_json(
        &state,
        "store/trans-dep",
        &trans_dep_id,
        ("0.2.0", "0.2.0", ride_kernel::wasm::PROTOCOL_VERSION),
        b"export function mount() { return () => {}; }",
        dep_asyncapi,
    );
    let upgrade_catalog = json!({
        "schema": 1,
        "name": "Upgrade Store",
        "modules": [{
            "id": trans_dep_id,
            "reference": format!("{trans_dep_id}:0.2.0"),
            "name": "Trans Dep",
            "version": "0.2.0",
            "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
            "provides_channels": ["store/trans/api"]
        }]
    });
    server::publish_candidate_catalog(&state, "store/upgrade", &default_tag, &upgrade_catalog);
    let upgraded = loader
        .candidate_upgrade(&orch.bus(), true)
        .await
        .expect("catalog upgrade upgrades transitive dep");
    assert_eq!(upgraded.succeeded, 1, "{upgraded:?}");
    let dep_after = loader
        .list_views()
        .unwrap()
        .into_iter()
        .find(|v| v.id == trans_dep_id)
        .unwrap();
    assert_eq!(dep_after.version, "0.2.0");
    assert!(
        !dep_after.explicit,
        "candidate_upgrade must preserve explicit == false on transitive dependencies"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn inspect_remote_reports_pending_defines_and_provides_channels() {
    let (state, reg_addr, _reg_handle, _cdn_handle) = start_mock_servers().await;
    let id = format!("{reg_addr}/acme/agent-preview");
    server::publish_module_with_asyncapi_json(
        &state,
        "acme/agent-preview",
        &id,
        ("v0.1.0", "0.1.0", ride_kernel::wasm::PROTOCOL_VERSION),
        b"export function mount() { return () => {}; }",
        json!({
            "asyncapi": "3.0.0",
            "info": { "title": "agent-preview", "version": "0.1.0" },
            "channels": {
                "fs": { "address": "kernel/host/fs" },
                "exec": { "address": "kernel/host/exec" },
                "tools": {
                    "address": "acme/tools/exec",
                    "description": "Execute tools",
                    "x-default-permissions": "approve"
                }
            },
            "operations": {
                "useFs": { "action": "send", "channel": { "$ref": "#/channels/fs" }, "x-mode": "virtual" },
                "useExec": { "action": "send", "channel": { "$ref": "#/channels/exec" }, "x-mode": "virtual", "x-optional": true },
                "serveTools": { "action": "receive", "channel": { "$ref": "#/channels/tools" }, "x-mode": "request" }
            }
        }),
    );

    let tmp = tempfile::tempdir().unwrap();
    let (_orch, loader) = new_harness(tmp.path());
    let preview = loader
        .inspect_remote(&format!("{id}:v0.1.0"))
        .await
        .expect("inspect_remote");

    assert_eq!(preview.permissions, vec![VIRTUAL_HOST_FS.to_string()]);
    assert_eq!(
        preview.provides_channels,
        vec!["acme/tools/exec".to_string()]
    );
    assert_eq!(preview.defines.len(), 1);
}
