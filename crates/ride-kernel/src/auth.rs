//! Socket-boundary authentication owned by the native host.
//!
//! The host alone holds `<ride_home>/jwt-key`, the in-memory challenge state
//! for a configured `remote_secret`, and the `gui-daemons` sign-in history.
//! Guest bundles never see a key or a token: the Axum gateway verifies the
//! session cookie before a request reaches the bus, and the client dialer
//! injects one on the way out.

use crate::host::RidePaths;
use argon2::{Algorithm, Argon2, Params, Version};
use base64::engine::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::Utc;
use ed25519_dalek::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hmac::{Hmac, Mac};
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

pub const SESSION_COOKIE: &str = "ride_session";
pub const ACCESS_TTL: Duration = Duration::from_secs(15 * 60);
pub const ISSUED_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

const NONCE_TTL: Duration = Duration::from_secs(60);
const NONCES_HELD: usize = 32;
const FAILURES_ALLOWED: usize = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);
const RENEW_BEFORE: Duration = Duration::from_secs(60);

/// What every proof is the HMAC of, before the nonce.
const PROOF_CONTEXT: &str = "ride-auth-v1|";

const JWT_HEADER_B64: &str = "eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCJ9";

/// Why a credential operation failed.
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("jwt key file corrupt")]
    KeyFile(#[from] base64::DecodeError),

    #[error("signing key: {0}")]
    Key(#[from] ed25519_dalek::pkcs8::Error),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("access token: {0}")]
    Token(String),

    #[error("secret: {0}")]
    Secret(String),
}

/// A host reply that the Axum gateway turns into a response.
pub struct AuthReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl AuthReply {
    fn json<T: Serialize>(status: u16, value: &T) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: serde_json::to_vec(value).unwrap_or_default(),
        }
    }

    fn text(status: u16, text: impl Into<String>) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())],
            body: text.into().into_bytes(),
        }
    }

    fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

/// How a secret is stretched into the key: the salt, and Argon2id's costs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stretch {
    pub salt: String,
    pub memory_kib: u32,
    pub iterations: u32,
    pub lanes: u32,
}

impl Stretch {
    fn fresh() -> Self {
        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        Self {
            salt: STANDARD.encode(salt),
            memory_kib: Params::DEFAULT_M_COST,
            iterations: Params::DEFAULT_T_COST,
            lanes: Params::DEFAULT_P_COST,
        }
    }

    /// `secret` stretched into the key. Slow on purpose.
    pub fn key(&self, secret: &str) -> Result<[u8; 32], CredentialError> {
        let salt = STANDARD.decode(&self.salt)?;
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
    STANDARD.encode(mac(key, nonce).finalize().into_bytes())
}

fn proves(key: &[u8; 32], nonce: &str, proof: &str) -> bool {
    STANDARD
        .decode(proof)
        .is_ok_and(|given| mac(key, nonce).verify_slice(&given).is_ok())
}

fn mac(key: &[u8; 32], nonce: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(PROOF_CONTEXT.as_bytes());
    mac.update(nonce.as_bytes());
    mac
}

/// What the daemon holds of the secret while it serves.
struct Kept {
    stretch: Stretch,
    key: [u8; 32],
}

impl Kept {
    fn of(secret: &str) -> Result<Self, CredentialError> {
        let stretch = Stretch::fresh();
        let key = stretch.key(secret)?;
        Ok(Self { stretch, key })
    }
}

#[derive(Default)]
struct Challenges {
    nonces: Mutex<HashMap<String, Instant>>,
    failures: Mutex<VecDeque<Instant>>,
}

impl Challenges {
    fn ask(&self) -> String {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let nonce = URL_SAFE_NO_PAD.encode(bytes);
        let mut nonces = self.nonces.lock().unwrap_or_else(|e| e.into_inner());
        nonces.retain(|_, asked| asked.elapsed() < NONCE_TTL);
        if nonces.len() >= NONCES_HELD
            && let Some(oldest) = nonces.iter().min_by_key(|(_, asked)| **asked)
        {
            let oldest = oldest.0.clone();
            nonces.remove(&oldest);
        }
        nonces.insert(nonce.clone(), Instant::now());
        nonce
    }

    fn take(&self, nonce: &str) -> bool {
        let mut nonces = self.nonces.lock().unwrap_or_else(|e| e.into_inner());
        nonces
            .remove(nonce)
            .is_some_and(|asked| asked.elapsed() < NONCE_TTL)
    }

    fn shut(&self) -> bool {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        while failures
            .front()
            .is_some_and(|at| at.elapsed() >= FAILURE_WINDOW)
        {
            failures.pop_front();
        }
        failures.len() >= FAILURES_ALLOWED
    }

    fn fail(&self) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        failures.push_back(Instant::now());
    }
}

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

/// Signs and verifies this home's access tokens.
pub struct TokenIssuer {
    signing: SigningKey,
    verifying: VerifyingKey,
}

impl TokenIssuer {
    /// The key at `path`, made fresh and kept private when none exists yet.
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

impl std::fmt::Debug for AuthGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthGate(<redacted>)")
    }
}

