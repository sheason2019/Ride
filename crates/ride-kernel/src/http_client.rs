//! The kernel's own client: the business-free doors every shell and native
//! binding needs to reach a daemon — auth and the bundle surface — without
//! booting a Wasm module. This is what lets `ride bundle install` seed an
//! engine into a home that has none yet: it speaks the daemon's own protocol
//! directly, so no `ride_std_client.wasm` has to exist first.
//!
//! Bundle management rides the one WebSocket, on `kernel::bundles`: a
//! short-lived authenticated link per CLI call, one [`BundleRequest`] out, one
//! `Reply` back. There is no HTTP door for it any more — the daemon's only
//! HTTP routes are the auth ones a caller without a session needs.

use crate::auth::{ClientCredential, SESSION_COOKIE, Stretch, proof};
use crate::bundle::channel::{BUNDLES_CHANNEL, BundleMessage, BundleOp, BundleRequest};
use crate::bundle::valid_bundle_name;
use crate::hub::ConnectionHub;
use crate::socket::ClientSocket;
use crate::wasm::KernelError;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

/// How long one CLI request may wait for its answer. An install unpacks,
/// writes, and runs a module's `init`, so the ceiling is generous.
const RPC_TIMEOUT: Duration = Duration::from_secs(180);

/// One door to one daemon, with the credential that opens it. Holds no
/// runtime, no Wasm, no conversation — just the URL and the credential.
pub struct KernelHttpClient {
    url: String,
    credential: ClientCredential,
}

/// The envelope every socket frame is: one JSON object, whatever carried it.
#[derive(Serialize)]
struct Frame<'a> {
    channel: &'a str,
    source: &'a str,
    value: &'a str,
}

impl KernelHttpClient {
    pub fn new(url: impl Into<String>, credential: ClientCredential) -> Self {
        Self {
            url: url.into(),
            credential,
        }
    }

    fn http() -> &'static reqwest::Client {
        static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        CLIENT.get_or_init(crate::socket::http_client)
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// One request over a short-lived authenticated WebSocket, answered by the
    /// frame whose `id` matches. A `Changed` that arrives first is skipped:
    /// only the reply belongs to this caller.
    async fn rpc(&self, op: BundleOp) -> Result<Value, KernelError> {
        let token = self
            .credential
            .token()
            .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
        let uid = format!(
            "{}@{}",
            crate::host::host_machine_code(),
            uuid::Uuid::new_v4()
                .simple()
                .to_string()
                .chars()
                .take(8)
                .collect::<String>()
        );
        let headers = vec![
            ("cookie".to_string(), format!("{SESSION_COOKIE}={token}")),
            ("x-ride-connect-uid".to_string(), uid.clone()),
        ];
        let (mut inbound, egress, _) = ClientSocket::new()
            .connect_ws(&ws_url(&self.url), &headers)
            .await
            .map_err(|(status, message)| match status {
                Some(code) => KernelError::Http { status: code, message: message.to_string() },
                None => KernelError::Transport(format!(
                        "{message}; no daemon answered on {} — start one with `ride daemon`, or pass the right --url",
                        self.url
                    ).to_string()),
            })?;
        let id = uuid::Uuid::new_v4().to_string();
        let request = BundleRequest { id: id.clone(), op };
        let text = serde_json::to_string(&request)
            .map_err(|err| KernelError::internal(err.to_string()))?;
        let envelope = serde_json::to_string(&Frame {
            channel: BUNDLES_CHANNEL,
            source: &uid,
            value: &text,
        })
        .map_err(|err| KernelError::internal(err.to_string()))?;
        egress.send(envelope).await.map_err(|_| {
            KernelError::Transport("the daemon link closed before the request was sent".to_string())
        })?;
        let deadline = tokio::time::Instant::now() + RPC_TIMEOUT;
        loop {
            let frame = tokio::time::timeout_at(deadline, inbound.next())
                .await
                .map_err(|_| {
                    KernelError::Timeout(
                        format!("the daemon did not answer in {}s", RPC_TIMEOUT.as_secs())
                            .to_string(),
                    )
                })?
                .ok_or_else(|| {
                    KernelError::Transport("the daemon link closed before it answered".to_string())
                })?
                .map_err(|err| KernelError::Transport(err.to_string()))?;
            let Some((channel, _, value)) = ConnectionHub::parse_frame(&frame) else {
                continue;
            };
            if channel != BUNDLES_CHANNEL {
                continue;
            }
            let Ok(message) = serde_json::from_str::<BundleMessage>(&value) else {
                continue;
            };
            match message {
                BundleMessage::Reply {
                    id: reply,
                    ok,
                    data,
                    error,
                } if reply == id => {
                    return if ok {
                        Ok(data.unwrap_or(Value::Null))
                    } else {
                        Err(KernelError::Refused(
                            error
                                .unwrap_or_else(|| "the daemon refused the request".into())
                                .to_string(),
                        ))
                    };
                }
                // A `Changed` that arrived first, or another caller's reply,
                // belongs to nobody here.
                _ => continue,
            }
        }
    }

