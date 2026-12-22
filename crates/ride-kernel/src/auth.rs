//! Native Zenoh TLS 1.3 + `auth_usrpwd` credentials owned by the host.
//!
//! Each home keeps a private 32-byte random token in `<ride_home>/secret`.
//! Remote access derives a deterministic token (`rc1_...`) from `remote_secret`
//! so both daemon and remote client agree on the root CA certificate and
//! `auth_usrpwd` password without copying PEM files out-of-band.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use base64::engine::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ed25519_dalek::SigningKey;
use ed25519_dalek::pkcs8::EncodePrivateKey;
use rand::Rng;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DistinguishedName, DnType, IsCa, KeyPair,
    PKCS_ED25519, SerialNumber, date_time_ymd,
};
use rustls::pki_types::PrivatePkcs8KeyDer;
use sha2::{Digest, Sha256};

use crate::foundation::KernelError;
use crate::host::RidePaths;

pub const TOKEN_PREFIX: &str = "rc1_";
const CRED_CONTEXT: &[u8] = b"ride-cred-v1|";
const USRPWD_CONTEXT: &[u8] = b"ride-usrpwd-v1|";
const CA_CONTEXT: &[u8] = b"ride-tls-ca-v1|";

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("secret file corrupt: {0}")]
    SecretFile(String),

    #[error("signing key: {0}")]
    Key(#[from] ed25519_dalek::pkcs8::Error),

    #[error("tls certificate: {0}")]
    Cert(#[from] rcgen::Error),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("secret: {0}")]
    Secret(String),
}

#[derive(Clone)]
pub struct RouterTlsAuth {
    pub listen_cert_b64: String,
    pub listen_key_b64: String,
    pub root_ca_b64: String,
    pub dict_path: PathBuf,
}

#[derive(Clone)]
pub struct ClientTlsAuth {
    pub root_ca_b64: String,
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for ClientTlsAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientTlsAuth")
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

pub fn deterministic_ca_issuer(
    token: &str,
) -> Result<CertifiedIssuer<'static, KeyPair>, CredentialError> {
    let raw = parse_token_bytes(token)?;
    let ca_seed = sha256_tagged(CA_CONTEXT, &raw);
    let der = SigningKey::from_bytes(&ca_seed).to_pkcs8_der()?;
    let ca_kp = KeyPair::from_pkcs8_der_and_sign_algo(
        &PrivatePkcs8KeyDer::from(der.as_bytes()),
        &PKCS_ED25519,
    )?;
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "Ride Zenoh Root CA");
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.not_before = date_time_ymd(2024, 1, 1);
    params.not_after = date_time_ymd(2124, 1, 1);
    params.serial_number = Some(SerialNumber::from_slice(&ca_seed[..16]));
    Ok(CertifiedIssuer::self_signed(params, ca_kp)?)
}

fn generate_server_cert(
    ca: &CertifiedIssuer<'static, KeyPair>,
) -> Result<(String, String), CredentialError> {
    let sans = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
        "ride.internal".to_string(),
    ];
    let mut params = CertificateParams::new(sans)?;
    params.not_before = date_time_ymd(2024, 1, 1);
    params.not_after = date_time_ymd(2124, 1, 1);
    let leaf_kp = KeyPair::generate_for(&PKCS_ED25519)?;
    let cert = params.signed_by(&leaf_kp, ca)?;
    Ok((cert.pem(), leaf_kp.serialize_pem()))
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

fn read_config_remote_secret(paths: &RidePaths) -> Option<String> {
    let raw = std::fs::read_to_string(paths.config()).ok()?;
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let val: serde_json::Value = serde_json::from_str(stripped).ok()?;
    val.as_object()?
        .get("remote_secret")?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

impl std::fmt::Debug for AuthGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthGate(<redacted>)")
    }
}

/// The daemon's transport-boundary TLS + `auth_usrpwd` authority.
#[derive(Clone)]
pub struct AuthGate {
    paths: RidePaths,
    home_token: Arc<str>,
    remote_token: Arc<RwLock<Option<Arc<str>>>>,
}

impl AuthGate {
    pub fn open(paths: &RidePaths) -> Result<Self, CredentialError> {
        let home_token = read_or_create_home_token(&paths.auth_secret())?;
        Ok(Self {
            paths: paths.clone(),
            home_token: Arc::from(home_token),
            remote_token: Arc::default(),
        })
    }

    pub fn home_token(&self) -> &str {
        &self.home_token
    }

    pub fn admit(&self, secret: Option<String>) -> Result<(), CredentialError> {
        let next = match secret {
            Some(s) if !s.is_empty() => Some(Arc::<str>::from(derive_remote_token(&s)?)),
            Some(_) => return Err(CredentialError::Secret("remote_secret is empty".into())),
            None => None,
        };
        *self.remote_token.write().unwrap_or_else(|e| e.into_inner()) = next;
        let _ = self.router_tls_auth()?;
        Ok(())
    }