/// The host's side of access: the key, the remote secret, and the nonces.
#[derive(Clone)]
pub struct AuthGate {
    issuer: Arc<TokenIssuer>,
    remote: Arc<RwLock<Option<Arc<Kept>>>>,
    challenges: Arc<Challenges>,
    signed: Arc<Mutex<Option<(String, Instant)>>>,
}

impl AuthGate {
    pub fn open(paths: &RidePaths) -> Result<Self, CredentialError> {
        Ok(Self {
            issuer: Arc::new(TokenIssuer::new(&paths.jwt_key())?),
            remote: Arc::default(),
            challenges: Arc::default(),
            signed: Arc::default(),
        })
    }

    pub fn admit(&self, secret: Option<String>) -> Result<(), CredentialError> {
        let kept = match secret {
            Some(secret) => Some(Arc::new(Kept::of(&secret)?)),
            None => None,
        };
        *self.remote.write().unwrap_or_else(|e| e.into_inner()) = kept;
        Ok(())
    }

    fn kept(&self) -> Option<Arc<Kept>> {
        self.remote
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// A JWT this home's key signed, renewed shortly before it expires.
    pub fn session_token(&self) -> Result<String, CredentialError> {
        let held = self
            .signed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .filter(|(_, renew_at)| Instant::now() < *renew_at)
            .map(|(token, _)| token);
        if let Some(token) = held {
            return Ok(token);
        }
        let token = self.issuer.issue_access(ACCESS_TTL)?;
        *self.signed.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((token.clone(), Instant::now() + ACCESS_TTL - RENEW_BEFORE));
        Ok(token)
    }

    pub fn authorize(
        &self,
        method: &str,
        headers: &[(String, String)],
    ) -> Result<(), (u16, &'static str)> {
        let token = session_token_from_headers(headers);
        match token.map(|token| self.issuer.verify_access(token)) {
            Some(Ok(())) => {}
            _ => {
                return Err((
                    401,
                    "unauthorized: present the session cookie; prove the daemon's secret to be issued one",
                ));
            }
        }
        if !safe(method) && !same_origin(headers) {
            return Err((
                403,
                "forbidden: a mutating request must come from this daemon's origin",
            ));
        }
        Ok(())
    }

    pub fn handle_challenge(&self) -> AuthReply {
        if self.challenges.shut() {
            return too_many();
        }
        match self.kept() {
            Some(kept) => AuthReply::json(
                200,
                &Challenge {
                    nonce: self.challenges.ask(),
                    stretch: kept.stretch.clone(),
                },
            ),
            None => no_secret(),
        }
    }

    pub fn handle_token(&self, body: &[u8]) -> AuthReply {
        let Ok(answer) = serde_json::from_slice::<Answer>(body) else {
            return AuthReply::text(400, "invalid JSON body");
        };
        if self.challenges.shut() {
            return too_many();
        }
        let Some(kept) = self.kept() else {
            return no_secret();
        };
        if !self.challenges.take(&answer.nonce) || !proves(&kept.key, &answer.nonce, &answer.proof)
        {
            self.challenges.fail();
            return AuthReply::text(401, "wrong secret, or the nonce expired");
        }
        match self.issuer.issue_access(ISSUED_TTL) {
            Ok(token) => AuthReply::json(
                200,
                &Issued {
                    token: token.clone(),
                },
            )
            .with_header("set-cookie", session_cookie(&token, ISSUED_TTL)),
            Err(e) => AuthReply::text(500, e.to_string()),
        }
    }
}

/// The credential a client dialer presents on every outbound request.
#[derive(Clone)]
pub enum ClientCredential {
    /// This home's key signs a fresh JWT as needed.
    Key(AuthGate),
    /// A token another daemon issued.
    Token(Arc<str>),
}

impl std::fmt::Debug for ClientCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Key(_) => f.write_str("ClientCredential::Key(<redacted>)"),
            Self::Token(_) => f.write_str("ClientCredential::Token(<redacted>)"),
        }
    }
}

impl ClientCredential {
    pub fn key(paths: &RidePaths) -> Result<Self, CredentialError> {
        Ok(Self::Key(AuthGate::open(paths)?))
    }

