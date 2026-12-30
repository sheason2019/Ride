//! Host-owned application authentication tokens (`<ride_home>/secret` and
//! derived remote tokens `rc1_...`) used for Central Bearer authentication
//! and MQ backend credentials.
//!
//! Transport encryption (TLS) is terminated at the gateway / tunnel layer
//! rather than by self-signed central certificates.

use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use base64::engine::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use sha2::{Digest, Sha256};

use crate::foundation::KernelError;
use crate::host::RidePaths;

pub const TOKEN_PREFIX: &str = "rc1_";
const CRED_CONTEXT: &[u8] = b"ride-cred-v1|";

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("secret file corrupt: {0}")]
    SecretFile(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("secret: {0}")]
    Secret(String),
}

type AdmitHook = Arc<dyn Fn(&AuthGate) -> Result<(), CredentialError> + Send + Sync>;

fn format_token(bytes: &[u8; 32]) -> String {
    format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn parse_token_bytes(token: &str) -> Result<[u8; 32], CredentialError> {
    let encoded = token
        .trim()
        .strip_prefix(TOKEN_PREFIX)
        .ok_or_else(|| CredentialError::Secret("invalid session token format".into()))?;
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|err| CredentialError::Secret(format!("invalid session token: {err}")))?;
    bytes
        .try_into()
        .map_err(|_| CredentialError::Secret("invalid session token length".into()))
}

pub(crate) fn sha256_tagged(context: &[u8], data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(context);
    hasher.update(data);
    hasher.finalize().into()
}

pub fn derive_remote_token(secret: &str) -> Result<String, CredentialError> {
    if secret.is_empty() {
        return Err(CredentialError::Secret("secret is empty".into()));
    }
    let digest = sha256_tagged(CRED_CONTEXT, secret.as_bytes());
    Ok(format_token(&digest))
}

pub(crate) fn write_private_file(path: &Path, contents: &[u8]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn read_or_create_home_token(path: &Path) -> Result<String, CredentialError> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                parse_token_bytes(trimmed)
                    .map_err(|err| CredentialError::SecretFile(err.to_string()))?;
                return Ok(trimmed.to_string());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let token = format_token(&bytes);
    write_private_file(path, token.as_bytes())?;
    Ok(token)
}

impl std::fmt::Debug for AuthGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthGate(<redacted>)")
    }
}

pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// The central's application-authentication authority (unified HTTP Bearer
/// token verification and backend credential sync).
#[derive(Clone)]
pub struct AuthGate {
    paths: RidePaths,
    home_token: Arc<str>,
    remote_token: Arc<RwLock<Option<Arc<str>>>>,
    admit_hooks: Arc<Mutex<Vec<AdmitHook>>>,
}

impl AuthGate {
    pub fn open(paths: &RidePaths) -> Result<Self, CredentialError> {
        let home_token = read_or_create_home_token(&paths.auth_secret())?;
        Ok(Self {
            paths: paths.clone(),
            home_token: Arc::from(home_token),
            remote_token: Arc::default(),
            admit_hooks: Arc::default(),
        })
    }

    pub fn paths(&self) -> &RidePaths {
        &self.paths
    }

    pub fn home_token(&self) -> &str {
        &self.home_token
    }

    pub fn remote_token(&self) -> Option<Arc<str>> {
        self.remote_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Registers a backend synchronization hook invoked immediately and on every
    /// subsequent [`Self::admit`] update (used by MQ backends that persist an
    /// auxiliary credential dictionary).
    pub fn register_admit_hook(
        &self,
        hook: impl Fn(&AuthGate) -> Result<(), CredentialError> + Send + Sync + 'static,
    ) -> Result<(), CredentialError> {
        let hook: AdmitHook = Arc::new(hook);
        hook(self)?;
        self.admit_hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(hook);
        Ok(())
    }

    pub fn verify_bearer(&self, token: &str) -> bool {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return false;
        }
        if ct_eq(trimmed.as_bytes(), self.home_token.as_bytes()) {
            return true;
        }
        self.remote_token()
            .as_deref()
            .is_some_and(|rt| ct_eq(trimmed.as_bytes(), rt.as_bytes()))
    }

    pub fn admit(&self, secret: Option<String>) -> Result<(), CredentialError> {
        let next = match secret {
            Some(s) if !s.is_empty() => Some(Arc::<str>::from(derive_remote_token(&s)?)),
            Some(_) => return Err(CredentialError::Secret("remote_secret is empty".into())),
            None => None,
        };
        *self.remote_token.write().unwrap_or_else(|e| e.into_inner()) = next;
        let hooks = self
            .admit_hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for hook in hooks {
            hook(self)?;
        }
        Ok(())
    }
}

/// The credential a peer or CLI client presents when connecting to Central
/// (`/mq` WebSocket and `/blobs/*` downloads).
#[derive(Clone)]
pub enum PeerCredential {
    /// Local home secret (`<ride_home>/secret`).
    Home(RidePaths),
    /// A derived remote token (`rc1_...`) issued by `login(url, remote_secret)`.
    Token(Arc<str>),
}

impl std::fmt::Debug for PeerCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Home(_) => f.write_str("PeerCredential::Home(<redacted>)"),
            Self::Token(_) => f.write_str("PeerCredential::Token(<redacted>)"),
        }
    }
}

impl PeerCredential {
    pub fn key(paths: &RidePaths) -> Result<Self, CredentialError> {
        let _ = read_or_create_home_token(&paths.auth_secret())?;
        Ok(Self::Home(paths.clone()))
    }

    pub fn is_home(&self) -> bool {
        matches!(self, Self::Home(_))
    }

    pub fn bearer_token(&self) -> Result<String, KernelError> {
        match self {
            Self::Home(paths) => read_or_create_home_token(&paths.auth_secret())
                .map_err(|err| KernelError::Unauthorized(err.to_string())),
            Self::Token(raw) => {
                let _ = parse_token_bytes(raw)
                    .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
                Ok(raw.trim().to_string())
            }
        }
    }
}

pub use super::auth_store::{
    CentralEntry, CentralPrefsSnapshot, forget_central, list_centrals, load_central_prefs,
    peer_connect_id, remember_central, remember_token, set_current_central, stored_token,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_token_is_deterministic_and_rejects_invalid_inputs() {
        assert!(derive_remote_token("").is_err());
        let t1 = derive_remote_token("s3cr3t").unwrap();
        let t2 = derive_remote_token("s3cr3t").unwrap();
        let other = derive_remote_token("different").unwrap();
        assert_eq!(t1, t2);
        assert_ne!(t1, other);
        assert!(t1.starts_with(TOKEN_PREFIX));
        assert!(
            PeerCredential::Token("bad-token".into())
                .bearer_token()
                .unwrap_err()
                .is_unauthorized()
        );
    }

    #[test]
    fn auth_gate_verifies_home_and_remote_tokens_and_invokes_admit_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        let gate = AuthGate::open(&paths).unwrap();
        assert!(gate.verify_bearer(gate.home_token()));
        assert!(!gate.verify_bearer("bad-token"));

        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        gate.register_admit_hook(move |_| {
            calls_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        gate.admit(Some("secret-pass".into())).unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        let remote = derive_remote_token("secret-pass").unwrap();
        assert!(gate.verify_bearer(&remote));
        assert_eq!(gate.remote_token().as_deref(), Some(remote.as_str()));
    }
}