    pub fn router_tls_auth(&self) -> Result<RouterTlsAuth, CredentialError> {
        let remote = self
            .remote_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let ca_token = remote.as_deref().unwrap_or(&self.home_token);
        let ca = deterministic_ca_issuer(ca_token)?;
        let ca_pem = ca.pem();
        let (server_pem, server_key_pem) = generate_server_cert(&ca)?;

        let local_pwd = usrpwd_password_for_token(&self.home_token)?;
        let mut dict = format!("local:{local_pwd}\n");
        if let Some(rt) = remote.as_deref() {
            let remote_pwd = usrpwd_password_for_token(rt)?;
            dict.push_str(&format!("remote:{remote_pwd}\n"));
        }

        let ca_path = self.paths.tls_ca_cert();
        let dict_path = self.paths.tls_usrpwd_dict();
        write_private_file(&ca_path, ca_pem.as_bytes())?;
        write_private_file(&dict_path, dict.as_bytes())?;

        Ok(RouterTlsAuth {
            listen_cert_b64: STANDARD.encode(server_pem.as_bytes()),
            listen_key_b64: STANDARD.encode(server_key_pem.as_bytes()),
            root_ca_b64: STANDARD.encode(ca_pem.as_bytes()),
            dict_path,
        })
    }
}

/// The credential a client dialer presents during Zenoh TLS + `auth_usrpwd` handshake.
#[derive(Clone)]
pub enum ClientCredential {
    /// Local home secret (`<ride_home>/secret` + `<ride_home>/tls/ca.pem`).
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

    pub fn client_tls_auth(&self) -> Result<ClientTlsAuth, KernelError> {
        match self {
            Self::Home(paths) => {
                let home_token = read_or_create_home_token(&paths.auth_secret())
                    .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
                let password = usrpwd_password_for_token(&home_token)
                    .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
                let ca_pem = match std::fs::read_to_string(paths.tls_ca_cert()) {
                    Ok(raw) if !raw.trim().is_empty() => raw,
                    _ => {
                        let ca_token = read_config_remote_secret(paths)
                            .and_then(|s| derive_remote_token(&s).ok())
                            .unwrap_or(home_token);
                        deterministic_ca_issuer(&ca_token)
                            .map_err(|err| KernelError::Unauthorized(err.to_string()))?
                            .pem()
                    }
                };
                Ok(ClientTlsAuth {
                    root_ca_b64: STANDARD.encode(ca_pem.as_bytes()),
                    user: "local".to_string(),
                    password,
                })
            }
            Self::Token(raw) => {
                let password = usrpwd_password_for_token(raw)
                    .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
                let ca_pem = deterministic_ca_issuer(raw)
                    .map_err(|err| KernelError::Unauthorized(err.to_string()))?
                    .pem();
                Ok(ClientTlsAuth {
                    root_ca_b64: STANDARD.encode(ca_pem.as_bytes()),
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
    fn remote_token_and_ca_are_deterministic_and_reject_invalid_inputs() {
        assert!(derive_remote_token("").is_err());
        let t1 = derive_remote_token("s3cr3t").unwrap();
        let t2 = derive_remote_token("s3cr3t").unwrap();
        let other = derive_remote_token("different").unwrap();
        assert_eq!(t1, t2);
        assert_ne!(t1, other);
        assert!(t1.starts_with(TOKEN_PREFIX));

        let ca1 = deterministic_ca_issuer(&t1).unwrap().pem();
        let ca2 = deterministic_ca_issuer(&t2).unwrap().pem();
        let ca_other = deterministic_ca_issuer(&other).unwrap().pem();
        assert_eq!(ca1, ca2);
        assert_ne!(ca1, ca_other);

        assert!(usrpwd_password_for_token("").is_err());
        assert!(usrpwd_password_for_token("bad-token").is_err());
        assert!(
            ClientCredential::Token("bad-token".into())
                .client_tls_auth()
                .unwrap_err()
                .is_unauthorized()
        );
    }

    #[test]
    fn auth_gate_writes_private_secret_ca_and_usrpwd_dict() {
        let dir = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(dir.path());
        let gate = AuthGate::open(&paths).unwrap();
        gate.admit(None).unwrap();
        let dict_local = std::fs::read_to_string(paths.tls_usrpwd_dict()).unwrap();
        assert!(dict_local.contains("local:"));
        assert!(!dict_local.contains("remote:"));

        gate.admit(Some("secret-pass".into())).unwrap();
        let dict_remote = std::fs::read_to_string(paths.tls_usrpwd_dict()).unwrap();
        assert!(dict_remote.contains("local:"));
        assert!(dict_remote.contains("remote:"));
        let ca_on_disk = std::fs::read_to_string(paths.tls_ca_cert()).unwrap();
        let rt = derive_remote_token("secret-pass").unwrap();
        assert_eq!(ca_on_disk, deterministic_ca_issuer(&rt).unwrap().pem());
    }
}
