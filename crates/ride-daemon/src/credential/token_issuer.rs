//! Access tokens (EdDSA-signed JWTs) for this daemon. The signing key lives
//! in the daemon's home: the daemon verifies with it, and whoever holds the
//! home signs with it.

use super::CredentialError;
use base64::engine::Engine;
use ed25519_dalek::SigningKey;
use ed25519_dalek::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Validation};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// How long a token a client signs for itself lives.
pub const ACCESS_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Serialize, Deserialize)]
struct AccessClaims {
    iat: u64,
    exp: u64,
    jti: String,
}

pub struct TokenIssuer {
    encoding: EncodingKey,
    decoding: DecodingKey,
}

impl TokenIssuer {
    /// An issuer over the signing key at `path` — or, on first boot, one
    /// generated and written there (`0o600`). Construction acquires the
    /// resource: a usable key pair, on disk.
    pub fn new(path: &Path) -> Result<Self, CredentialError> {
        let b64 = base64::engine::general_purpose::STANDARD;
        let der = match std::fs::read_to_string(path) {
            Ok(raw) if !raw.trim().is_empty() => b64.decode(raw.trim())?,
            _ => {
                let sk = SigningKey::generate(&mut OsRng);
                let der = sk.to_pkcs8_der()?.as_bytes().to_vec();
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(path, b64.encode(&der))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
                }
                der
            }
        };
        Self::from_der(&der)
    }

    /// An issuer over the signing key at `path`, which must be there.
    pub fn load(path: &Path) -> Result<Self, CredentialError> {
        let raw = std::fs::read_to_string(path)?;
        let der = base64::engine::general_purpose::STANDARD.decode(raw.trim())?;
        Self::from_der(&der)
    }

    fn from_der(der: &[u8]) -> Result<Self, CredentialError> {
        // Round-trip through dalek so a corrupt key fails here, not at
        // issue time — and derive the verifying half: the decoding key
        // wants the RAW public key bytes, never the private document.
        let signing = SigningKey::from_pkcs8_der(der)?;
        let public = signing.verifying_key().as_bytes().to_vec();
        Ok(Self {
            encoding: EncodingKey::from_ed_der(der),
            decoding: DecodingKey::from_ed_der(&public),
        })
    }

    /// A fresh access token, good for `ttl`.
    pub fn issue_access(&self, ttl: Duration) -> Result<String, CredentialError> {
        let now = now_secs();
        let claims = AccessClaims {
            iat: now,
            exp: now.saturating_add(ttl.as_secs()),
            jti: uuid::Uuid::new_v4().to_string(),
        };
        Ok(jsonwebtoken::encode(
            &jsonwebtoken::Header::new(Algorithm::EdDSA),
            &claims,
            &self.encoding,
        )?)
    }

    /// Verify a token: signed with this key, and not expired.
    pub fn verify_access(&self, token: &str) -> Result<(), CredentialError> {
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.leeway = 5;
        jsonwebtoken::decode::<AccessClaims>(token, &self.decoding, &validation)?;
        Ok(())
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
