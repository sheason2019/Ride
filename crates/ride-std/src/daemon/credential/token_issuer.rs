//! Access tokens (EdDSA-signed JWTs) for this daemon, implemented directly
//! over `ed25519-dalek` so `TokenIssuer` compiles identically in Wasm and on
//! native hosts without C crypto dependencies.

use super::CredentialError;
use base64::engine::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ed25519_dalek::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

pub const ACCESS_TTL: Duration = Duration::from_secs(15 * 60);

const JWT_HEADER_B64: &str = "eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCJ9";

#[derive(Serialize, Deserialize)]
struct JwtHeader {
    alg: String,
}

#[derive(Serialize, Deserialize)]
struct AccessClaims {
    iat: u64,
    exp: u64,
    jti: String,
}

pub struct TokenIssuer {
    signing: SigningKey,
    verifying: VerifyingKey,
}

impl TokenIssuer {
    pub fn new(path: &Path) -> Result<Self, CredentialError> {
        let der = match std::fs::read_to_string(path) {
            Ok(raw) if !raw.trim().is_empty() => STANDARD.decode(raw.trim())?,
            _ => {
                let sk = SigningKey::generate(&mut OsRng);
                let der = sk.to_pkcs8_der()?.as_bytes().to_vec();
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(path, STANDARD.encode(&der))?;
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

    pub fn load(path: &Path) -> Result<Self, CredentialError> {
        let raw = std::fs::read_to_string(path)?;
        let der = STANDARD.decode(raw.trim())?;
        Self::from_der(&der)
    }

    fn from_der(der: &[u8]) -> Result<Self, CredentialError> {
        let signing = SigningKey::from_pkcs8_der(der)?;
        let verifying = signing.verifying_key();
        Ok(Self { signing, verifying })
    }

    pub fn issue_access(&self, ttl: Duration) -> Result<String, CredentialError> {
        let now = now_secs();
        let claims = AccessClaims {
            iat: now,
            exp: now.saturating_add(ttl.as_secs()),
            jti: uuid::Uuid::new_v4().to_string(),
        };
        let payload_json =
            serde_json::to_vec(&claims).map_err(|e| CredentialError::Token(e.to_string()))?;
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload_json);
        let signing_input = format!("{JWT_HEADER_B64}.{payload_b64}");
        let sig = self.signing.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        Ok(format!("{signing_input}.{sig_b64}"))
    }

    pub fn verify_access(&self, token: &str) -> Result<(), CredentialError> {
        let mut parts = token.split('.');
        let (Some(header_b64), Some(payload_b64), Some(sig_b64), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(CredentialError::Token("malformed JWT".into()));
        };
        let header_bytes = URL_SAFE_NO_PAD
            .decode(header_b64)
            .map_err(|e| CredentialError::Token(e.to_string()))?;
        let header: JwtHeader = serde_json::from_slice(&header_bytes)
            .map_err(|e| CredentialError::Token(e.to_string()))?;
        if header.alg != "EdDSA" {
            return Err(CredentialError::Token("unexpected JWT algorithm".into()));
        }
        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|e| CredentialError::Token(e.to_string()))?;
        let sig =
            Signature::from_slice(&sig_bytes).map_err(|e| CredentialError::Token(e.to_string()))?;
        let signing_input = format!("{header_b64}.{payload_b64}");
        self.verifying
            .verify(signing_input.as_bytes(), &sig)
            .map_err(|e| CredentialError::Token(e.to_string()))?;
        let claims_bytes = URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|e| CredentialError::Token(e.to_string()))?;
        let claims: AccessClaims = serde_json::from_slice(&claims_bytes)
            .map_err(|e| CredentialError::Token(e.to_string()))?;
        if now_secs() > claims.exp.saturating_add(5) {
            return Err(CredentialError::Token("token expired".into()));
        }
        Ok(())
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