    pub async fn version(&self) -> Result<Value, KernelError> {
        self.rpc(BundleOp::Version).await
    }

    pub async fn bundles(&self) -> Result<Value, KernelError> {
        self.rpc(BundleOp::List).await
    }

    pub async fn bundles_install(
        &self,
        zip: Vec<u8>,
        approve: &[String],
    ) -> Result<Value, KernelError> {
        use base64::Engine as _;
        self.rpc(BundleOp::Install {
            zip_base64: base64::engine::general_purpose::STANDARD.encode(zip),
            approve: approve.to_vec(),
        })
        .await
    }

    pub async fn bundles_set_enabled(
        &self,
        name: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<Value, KernelError> {
        valid_bundle_name(name).map_err(KernelError::invalid)?;
        let op = if enabled {
            BundleOp::Enable {
                name: name.to_string(),
                approve: approve.to_vec(),
            }
        } else {
            BundleOp::Disable {
                name: name.to_string(),
            }
        };
        self.rpc(op).await
    }

    pub async fn bundles_remove(&self, name: &str, purge: bool) -> Result<Value, KernelError> {
        valid_bundle_name(name).map_err(KernelError::invalid)?;
        self.rpc(BundleOp::Remove {
            name: name.to_string(),
            purge,
        })
        .await
    }
}

/// The WebSocket URL behind an HTTP one: the same host and port, one scheme
/// over.
fn ws_url(url: &str) -> String {
    let url = url.trim_end_matches('/');
    if let Some(rest) = url.strip_prefix("https://") {
        format!("wss://{rest}/")
    } else if let Some(rest) = url.strip_prefix("http://") {
        format!("ws://{rest}/")
    } else if url.starts_with("ws://") || url.starts_with("wss://") {
        format!("{url}/")
    } else {
        format!("ws://{url}/")
    }
}

/// Probe a daemon before any client exists, including the cold-start path that
/// has no engine installed yet: one version report over the socket.
pub async fn probe(url: &str, token: Option<&str>) -> Result<(), KernelError> {
    let paths = crate::host::RidePaths::default();
    let mut target = url.trim_end_matches('/').to_string();
    let credential = match token {
        Some(token) => ClientCredential::Token(token.into()),
        None => {
            if crate::host::is_loopback(url)
                && let Ok(resolved) = crate::host::Daemon::embedded_in(&paths).await
            {
                target = resolved;
            }
            ClientCredential::key(&paths)
                .map_err(|err| KernelError::Unauthorized(err.to_string()))?
        }
    };
    KernelHttpClient::new(target, credential)
        .version()
        .await
        .map(drop)
}

/// Ask the daemon for a session token, proving a shared secret.
/// A rejected HTTP response keeps its status: a wrong secret is a 401, not a
/// lost connection.
fn rejected_http_response(err: reqwest::Error) -> KernelError {
    KernelError::Http {
        status: err.status().map_or(500, |status| status.as_u16()),
        message: err.to_string(),
    }
}

pub async fn login(url: &str, secret: &str) -> Result<String, KernelError> {
    #[derive(Deserialize)]
    struct Challenge {
        nonce: String,
        stretch: Stretch,
    }
    #[derive(Deserialize)]
    struct Issued {
        token: String,
    }
    let base = url.trim_end_matches('/');
    let client = KernelHttpClient::http();
    let challenge: Challenge = client
        .post(format!("{base}/api/auth/challenge"))
        .json(&json!({}))
        .send()
        .await
        .map_err(|err| KernelError::Transport(err.to_string()))?
        .error_for_status()
        .map_err(rejected_http_response)?
        .json()
        .await
        .map_err(|err| KernelError::Internal(err.to_string()))?;
    let key = challenge
        .stretch
        .key(secret)
        .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
    let nonce = challenge.nonce;
    let answer = json!({ "nonce": nonce, "proof": proof(&key, &nonce) });
    let issued: Issued = client
        .post(format!("{base}/api/auth/token"))
        .json(&answer)
        .send()
        .await
        .map_err(|err| KernelError::Transport(err.to_string()))?
        .error_for_status()
        .map_err(rejected_http_response)?
        .json()
        .await
        .map_err(|err| KernelError::Internal(err.to_string()))?;
    Ok(issued.token)
}

/// A remembered token for `url`, if one was stored in `home`.
pub fn stored_token(home: &Path, url: &str) -> Option<String> {
    crate::auth::stored_token(home, url)
}

/// Remember a session token for `url` in `home`.
pub fn remember_token(home: &Path, url: &str, token: &str) -> Result<(), KernelError> {
    crate::auth::remember_token(home, url, token)
        .map_err(|err| KernelError::Internal(err.to_string()))
}

/// Resolve a daemon URL and build a client for `home`: an explicit URL is
/// normalized, otherwise a running local daemon is discovered, else the
/// default loopback port. The credential is this home's signing key. This is
/// the cold-start shape — no Wasm client has to exist to reach the daemon's
/// own doors.
pub fn for_home(
    url: Option<String>,
    paths: &crate::host::RidePaths,
) -> Result<KernelHttpClient, KernelError> {
    let url = match url {
        Some(typed) => crate::host::daemon_url(&typed)?,
        None => crate::host::Daemon::running_url(paths)
            .unwrap_or_else(|| crate::host::local_url(crate::host::DEFAULT_PORT)),
    };
    let credential =
        ClientCredential::key(paths).map_err(|err| KernelError::Unauthorized(err.to_string()))?;
    Ok(KernelHttpClient::new(url, credential))
}

impl KernelHttpClient {
    /// Ask the daemon to re-read `config.json`. The shell needs no Wasm engine
    /// for this one call, so it goes straight over the authenticated REST API.
    pub async fn reload_config(&self) -> Result<Value, KernelError> {
        let token = self
            .credential
            .token()
            .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
        let response = Self::http()
            .post(format!("{}/api/config/reload", self.url))
            .header("cookie", format!("{SESSION_COOKIE}={token}"))
            .send()
            .await
            .map_err(|err| KernelError::internal(err.to_string()))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|err| KernelError::internal(err.to_string()))?;
        if !status.is_success() {
            return Err(KernelError::Http {
                status: status.as_u16(),
                message: body.to_string(),
            });
        }
        serde_json::from_str(&body).map_err(|err| KernelError::internal(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_http_url_becomes_the_socket_url_on_the_same_host() {
        assert_eq!(ws_url("http://127.0.0.1:17433"), "ws://127.0.0.1:17433/");
        assert_eq!(
            ws_url("https://daemon.example:443/"),
            "wss://daemon.example:443/"
        );
        assert_eq!(ws_url("ws://127.0.0.1:1/"), "ws://127.0.0.1:1/");
    }
}