    pub fn token(&self) -> Result<String, CredentialError> {
        match self {
            ClientCredential::Key(gate) => gate.session_token(),
            ClientCredential::Token(token) => Ok(token.to_string()),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Challenge {
    nonce: String,
    stretch: Stretch,
}

#[derive(Debug, Serialize, Deserialize)]
struct Answer {
    nonce: String,
    proof: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Issued {
    token: String,
}

fn no_secret() -> AuthReply {
    AuthReply::text(
        403,
        "this daemon issues no token for a secret: set remote_secret in its config.json",
    )
}

fn too_many() -> AuthReply {
    AuthReply::text(429, "too many wrong answers: try again in a minute")
}

pub fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// The header pairs a request carries, as [`AuthGate::authorize`] reads them.
///
/// The names and values are stringified once, here, because the gate asks
/// about two headers only (`cookie`, `origin`) and every caller would
/// otherwise spell the same lossy conversion out again — the two the kernel
/// has (the bus gateway and the bundle surface) had already drifted into
/// two copies of it.
///
/// A value that is not visible ASCII is dropped rather than mangled: no
/// credential this daemon issues is, so a header it cannot read is one it
/// could not have honoured.
pub(crate) fn headers_from_map(map: &axum::http::HeaderMap) -> Vec<(String, String)> {
    map.iter()
        .filter_map(|(name, value)| {
            Some((name.as_str().to_string(), value.to_str().ok()?.to_string()))
        })
        .collect()
}

fn session_token_from_headers(headers: &[(String, String)]) -> Option<&str> {
    header_value(headers, "cookie").and_then(|cookies| {
        cookies.split(';').find_map(|cookie| {
            let (name, value) = cookie.trim().split_once('=')?;
            (name == SESSION_COOKIE).then_some(value)
        })
    })
}

pub fn session_cookie(token: &str, max_age: Duration) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        max_age.as_secs()
    )
}

fn safe(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "GET" | "HEAD" | "OPTIONS"
    )
}

fn same_origin(headers: &[(String, String)]) -> bool {
    let Some(origin) = header_value(headers, "origin") else {
        return true;
    };
    let Some(host) = header_value(headers, "host") else {
        return false;
    };
    let Some(authority) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    authority.trim_end_matches('/') == host
}

/// The most daemons the history keeps, as the GUI's own history does.
const HISTORY: usize = 10;

/// Where the history lives, beside the daemon's config in its home.
const FILE: &str = "gui-daemons";

/// One daemon a client has signed into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DaemonEntry {
    url: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    last_used: String,
}

/// The token `url` was last issued, when the home keeps one that is not empty.
pub fn stored_token(root: &Path, url: &str) -> Option<String> {
    read_history(root)
        .ok()?
        .iter()
        .find(|entry| entry.url == url)
        .map(|entry| entry.token.trim().to_string())
        .filter(|token| !token.is_empty())
}

/// Notes `url` at the front of the history, `token` its sign-in.
pub fn remember_token(root: &Path, url: &str, token: &str) -> std::io::Result<()> {
    let held = read_history(root)?;
    let mut next = vec![DaemonEntry {
        url: url.to_string(),
        token: token.trim().to_string(),
        last_used: Utc::now().to_rfc3339(),
    }];
    next.extend(held.into_iter().filter(|entry| entry.url != url));
    next.truncate(HISTORY);
    std::fs::create_dir_all(root)?;
    std::fs::write(
        root.join(FILE),
        serde_json::to_string(&next).map_err(corrupt)?,
    )
}

fn read_history(root: &Path) -> std::io::Result<Vec<DaemonEntry>> {
    let text = match std::fs::read_to_string(root.join(FILE)) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    serde_json::from_str(&text).map_err(corrupt)
}

fn corrupt(err: serde_json::Error) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nonce_answers_once() {
        let challenges = Challenges::default();
        let nonce = challenges.ask();
        assert!(challenges.take(&nonce));
        assert!(!challenges.take(&nonce));
        assert!(!challenges.take("never asked"));
    }

    #[test]
    fn a_run_of_wrong_answers_shuts_the_door() {
        let challenges = Challenges::default();
        for _ in 0..FAILURES_ALLOWED - 1 {
            challenges.fail();
        }
        assert!(!challenges.shut());
        challenges.fail();
        assert!(challenges.shut());
    }

    #[test]
    fn the_nonces_held_are_bounded() {
        let challenges = Challenges::default();
        for _ in 0..NONCES_HELD + 5 {
            challenges.ask();
        }
        assert_eq!(challenges.nonces.lock().unwrap().len(), NONCES_HELD);
    }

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
    fn a_remembered_token_is_answered_and_moves_first() {
        let root = std::env::temp_dir().join(format!("ride-store-{}", uuid::Uuid::new_v4()));
        remember_token(&root, "https://one", "t1").unwrap();
        remember_token(&root, "https://two", "t2").unwrap();
        remember_token(&root, "https://one", "t3").unwrap();
        assert_eq!(stored_token(&root, "https://one").as_deref(), Some("t3"));
        assert_eq!(stored_token(&root, "https://two").as_deref(), Some("t2"));
        assert_eq!(stored_token(&root, "https://none"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_session_cookie_is_found_among_others() {
        let headers = vec![(
            "cookie".to_string(),
            "theme=dark; ride_session=a.b.c; other=1".to_string(),
        )];
        assert_eq!(session_token_from_headers(&headers), Some("a.b.c"));
        assert_eq!(
            session_token_from_headers(&[("cookie".into(), "theme=dark".into())]),
            None
        );
    }

    #[test]
    fn a_mutating_request_must_come_from_this_origin() {
        let own = vec![
            ("host".into(), "127.0.0.1:17433".into()),
            ("origin".into(), "http://127.0.0.1:17433".into()),
        ];
        assert!(same_origin(&own));
        let sibling = vec![
            ("host".into(), "127.0.0.1:17433".into()),
            ("origin".into(), "http://127.0.0.1:3000".into()),
        ];
        assert!(!same_origin(&sibling));
        assert!(same_origin(&[("host".into(), "127.0.0.1:17433".into())]));
    }
}
