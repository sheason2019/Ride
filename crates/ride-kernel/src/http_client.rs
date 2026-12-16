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
use crate::bundle::{BundleReport, BundleView, valid_bundle_name};
use crate::hub::ConnectionHub;
use crate::socket::ClientSocket;
use crate::wasm::KernelError;
use futures::StreamExt;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;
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

impl KernelHttpClient {
    pub fn new(url: impl Into<String>, credential: ClientCredential) -> Self {
        Self {
            url: url.into(),
            credential,
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// One request over a short-lived authenticated WebSocket, matching replies
    /// against `target_channel` via `extract`.
    pub async fn ws_call<F>(
        &self,
        target_channel: &str,
        value: &str,
        mut extract: F,
    ) -> Result<Value, KernelError>
    where
        F: FnMut(&str) -> Option<Result<Value, KernelError>>,
    {
        let token = self
            .credential
            .token()
            .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
        let (uid, _) = ConnectionHub::fresh_uid();
        let headers = vec![
            ("cookie".to_string(), format!("{SESSION_COOKIE}={token}")),
            ("x-ride-connect-uid".to_string(), uid.clone()),
        ];
        let (mut inbound, egress, _) = ClientSocket::new()
            .connect_ws(&ConnectionHub::ws_url(&self.url), &headers)
            .await
            .map_err(|(status, message)| match status {
                Some(code) => KernelError::Http { status: code, message: message.to_string() },
                None => KernelError::Transport(format!(
                        "{message}; no daemon answered on {} — start one with `ride daemon`, or pass the right --url",
                        self.url
                    )),
            })?;
        let envelope = ConnectionHub::encode_frame(target_channel, &uid, value)?;
        egress.send(envelope).await.map_err(|_| {
            KernelError::Transport("the daemon link closed before the request was sent".to_string())
        })?;
        let deadline = tokio::time::Instant::now() + RPC_TIMEOUT;
        loop {
            let frame = tokio::time::timeout_at(deadline, inbound.next())
                .await
                .map_err(|_| {
                    KernelError::Timeout(format!(
                        "the daemon did not answer in {}s",
                        RPC_TIMEOUT.as_secs()
                    ))
                })?
                .ok_or_else(|| {
                    KernelError::Transport("the daemon link closed before it answered".to_string())
                })?
                .map_err(|err| KernelError::Transport(err.to_string()))?;
            let Some((channel, _, text)) = ConnectionHub::parse_frame(&frame) else {
                continue;
            };
            if channel != target_channel {
                continue;
            }
            if let Some(outcome) = extract(&text) {
                return outcome;
            }
        }
    }

    /// One bundle request over a short-lived authenticated WebSocket, answered
    /// by the frame whose `id` matches. A `Changed` that arrives first is
    /// skipped: only the reply belongs to this caller.
    async fn rpc(&self, op: BundleOp) -> Result<Value, KernelError> {
        let id = uuid::Uuid::new_v4().to_string();
        let text = serde_json::to_string(&BundleRequest { id: id.clone(), op })
            .map_err(|err| KernelError::internal(err.to_string()))?;
        self.ws_call(BUNDLES_CHANNEL, &text, |frame| {
            let Ok(message) = serde_json::from_str::<BundleMessage>(frame) else {
                return None;
            };
            match message {
                BundleMessage::Reply {
                    id: reply,
                    ok,
                    data,
                    error,
                } if reply == id => Some(if ok {
                    Ok(data.unwrap_or(Value::Null))
                } else {
                    Err(KernelError::Refused(
                        error
                            .unwrap_or_else(|| "the daemon refused the request".into())
                            .to_string(),
                    ))
                }),
                _ => None,
            }
        })
        .await
    }

    async fn rpc_typed<T: DeserializeOwned>(&self, op: BundleOp) -> Result<T, KernelError> {
        let value = self.rpc(op).await?;
        serde_json::from_value(value).map_err(|err| KernelError::internal(err.to_string()))
    }

    pub async fn version(&self) -> Result<Value, KernelError> {
        self.rpc(BundleOp::Version).await
    }

    pub async fn bundles(&self) -> Result<Vec<BundleView>, KernelError> {
        self.rpc_typed(BundleOp::List).await
    }

    pub async fn bundles_install(
        &self,
        archive: Vec<u8>,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        use base64::Engine as _;
        self.rpc_typed(BundleOp::Install {
            archive_base64: base64::engine::general_purpose::STANDARD.encode(archive),
            approve: approve.clone(),
            approve_channels: BTreeMap::new(),
        })
        .await
    }

    pub async fn bundles_inspect_remote(
        &self,
        spec: &str,
    ) -> Result<crate::bundle::RemoteBundlePreview, KernelError> {
        self.rpc_typed(BundleOp::InspectRemote {
            spec: spec.to_string(),
        })
        .await
    }

    pub async fn bundles_install_url(
        &self,
        spec: &str,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        self.rpc_typed(BundleOp::InstallUrl {
            spec: spec.to_string(),
            approve: approve.clone(),
            approve_channels: BTreeMap::new(),
        })
        .await
    }

    pub async fn bundles_install_path(
        &self,
        path: &str,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        self.rpc_typed(BundleOp::InstallPath {
            path: path.to_string(),
            approve: approve.clone(),
            approve_channels: BTreeMap::new(),
        })
        .await
    }

    pub async fn bundles_upgrade(
        &self,
        name: &str,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        valid_bundle_name(name).map_err(KernelError::invalid)?;
        self.rpc_typed(BundleOp::Upgrade {
            name: name.to_string(),
            approve: approve.clone(),
            approve_channels: BTreeMap::new(),
        })
        .await
    }

    pub async fn bundles_rollback(&self, name: &str) -> Result<BundleReport, KernelError> {
        valid_bundle_name(name).map_err(KernelError::invalid)?;
        self.rpc_typed(BundleOp::Rollback {
            name: name.to_string(),
        })
        .await
    }

    pub async fn bundles_gc(&self) -> Result<crate::bundle::GcReport, KernelError> {
        self.rpc_typed(BundleOp::Gc).await
    }

    pub async fn bundles_set_enabled(
        &self,
        name: &str,
        enabled: bool,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        valid_bundle_name(name).map_err(KernelError::invalid)?;
        let op = if enabled {
            BundleOp::Enable {
                name: name.to_string(),
                approve: approve.clone(),
                approve_channels: BTreeMap::new(),
            }
        } else {
            BundleOp::Disable {
                name: name.to_string(),
            }
        };
        self.rpc_typed(op).await
    }

    pub async fn bundles_set_module_enabled(
        &self,
        name: &str,
        module: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        valid_bundle_name(name).map_err(KernelError::invalid)?;
        self.rpc_typed(BundleOp::SetModuleEnabled {
            name: name.to_string(),
            module: module.to_string(),
            enabled,
            approve: approve.to_vec(),
            approve_channels: Vec::new(),
        })
        .await
    }

    pub async fn bundles_remove(&self, name: &str, purge: bool) -> Result<Value, KernelError> {
        valid_bundle_name(name).map_err(KernelError::invalid)?;
        self.rpc(BundleOp::Remove {
            name: name.to_string(),
            purge,
        })
        .await
    }

    pub async fn bundles_topology(&self) -> Result<crate::BusTopology, KernelError> {
        self.rpc_typed(BundleOp::Topology).await
    }

    pub async fn bundles_set_bus_order(
        &self,
        channel: &str,
        role: crate::ListenRole,
        modules: &[String],
    ) -> Result<crate::BusTopology, KernelError> {
        self.rpc_typed(BundleOp::SetBusOrder {
            channel: channel.to_string(),
            role,
            modules: modules.to_vec(),
        })
        .await
    }
}

/// Probe a daemon before any client exists, including the cold-start path that
/// has no engine installed yet: one version report over the socket.
pub async fn fetch_bundle_blob(
    url: &str,
    credential: &ClientCredential,
    sha256: &str,
) -> Result<Vec<u8>, KernelError> {
    if !crate::bundle::is_valid_sha256_hex(sha256) {
        return Err(KernelError::invalid("invalid sha256 digest"));
    }
    let token = credential
        .token()
        .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
    let base = url.trim_end_matches('/');
    let resp = crate::socket::http_client_for(url)
        .get(format!("{base}/api/bundles/blobs/{sha256}"))
        .header("cookie", format!("{SESSION_COOKIE}={token}"))
        .send()
        .await
        .map_err(|err| KernelError::Transport(err.to_string()))?;
    let status = resp.status().as_u16();
    match status {
        200 => {
            let bytes = resp
                .bytes()
                .await
                .map_err(|err| KernelError::Transport(err.to_string()))?
                .to_vec();
            if crate::bundle::sha256_hex(&bytes) != sha256 {
                return Err(KernelError::Internal(format!(
                    "bundle blob {sha256} failed sha256 verification"
                )));
            }
            Ok(bytes)
        }
        401 | 403 => Err(KernelError::Unauthorized(
            resp.text().await.unwrap_or_default(),
        )),
        404 => Err(KernelError::not_found(format!("bundle blob {sha256}"))),
        _ => Err(KernelError::Http {
            status,
            message: resp.text().await.unwrap_or_default(),
        }),
    }
}

pub async fn probe(url: &str, token: Option<&str>) -> Result<(), KernelError> {
    let paths = crate::host::RidePaths::default();
    let mut target = url.trim_end_matches('/').to_string();
    let credential = match token {
        Some(token) => ClientCredential::Token(token.into()),
        None => {
            if crate::host::is_loopback(url)
                && let Ok(resolved) =
                    crate::runtime::KernelRuntime::ensure_embedded_in(&paths).await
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
    let client = crate::socket::http_client_for(url);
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
        None => crate::runtime::KernelRuntime::running_daemon_url(paths)
            .unwrap_or_else(|| crate::host::local_url(crate::host::DEFAULT_PORT)),
    };
    let credential =
        ClientCredential::key(paths).map_err(|err| KernelError::Unauthorized(err.to_string()))?;
    Ok(KernelHttpClient::new(url, credential))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_http_url_becomes_the_socket_url_on_the_same_host() {
        assert_eq!(
            ConnectionHub::ws_url("http://127.0.0.1:17433"),
            "ws://127.0.0.1:17433/"
        );
        assert_eq!(
            ConnectionHub::ws_url("https://daemon.example:443/"),
            "wss://daemon.example:443/"
        );
        assert_eq!(
            ConnectionHub::ws_url("ws://127.0.0.1:1/"),
            "ws://127.0.0.1:1/"
        );
    }
}
