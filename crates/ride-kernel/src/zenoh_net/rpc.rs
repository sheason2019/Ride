//! Short-lived authenticated Zenoh RPC helpers (over `/zenoh` WS)
//! for central probing, remote secret verification, CLI commands, and HTTP blob reads.

use std::sync::Arc;
use std::time::Duration;

use crate::auth::{PeerCredential, derive_remote_token};
use crate::foundation::{DEFAULT_PORT, KernelError, ModuleKey};
use crate::host::RidePaths;
use crate::host::lock::running_central_url;
use crate::locator::{local_locator, normalize_locator};
use crate::zenoh_proto::{
    CENTRAL_NODE_SEG, ContributionData, ProbeReply, RemoteQuery, RequestOptions, WireQueryMeta,
    ZenohGuard, build_peer_config, classify_zenoh_connect_error, collect_gather, gather_selector,
    node_query_key, query_info_ready, query_remote_unary,
};

use super::ws_tunnel::{WsZenohTunnel, fetch_verified_http_blob};

const ONESHOT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
pub const RPC_TIMEOUT: Duration = Duration::from_secs(180);
const BLOB_TIMEOUT: Duration = Duration::from_secs(180);

struct CachedSession {
    session: ZenohGuard<zenoh::Session>,
    _tunnel: WsZenohTunnel,
}

pub async fn open_oneshot_peer(
    locator: &str,
    credential: &PeerCredential,
    connect_timeout: Duration,
) -> Result<(zenoh::Session, WsZenohTunnel, String), KernelError> {
    let normalized = normalize_locator(locator).map_err(KernelError::Invalid)?;
    let auth = credential.peer_auth()?;
    let bearer_token = credential.bearer_token()?;
    let tunnel = WsZenohTunnel::start(&normalized, bearer_token)
        .await
        .map_err(KernelError::Transport)?;
    let cfg = build_peer_config(tunnel.local_locator(), &auth, 0, true, 150, 1_000)
        .map_err(KernelError::Transport)?;
    let opened = tokio::time::timeout(connect_timeout, zenoh::open(cfg))
        .await
        .map_err(|_| KernelError::Transport(format!("no central answered on {normalized}")))?;
    let session = match opened {
        Ok(session) => session,
        Err(err) => {
            return Err(classify_zenoh_connect_error(
                &normalized,
                &err.to_string(),
                tunnel.last_http_status(),
            )
            .await);
        }
    };
    Ok((session, tunnel, normalized))
}

pub async fn probe(locator: &str, token: Option<&str>) -> Result<ProbeReply, KernelError> {
    let target = normalize_locator(locator).map_err(KernelError::Invalid)?;
    let default_paths = RidePaths::default();
    let credential = match token {
        Some(t) => PeerCredential::Token(Arc::from(t)),
        None => PeerCredential::key(&default_paths)
            .map_err(|err| KernelError::Unauthorized(err.to_string()))?,
    };
    let (session, _tunnel, _) =
        open_oneshot_peer(&target, &credential, ONESHOT_CONNECT_TIMEOUT).await?;
    let result = query_info_ready(&session, AUTH_TIMEOUT).await;
    let _ = session.close().await;
    result
}

pub async fn login(locator: &str, secret: &str) -> Result<String, KernelError> {
    let token =
        derive_remote_token(secret).map_err(|err| KernelError::Unauthorized(err.to_string()))?;
    let _ = probe(locator, Some(&token)).await?;
    Ok(token)
}

pub struct ZenohRpc {
    locator: String,
    credential: PeerCredential,
    session: tokio::sync::Mutex<Option<CachedSession>>,
}

impl ZenohRpc {
    pub fn new(locator: impl Into<String>, credential: PeerCredential) -> Self {
        Self {
            locator: locator.into(),
            credential,
            session: tokio::sync::Mutex::new(None),
        }
    }

    pub fn for_home(locator: Option<String>, paths: &RidePaths) -> Result<Self, KernelError> {
        let resolved = match locator {
            Some(typed) => normalize_locator(&typed).map_err(KernelError::Invalid)?,
            None => running_central_url(paths).unwrap_or_else(|| local_locator(DEFAULT_PORT)),
        };
        let credential =
            PeerCredential::key(paths).map_err(|err| KernelError::Unauthorized(err.to_string()))?;
        Ok(Self::new(resolved, credential))
    }

    pub fn locator(&self) -> &str {
        &self.locator
    }

    async fn ensure_session(&self) -> Result<zenoh::Session, KernelError> {
        let mut guard = self.session.lock().await;
        if let Some(existing) = guard.as_ref()
            && !existing.session.is_closed()
        {
            return Ok((*existing.session).clone());
        }
        let (session, tunnel, _) =
            open_oneshot_peer(&self.locator, &self.credential, ONESHOT_CONNECT_TIMEOUT).await?;
        let cloned = session.clone();
        *guard = Some(CachedSession {
            session: ZenohGuard::new(session),
            _tunnel: tunnel,
        });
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
        let key_expr = node_query_key(CENTRAL_NODE_SEG, channel).map_err(KernelError::invalid)?;
        let caller = ModuleKey::host("cli");
        let opts = RequestOptions {
            target: target.map(ModuleKey::new),
            timeout_ms: u64::try_from(timeout.as_millis()).ok(),
            ..Default::default()
        };
        let call_chain = [caller.clone()];
        let result = query_remote_unary(RemoteQuery {
            session: &session,
            peer_uid: Some("cli".to_string()),
            key_expr: &key_expr,
            caller: &caller,
            call_chain: &call_chain,
            payload: &payload,
            opts: &opts,
        })
        .await;
        self.clear_if_transport_err(result).await
    }

    pub async fn gather(
        &self,
        channel: &str,
        payload: Vec<u8>,
        timeout: Duration,
    ) -> Result<Vec<ContributionData>, KernelError> {
        let session = self.ensure_session().await?;
        let selector = gather_selector(CENTRAL_NODE_SEG, channel).map_err(KernelError::invalid)?;
        let caller = ModuleKey::host("cli");
        let att = serde_json::to_vec(&WireQueryMeta {
            peer_uid: Some("cli".to_string()),
            caller: Some(caller.as_str().to_string()),
            call_chain: vec![caller.as_str().to_string()],
            timeout_ms: Some(
                u64::try_from(timeout.as_millis())
                    .map_err(|_| KernelError::invalid("gather timeout_ms overflows u64"))?,
            ),
            ..Default::default()
        })
        .map_err(|err| KernelError::internal(err.to_string()))?;
        let result = collect_gather(
            &session,
            &selector,
            zenoh::sample::Locality::Remote,
            timeout.saturating_add(Duration::from_millis(500)),
            att,
            payload,
        )
        .await
        .map_err(KernelError::Transport)
        .map(|mut items| {
            items.sort_by(|a, b| a.source.cmp(&b.source));
            items.dedup_by(|a, b| a.source == b.source);
            items
        });
        self.clear_if_transport_err(result).await
    }

    pub async fn fetch_blob(&self, sha256: &str) -> Result<Vec<u8>, KernelError> {
        let token = self.credential.bearer_token()?;
        fetch_verified_http_blob(&self.locator, &token, sha256, BLOB_TIMEOUT).await
    }
}
