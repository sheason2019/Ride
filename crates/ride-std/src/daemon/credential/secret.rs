//! The secret a client elsewhere proves it knows, to be issued an access
//! token. It never crosses the network: both sides stretch it into a key with
//! Argon2id over the daemon's salt, and the client answers a nonce with that
//! key's HMAC of it.

use super::CredentialError;
use argon2::{Algorithm, Argon2, Params, Version};
use base64::engine::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use hmac::{Hmac, Mac};
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// What every proof is the HMAC of, before the nonce.
const PROOF_CONTEXT: &str = "ride-auth-v1|";

/// How a secret is stretched into the key: the salt, and Argon2id's costs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stretch {
    pub salt: String,
    pub memory_kib: u32,
    pub iterations: u32,
    pub lanes: u32,
}

impl Stretch {
    /// A fresh salt, at Argon2's default costs.
    fn fresh() -> Self {
        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        Self {
            salt: B64.encode(salt),
            memory_kib: Params::DEFAULT_M_COST,
            iterations: Params::DEFAULT_T_COST,
            lanes: Params::DEFAULT_P_COST,
        }
    }

    /// `secret` stretched into the key. Slow on purpose: run it off the
    /// async workers.
    pub fn key(&self, secret: &str) -> Result<[u8; 32], CredentialError> {
        let salt = B64.decode(&self.salt)?;
        let params = Params::new(self.memory_kib, self.iterations, self.lanes, Some(32))
            .map_err(|e| CredentialError::Secret(e.to_string()))?;
        let mut key = [0u8; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(secret.as_bytes(), &salt, &mut key)
            .map_err(|e| CredentialError::Secret(e.to_string()))?;
        Ok(key)
    }
}

/// The answer to `nonce` from whoever holds `key`.
pub fn proof(key: &[u8; 32], nonce: &str) -> String {
    B64.encode(mac(key, nonce).finalize().into_bytes())
}

/// Whether `proof` answers `nonce` for `key`, compared in constant time.
pub(super) fn proves(key: &[u8; 32], nonce: &str, proof: &str) -> bool {
    B64.decode(proof)
        .is_ok_and(|given| mac(key, nonce).verify_slice(&given).is_ok())
}

fn mac(key: &[u8; 32], nonce: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(PROOF_CONTEXT.as_bytes());
    mac.update(nonce.as_bytes());
    mac
}

/// What the daemon holds of the secret while it serves: how it stretched it,
/// and the key.
pub(super) struct Kept {
    pub stretch: Stretch,
    pub key: [u8; 32],
}

impl Kept {
    /// `secret` stretched over a fresh salt. Slow on purpose: run it off the
    /// async workers.
    pub fn of(secret: &str) -> Result<Self, CredentialError> {
        let stretch = Stretch::fresh();
        let key = stretch.key(secret)?;
        Ok(Self { stretch, key })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proof_holds_for_its_nonce_and_key_alone() {
        let stretch = Stretch::fresh();
        let key = stretch.key("correct horse battery").unwrap();
        let answer = proof(&key, "n1");
        assert!(proves(&key, "n1", &answer));
        assert!(!proves(&key, "n2", &answer));
        let other = stretch.key("wrong horse battery").unwrap();
        assert!(!proves(&other, "n1", &answer));
        assert!(!proves(&key, "n1", "not base64!"));
    }

    #[test]
    fn the_kept_key_is_the_secret_stretched_over_the_kept_salt() {
        let kept = Kept::of("correct horse battery").unwrap();
        assert_eq!(kept.key, kept.stretch.key("correct horse battery").unwrap());
        assert_ne!(
            kept.stretch,
            Kept::of("correct horse battery").unwrap().stretch
        );
    }
}
