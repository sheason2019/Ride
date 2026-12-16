//! Phase 4 E2E gate: headless Axum Mock OCI Registry v2 + separate CDN server.
//! Covers 401 Bearer handshake, 307 CDN redirect without auth leakage, 429 retry,
//! incremental CAS layer delta, HEAD-only up-to-date upgrade, `@sha256:` pinning,
//! protocol mismatch preflight, mirror prefix rewriting, tamper rejection,
//! Referrers 404 -> `sha256-<hex>` Tag Fallback + Ed25519 verification,
//! offline CAS rollback, and `gc_blobs`.

mod server;

use std::sync::atomic::Ordering;

use base64::Engine as _;
use ed25519_dalek::SigningKey;
use ride_kernel::DangerousPermission;
use ride_kernel::bundle::BundleSource;
use serde_json::json;

use server::{attach_signature_tag_fallback, new_harness, publish_module, start_mock_servers};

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
    let approve = vec![DangerousPermission::HostFs];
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

    // 3. Up-to-date upgrade: HEAD only, zero manifest/blob GETs.
    let gets_before = state.manifest_get_hits.load(Ordering::SeqCst);
    let heads_before = state.manifest_head_hits.load(Ordering::SeqCst);
    let up_to_date = loader
        .upgrade(&orch.bus(), &canonical_id, &[])
        .await
        .expect("upgrade when unchanged");
    assert!(up_to_date.warnings.iter().any(|w| w.contains("up to date")));
    assert_eq!(
        state.manifest_head_hits.load(Ordering::SeqCst),
        heads_before + 1
    );
    assert_eq!(state.manifest_get_hits.load(Ordering::SeqCst), gets_before);

    // 4. Incremental upgrade v0.1.1 (wasm unchanged, UI layer changed -> 0 new wasm CDN GETs!).
    let rev2 = publish_module(
        &state,
        "org/hello-oci",
        &canonical_id,
        &default_tag,
        "0.1.1",
        ride_kernel::wasm::PROTOCOL_VERSION,
        b"export function mount() { console.log('v2'); return () => {}; }",
    );
    assert_eq!(rev1.wasm_digest, rev2.wasm_digest);
    assert_ne!(rev1.assets_digest, rev2.assets_digest);
    let report2 = loader
        .upgrade(&orch.bus(), &canonical_id, &[])
        .await
        .expect("upgrade v0.1.1");
    assert_eq!(report2.version, "0.1.1");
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
async fn mock_oci_mirror_pinning_origin_binding_protocol_tamper_and_signature_fallback() {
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
    let signing_key = SigningKey::from_bytes(&[9u8; 32]);
    let untrusted_key = SigningKey::from_bytes(&[1u8; 32]);
    let pk_b64 =
        base64::engine::general_purpose::STANDARD.encode(signing_key.verifying_key().as_bytes());
    std::fs::write(
        tmp.path().join("config.json"),
        serde_json::to_vec_pretty(&json!({
            "oci_mirrors": { "ghcr.io": format!("http://{reg_addr}/mirror") },
            "require_signed_bundles": true,
            "trusted_bundle_keys": [{ "id": "ci-key", "public_key": pk_b64 }]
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

    // Unsigned or untrusted-key signature rejected when require_signed_bundles = true.
    attach_signature_tag_fallback(
        &state,
        "mirror/acme/std",
        &rev.manifest_digest,
        &untrusted_key,
        "ci-key",
    );
    let approve = vec![DangerousPermission::HostFs];
    let err_forged = loader
        .install_remote(&orch.bus(), "acme/std@v0.1.0", &approve)
        .await
        .unwrap_err();
    assert!(err_forged.contains("no valid signature"), "{err_forged}");

    // Attach valid Ed25519 signature via sha256-<hex> Tag Fallback (referrers endpoint returns 404).
    attach_signature_tag_fallback(
        &state,
        "mirror/acme/std",
        &rev.manifest_digest,
        &signing_key,
        "ci-key",
    );
    let preview = loader
        .inspect_remote("acme/std@v0.1.0")
        .await
        .expect("signed preview via mirror + tag fallback");
    assert!(preview.signed);
    assert_eq!(preview.id, "ghcr.io/acme/std");

    // Origin Binding rejects spoofed `id` even with valid signature.
    attach_signature_tag_fallback(
        &state,
        "mirror/acme/spoofed",
        &_spoofed.manifest_digest,
        &signing_key,
        "ci-key",
    );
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

    // Pinned @sha256: install succeeds and upgrade respects digest pin.
    let pinned_spec = format!("acme/std@{}", rev.manifest_digest);
    let installed = loader
        .install_remote(&orch.bus(), &pinned_spec, &approve)
        .await
        .expect("signed pinned install succeeds");
    assert!(installed.enabled);
    assert!(matches!(
        loader.list().unwrap().first().unwrap().source,
        BundleSource::Oci { .. }
    ));

    let pinned_upgrade = loader
        .upgrade(&orch.bus(), "ghcr.io/acme/std", &[])
        .await
        .expect("pinned upgrade notice");
    assert!(
        pinned_upgrade
            .warnings
            .iter()
            .any(|w| w.contains("pinned to immutable digest")),
        "{pinned_upgrade:?}"
    );
}
