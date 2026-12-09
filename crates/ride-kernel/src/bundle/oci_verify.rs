//! Ed25519 signature & OCI Referrers (including GHCR `sha256-<hex>` Tag Fallback)
//! verification for remote OCI bundles.

use base64::Engine as _;
use ed25519_dalek::{Signature, VerifyingKey};
use oci_client::manifest::{OciDescriptor, OciImageManifest};
use oci_client::secrets::RegistryAuth;
use oci_client::{Client, Reference};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::oci_contract::{
    MAX_CONFIG_BYTES, OCI_MANIFEST_MEDIA_TYPE, RIDE_SIGNATURE_MEDIA_TYPE, parse_sha256_digest,
};
use super::sha256_hex;
use crate::host::RidePaths;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustedBundleKey {
    #[serde(default)]
    pub id: String,
    pub public_key: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BundleTrustPolicy {
    pub require_signed_bundles: bool,
    pub trusted_bundle_keys: Vec<TrustedBundleKey>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RideBundleSignature {
    pub subject_digest: String,
    #[serde(default)]
    pub key_id: String,
    pub signature: String,
}

pub fn load_trust_policy(paths: &RidePaths) -> Result<BundleTrustPolicy, String> {
    let mut policy = BundleTrustPolicy::default();
    let path = paths.config();
    match std::fs::read_to_string(&path) {
        Ok(raw) => {
            let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            let val: Value = serde_json::from_str(stripped)
                .map_err(|err| format!("invalid {}: {err}", path.display()))?;
            if let Some(obj) = val.as_object() {
                if let Some(req) = obj.get("require_signed_bundles").and_then(Value::as_bool) {
                    policy.require_signed_bundles = req;
                }
                if let Some(keys_val) = obj.get("trusted_bundle_keys") {
                    policy.trusted_bundle_keys = serde_json::from_value(keys_val.clone())
                        .map_err(|err| format!("invalid trusted_bundle_keys: {err}"))?;
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("{}: {err}", path.display())),
    }
    Ok(policy)
}

/// Verify OCI Referrer Ed25519 signature for `manifest_digest` (64-hex).
/// Uses `oci_client::Client::pull_referrers` which transparently handles
/// `/v2/<repo>/referrers/<digest>` 404 -> `sha256-<hex>` Tag Fallback.
pub async fn verify_remote_signature(
    client: &Client,
    target_ref: &Reference,
    auth: &RegistryAuth,
    manifest_digest_hex: &str,
    policy: &BundleTrustPolicy,
) -> Result<bool, String> {
    if policy.trusted_bundle_keys.is_empty() {
        if policy.require_signed_bundles {
            return Err(
                "require_signed_bundles is enabled but no trusted_bundle_keys are configured"
                    .into(),
            );
        }
        return Ok(false);
    }

    let subject_digest = format!("sha256:{manifest_digest_hex}");
    let subject_ref = target_ref.clone_with_digest(subject_digest.clone());
    // Ensure auth is stored for pull_referrers (pull_manifest already does this,
    // but calling pull_referrers directly relies on stored token).
    let index = match client
        .pull_referrers(&subject_ref, Some(RIDE_SIGNATURE_MEDIA_TYPE))
        .await
    {
        Ok(index) => index,
        Err(err) => {
            if policy.require_signed_bundles {
                return Err(format!(
                    "failed to fetch OCI referrers for {subject_digest}: {err}"
                ));
            }
            eprintln!(
                "warning: OCI referrers lookup failed for {subject_digest} (require_signed_bundles=false, continuing): {err}"
            );
            return Ok(false);
        }
    };

    for desc in &index.manifests {
        let is_sig = desc.artifact_type.as_deref() == Some(RIDE_SIGNATURE_MEDIA_TYPE)
            || desc.media_type == RIDE_SIGNATURE_MEDIA_TYPE;
        if !is_sig {
            continue;
        }
        let ref_manifest_ref = target_ref.clone_with_digest(desc.digest.clone());
        let Ok((manifest_bytes, _)) = client
            .pull_manifest_raw(&ref_manifest_ref, auth, &[OCI_MANIFEST_MEDIA_TYPE])
            .await
        else {
            continue;
        };
        let Ok(oci_manifest) = serde_json::from_slice::<OciImageManifest>(&manifest_bytes) else {
            continue;
        };
        if let Some(subj) = &oci_manifest.subject
            && subj.digest != subject_digest
        {
            continue;
        }
        let Some(sig_desc) = oci_manifest
            .layers
            .iter()
            .find(|l| l.media_type == RIDE_SIGNATURE_MEDIA_TYPE)
            .or_else(|| {
                (oci_manifest.config.media_type == RIDE_SIGNATURE_MEDIA_TYPE)
                    .then_some(&oci_manifest.config)
            })
        else {
            continue;
        };
        if let Ok(true) =
            pull_and_verify_sig_blob(client, target_ref, sig_desc, &subject_digest, policy).await
        {
            return Ok(true);
        }
    }

    if policy.require_signed_bundles {
        return Err(format!(
            "bundle `{subject_digest}` has no valid signature from a trusted key"
        ));
    }
    Ok(false)
}

async fn pull_and_verify_sig_blob(
    client: &Client,
    target_ref: &Reference,
    sig_desc: &OciDescriptor,
    subject_digest: &str,
    policy: &BundleTrustPolicy,
) -> Result<bool, String> {
    if sig_desc.size <= 0 || sig_desc.size as usize > MAX_CONFIG_BYTES {
        return Ok(false);
    }
    let Ok(expected_hex) = parse_sha256_digest(&sig_desc.digest) else {
        return Ok(false);
    };
    let mut buf = Vec::with_capacity(sig_desc.size as usize);
    if client
        .pull_blob(target_ref, sig_desc, &mut buf)
        .await
        .is_err()
    {
        return Ok(false);
    }
    if buf.len() != sig_desc.size as usize || sha256_hex(&buf) != expected_hex {
        return Ok(false);
    }
    let Ok(sig_payload) = serde_json::from_slice::<RideBundleSignature>(&buf) else {
        return Ok(false);
    };
    Ok(verify_signature_payload(
        &sig_payload,
        subject_digest,
        &policy.trusted_bundle_keys,
    ))
}

pub fn verify_signature_payload(
    sig_payload: &RideBundleSignature,
    expected_subject_digest: &str,
    keys: &[TrustedBundleKey],
) -> bool {
    if sig_payload.subject_digest != expected_subject_digest {
        return false;
    }
    let Some(sig_bytes) = decode_fixed::<64>(&sig_payload.signature) else {
        return false;
    };
    let sig = Signature::from_bytes(&sig_bytes);
    for key in keys {
        if !key.id.is_empty() && !sig_payload.key_id.is_empty() && key.id != sig_payload.key_id {
            continue;
        }
        let Some(pk_bytes) = decode_fixed::<32>(&key.public_key) else {
            continue;
        };
        let Ok(verifying) = VerifyingKey::from_bytes(&pk_bytes) else {
            continue;
        };
        if verifying
            .verify_strict(expected_subject_digest.as_bytes(), &sig)
            .is_ok()
        {
            return true;
        }
    }
    false
}

fn decode_fixed<const N: usize>(raw: &str) -> Option<[u8; N]> {
    let trimmed = raw
        .trim()
        .strip_prefix("ed25519:")
        .unwrap_or_else(|| raw.trim());
    if trimmed.len() == N * 2 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = [0u8; N];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&trimmed[i * 2..i * 2 + 2], 16).ok()?;
        }
        return Some(out);
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .ok()?;
    decoded.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer as _, SigningKey};

    #[test]
    fn signature_payload_verifies_and_rejects_forgery() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk_b64 =
            base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().as_bytes());
        let subject = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let sig = sk.sign(subject.as_bytes());
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.to_bytes());

        let keys = vec![TrustedBundleKey {
            id: "release-key".into(),
            public_key: pk_b64,
        }];
        let payload = RideBundleSignature {
            subject_digest: subject.into(),
            key_id: "release-key".into(),
            signature: sig_b64,
        };
        assert!(verify_signature_payload(&payload, subject, &keys));
        assert!(!verify_signature_payload(
            &payload,
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            &keys
        ));
        let mut forged = payload;
        forged.signature = base64::engine::general_purpose::STANDARD.encode([0u8; 64]);
        assert!(!verify_signature_payload(&forged, subject, &keys));
    }

    #[tokio::test]
    async fn optional_signing_degrades_gracefully_when_referrers_unavailable() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = Client::new(oci_client::client::ClientConfig {
            protocol: oci_client::client::ClientProtocol::HttpsExcept(vec![
                "127.0.0.1:1".to_string(),
            ]),
            ..Default::default()
        });
        let target_ref: Reference = "127.0.0.1:1/org/demo:0.1.0".parse().unwrap();
        let digest = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let key = TrustedBundleKey {
            id: "test-key".into(),
            public_key: base64::engine::general_purpose::STANDARD.encode([1u8; 32]),
        };

        let optional_policy = BundleTrustPolicy {
            require_signed_bundles: false,
            trusted_bundle_keys: vec![key.clone()],
        };
        assert!(
            !verify_remote_signature(
                &client,
                &target_ref,
                &RegistryAuth::Anonymous,
                digest,
                &optional_policy,
            )
            .await
            .expect("optional policy should degrade to Ok(false)")
        );

        let strict_policy = BundleTrustPolicy {
            require_signed_bundles: true,
            trusted_bundle_keys: vec![key],
        };
        assert!(
            verify_remote_signature(
                &client,
                &target_ref,
                &RegistryAuth::Anonymous,
                digest,
                &strict_policy,
            )
            .await
            .is_err()
        );
    }
}
