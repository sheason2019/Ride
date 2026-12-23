//! Native Zenoh `auth_usrpwd` application credentials owned by the host.
//!
//! Each home keeps a private 32-byte random token in `<ride_home>/secret`.
//! Remote access derives a deterministic token (`rc1_...`) from `remote_secret`
//! and derives the Zenoh `auth_usrpwd` password from it. Transport encryption
//! (TLS) is terminated at the gateway / tunnel layer rather than by self-signed
//! daemon certificates.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use base64::engine::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use sha2::{Digest, Sha256};

use crate::foundation::KernelError;
use crate::host::RidePaths;

pub const TOKEN_PREFIX: &str = "rc1_";
const CRED_CONTEXT: &[u8] = b"ride-cred-v1|";
const USRPWD_CONTEXT: &[u8] = b"ride-usrpwd-v1|";

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("secret file corrupt: {0}")]
    SecretFile(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("secret: {0}")]
    Secret(String),
}

#[derive(Clone, Debug)]
pub struct RouterAuth {
    pub dict_path: PathBuf,
}

#[derive(Clone)]
pub struct ClientAuth {
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for ClientAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientAuth")
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .finish()
    }
}

fn format_token(bytes: &[u8; 32]) -> String {
    format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
}

fn parse_token_bytes(token: &str) -> Result<[u8; 32], CredentialError> {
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

fn sha256_tagged(context: &[u8], data: &[u8]) -> [u8; 32] {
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

pub fn usrpwd_password_for_token(token: &str) -> Result<String, CredentialError> {
    let raw = parse_token_bytes(token)?;
    Ok(URL_SAFE_NO_PAD.encode(sha256_tagged(USRPWD_CONTEXT, &raw)))
}

fn write_private_file(path: &Path, contents: &[u8]) -> Result<(), std::io::Error> {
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

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn fresh_asset_ticket() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The daemon's application-authentication authority (Zenoh `auth_usrpwd`,
/// HTTP Bearer token verification for `/blobs/*`, and per-boot opaque ticket
/// for `/mods/<ticket>/<storage_key>/*`).
#[derive(Clone)]
pub struct AuthGate {
    paths: RidePaths,
    home_token: Arc<str>,
    remote_token: Arc<RwLock<Option<Arc<str>>>>,
    asset_ticket: Arc<str>,
}

impl AuthGate {
    pub fn open(paths: &RidePaths) -> Result<Self, CredentialError> {
        let home_token = read_or_create_home_token(&paths.auth_secret())?;
        Ok(Self {
            paths: paths.clone(),
            home_token: Arc::from(home_token),
            remote_token: Arc::default(),
            asset_ticket: Arc::from(fresh_asset_ticket()),
        })
    }

    pub fn home_token(&self) -> &str {
        &self.home_token
    }

    pub fn asset_ticket(&self) -> &str {
        &self.asset_ticket
    }

    pub fn verify_asset_ticket(&self, candidate: &str) -> bool {
        ct_eq(candidate.as_bytes(), self.asset_ticket.as_bytes())
    }

    pub fn verify_bearer(&self, token: &str) -> bool {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return false;
        }
        if ct_eq(trimmed.as_bytes(), self.home_token.as_bytes()) {
            return true;
        }
        let remote = self
            .remote_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        remote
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
        let _ = self.router_auth()?;
        Ok(())
    }

    pub fn router_auth(&self) -> Result<RouterAuth, CredentialError> {
        let remote = self
            .remote_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let local_pwd = usrpwd_password_for_token(&self.home_token)?;
        let mut dict = format!("local:{local_pwd}\n");
        if let Some(rt) = remote.as_deref() {
            let remote_pwd = usrpwd_password_for_token(rt)?;
            dict.push_str(&format!("remote:{remote_pwd}\n"));
        }

        let dict_path = self.paths.auth_usrpwd_dict();
        write_private_file(&dict_path, dict.as_bytes())?;

        Ok(RouterAuth { dict_path })
    }
}

/// The credential a client dialer presents during Zenoh `auth_usrpwd` handshake
/// and authenticated HTTP `/blobs/*` downloads.
#[derive(Clone)]
pub enum ClientCredential {
    /// Local home secret (`<ride_home>/secret`).
    Home(RidePaths),
    /// A derived remote token (`rc1_...`) issued by `login(url, remote_secret)`.
    Token(Arc<str>),
}

impl std::fmt::Debug for ClientCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Home(_) => f.write_str("ClientCredential::Home(<redacted>)"),
            Self::Token(_) => f.write_str("ClientCredential::Token(<redacted>)"),
        }
    }
}

impl ClientCredential {
    pub fn key(paths: &RidePaths) -> Result<Self, CredentialError> {
        let _ = read_or_create_home_token(&paths.auth_secret())?;
        Ok(Self::Home(paths.clone()))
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

    pub fn client_auth(&self) -> Result<ClientAuth, KernelError> {
        match self {
            Self::Home(paths) => {
                let home_token = read_or_create_home_token(&paths.auth_secret())
                    .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
                let password = usrpwd_password_for_token(&home_token)
                    .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
                Ok(ClientAuth {
                    user: "local".to_string(),
                    password,
                })
            }
            Self::Token(raw) => {
                let password = usrpwd_password_for_token(raw)
                    .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
                Ok(ClientAuth {
                    user: "remote".to_string(),
                    password,
                })
            }
        }
    }
}

pub use super::auth_store::{
    DaemonEntry, DaemonPrefsSnapshot, client_connect_id, forget_daemon, list_daemons,
    load_daemon_prefs, remember_daemon, remember_token, set_current_daemon, stored_token,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_token_and_password_are_deterministic_and_reject_invalid_inputs() {
        assert!(derive_remote_token("").is_err());
        let t1 = derive_remote_token("s3cr3t").unwrap();
        let t2 = derive_remote_token("s3cr3t").unwrap();
        let other = derive_remote_token("different").unwrap();
        assert_eq!(t1, t2);
        assert_ne!(t1, other);
        assert!(t1.starts_with(TOKEN_PREFIX));

        let p1 = usrpwd_password_for_token(&t1).unwrap();
        let p2 = usrpwd_password_for_token(&t2).unwrap();
        let p_other = usrpwd_password_for_token(&other).unwrap();
        assert_eq!(p1, p2);
        assert_ne!(p1, p_other);

        assert!(usrpwd_password_for_token("").is_err());
        assert!(usrpwd_password_for_token("bad-token").is_err());
        assert!(
            ClientCredential::Token("bad-token".into())
                .client_auth()
                .unwrap_err()
                .is_unauthorized()
        );
    }

    #[test]
    fn auth_gate_writes_private_secret_and_usrpwd_dict() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        let gate = AuthGate::open(&paths).unwrap();
        gate.admit(None).unwrap();
        let dict_local = std::fs::read_to_string(paths.auth_usrpwd_dict()).unwrap();
        assert!(dict_local.contains("local:"));
        assert!(!dict_local.contains("remote:"));

        gate.admit(Some("secret-pass".into())).unwrap();
        let dict_remote = std::fs::read_to_string(paths.auth_usrpwd_dict()).unwrap();
        assert!(dict_remote.contains("local:"));
        assert!(dict_remote.contains("remote:"));
    }
}
