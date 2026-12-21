//! Short-lived authenticated Zenoh RPC client helpers for daemon probing,
//! remote secret verification, CLI commands, and CAS blob reads.

use std::sync::Arc;
use std::time::Duration;

use super::locator::{local_locator, locator_is_loopback, normalize_locator};
use super::protocol::{
    CENTER_NODE_SEG, KEY_INFO, ProbeReply, RemoteQuery, build_client_config,
    classify_zenoh_connect_error, fetch_verified_blob, node_query_key, query_once,
    query_remote_unary,
};
use crate::auth::{ClientCredential, derive_remote_token};
use crate::bundle::channel::BundleRpcExt;
use crate::host::{DEFAULT_PORT, RidePaths};
use crate::wasm::{KernelError, ModuleKey, RequestOptions, ZenohGuard};

const ONESHOT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const RPC_TIMEOUT: Duration = Duration::from_secs(180);
const BLOB_TIMEOUT: Duration = Duration::from_secs(180);

pub async fn open_oneshot_client(
    locator: &str,
    credential: &ClientCredential,
    connect_timeout: Duration,
) -> Result<(zenoh::Session, String), KernelError> {
    let normalized = normalize_locator(locator).map_err(KernelError::Invalid)?;
    let tls = credential.client_tls_auth()?;
    let cfg = build_client_config(&normalized, &tls, 0, true, 150, 1_000)
        .map_err(KernelError::Transport)?;
    let opened = tokio::time::timeout(connect_timeout, zenoh::open(cfg))
        .await
        .map_err(|_| KernelError::Transport(format!("no daemon answered on {normalized}")))?;
    let session = match opened {
        Ok(session) => session,
        Err(err) => {
            return Err(classify_zenoh_connect_error(&normalized, &err.to_string()).await);
        }
    };
    Ok((session, normalized))
}

pub async fn probe(locator: &str, token: Option<&str>) -> Result<ProbeReply, KernelError> {
    let target = normalize_locator(locator).map_err(KernelError::Invalid)?;
    let default_paths = RidePaths::default();
    let credential = match token {
        Some(t) => ClientCredential::Token(Arc::from(t)),
        None => ClientCredential::key(&default_paths)
            .map_err(|err| KernelError::Unauthorized(err.to_string()))?,
    };
    let (session, _) =
        match open_oneshot_client(&target, &credential, ONESHOT_CONNECT_TIMEOUT).await {
            Ok(pair) => pair,
            Err(KernelError::Transport(err)) if token.is_none() && locator_is_loopback(&target) => {
                let owns_port = target == local_locator(DEFAULT_PORT)
                    || crate::runtime::KernelRuntime::last_daemon_port(&default_paths)
                        .is_some_and(|p| target.ends_with(&format!(":{p}")));
                if owns_port
                    && let Ok(resolved) =
                        crate::runtime::KernelRuntime::ensure_embedded_in(&default_paths).await
                {
                    let refreshed = ClientCredential::key(&default_paths)
                        .map_err(|e| KernelError::Unauthorized(e.to_string()))?;
                    open_oneshot_client(&resolved, &refreshed, ONESHOT_CONNECT_TIMEOUT).await?
                } else {
                    return Err(KernelError::Transport(err));
                }
            }
            Err(err) => return Err(err),
        };
    let result = query_once(&session, KEY_INFO, None, None, AUTH_TIMEOUT).await;
    let _ = session.close().await;
    let bytes = result?;
    serde_json::from_slice(&bytes).map_err(|err| KernelError::internal(err.to_string()))
}

pub async fn login(locator: &str, secret: &str) -> Result<String, KernelError> {
    let token =
        derive_remote_token(secret).map_err(|err| KernelError::Unauthorized(err.to_string()))?;
    let _ = probe(locator, Some(&token)).await?;
    Ok(token)
}

pub struct ZenohRpcClient {
    locator: String,
    credential: ClientCredential,
    session: tokio::sync::Mutex<Option<ZenohGuard<zenoh::Session>>>,
}

impl BundleRpcExt for ZenohRpcClient {
    async fn call_bundle_raw(
        &self,
        channel: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, KernelError> {
        self.request(channel, payload, RPC_TIMEOUT).await
    }
}

impl ZenohRpcClient {
    pub fn new(locator: impl Into<String>, credential: ClientCredential) -> Self {
        Self {
            locator: locator.into(),
            credential,
            session: tokio::sync::Mutex::new(None),
        }
    }

    pub fn for_home(locator: Option<String>, paths: &RidePaths) -> Result<Self, KernelError> {
        let resolved = match locator {
            Some(typed) => normalize_locator(&typed).map_err(KernelError::Invalid)?,
            None => crate::runtime::KernelRuntime::running_daemon_url(paths)
                .unwrap_or_else(|| local_locator(DEFAULT_PORT)),
        };
        let credential = ClientCredential::key(paths)
            .map_err(|err| KernelError::Unauthorized(err.to_string()))?;
        Ok(Self::new(resolved, credential))
    }

    pub fn locator(&self) -> &str {
        &self.locator
    }

    async fn ensure_session(&self) -> Result<zenoh::Session, KernelError> {
        let mut guard = self.session.lock().await;
        if let Some(existing) = guard.as_ref()
            && !existing.is_closed()
        {
            return Ok((**existing).clone());
        }
        let (session, _) =
            open_oneshot_client(&self.locator, &self.credential, ONESHOT_CONNECT_TIMEOUT).await?;
        let cloned = session.clone();
        *guard = Some(ZenohGuard::new(session));
        Ok(cloned)
    }

    async fn clear_if_transport_err<T>(
        &self,
        result: Result<T, KernelError>,
    ) -> Result<T, KernelError> {
        if matches!(result, Err(KernelError::Transport(_))) {
            *self.session.lock().await = None;
        }
        result
    }

    pub async fn request(
        &self,
        channel: &str,
        payload: Vec<u8>,
        timeout: Duration,
    ) -> Result<Vec<u8>, KernelError> {
        self.request_targeted(channel, None, payload, timeout).await
    }

    pub async fn request_targeted(
        &self,
        channel: &str,
        target: Option<&str>,
        payload: Vec<u8>,
        timeout: Duration,
    ) -> Result<Vec<u8>, KernelError> {
        let session = self.ensure_session().await?;
        let key_expr = node_query_key(CENTER_NODE_SEG, channel).map_err(KernelError::invalid)?;
        let caller = ModuleKey::host("cli");
        let opts = RequestOptions {
            target: target.map(ModuleKey::new),
            timeout_ms: u64::try_from(timeout.as_millis()).ok(),
            ..Default::default()
        };
        let result = query_remote_unary(RemoteQuery {
            session: &session,
            peer_uid: Some("cli".to_string()),
            key_expr: &key_expr,
            caller: &caller,
            payload: &payload,
            opts: &opts,
        })
        .await;
        self.clear_if_transport_err(result).await
    }

    pub async fn fetch_blob(&self, sha256: &str) -> Result<Vec<u8>, KernelError> {
        let session = self.ensure_session().await?;
        let result = fetch_verified_blob(&session, sha256, BLOB_TIMEOUT).await;
        self.clear_if_transport_err(result).await
    }
}
