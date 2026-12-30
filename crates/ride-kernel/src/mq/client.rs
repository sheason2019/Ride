//! Backend-agnostic one-shot MQ RPC client (`MqClient`), central probe/login
//! helpers, and reactive [`CentralPresenceWatcher`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::auth::{CentralEntry, PeerCredential, derive_remote_token, load_central_prefs};
use crate::foundation::{DEFAULT_PORT, KernelError, ModuleKey};
use crate::host::RidePaths;
use crate::host::lock::running_central_url;
use crate::locator::{local_locator, normalize_locator};

use super::http_server::fetch_verified_http_blob;
use super::protocol::{
    CENTRAL_NODE_SEG, ContributionData, ProbeReply, WireQueryMeta, fresh_connect_id,
};
use super::rpc_layer::MqRpcEndpoint;
use super::{MqBackend, default_mq_backend};

const ONESHOT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
pub const RPC_TIMEOUT: Duration = Duration::from_secs(180);
const BLOB_TIMEOUT: Duration = Duration::from_secs(180);
const LOCAL_KEY: &str = "__local__";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CentralPresence {
    Checking,
    Online,
    AuthRequired,
    Offline,
}

struct WatchedCentral {
    token: String,
    abort: AbortHandle,
}

impl Drop for WatchedCentral {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

pub struct CentralPresenceWatcher {
    paths: RidePaths,
    backend: Option<Arc<dyn MqBackend>>,
    statuses_tx: watch::Sender<BTreeMap<String, CentralPresence>>,
    reconnect_tx: watch::Sender<u64>,
    watchers: Mutex<HashMap<String, WatchedCentral>>,
}

impl CentralPresenceWatcher {
    pub fn new(paths: RidePaths) -> Self {
        Self::with_backend(paths, default_mq_backend().ok())
    }

    pub fn with_backend(paths: RidePaths, backend: Option<Arc<dyn MqBackend>>) -> Self {
        let initial = BTreeMap::from([(LOCAL_KEY.to_string(), CentralPresence::Online)]);
        let (statuses_tx, _) = watch::channel(initial);
        let (reconnect_tx, _) = watch::channel(0u64);
        Self {
            paths,
            backend,
            statuses_tx,
            reconnect_tx,
            watchers: Mutex::new(HashMap::new()),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<BTreeMap<String, CentralPresence>> {
        self.statuses_tx.subscribe()
    }

    pub fn snapshot(&self) -> BTreeMap<String, CentralPresence> {
        self.statuses_tx.borrow().clone()
    }

    pub fn reconnect_all(&self) {
        self.reconnect_tx.send_modify(|n| *n += 1);
    }

    pub fn sync_from_prefs(&self) {
        match load_central_prefs(self.paths.root()) {
            Ok(prefs) => self.sync_entries(&prefs.centrals),
            Err(err) => eprintln!("presence: failed to load central prefs: {err}"),
        }
    }

    pub fn sync_entries(&self, entries: &[CentralEntry]) {
        let mut active_keys = HashSet::new();
        let mut desired: Vec<(String, String, String)> = Vec::new();
        let mut invalid_keys: Vec<String> = Vec::new();

        for entry in entries {
            let raw_key = entry.url.clone();
            if !active_keys.insert(raw_key.clone()) {
                continue;
            }
            match normalize_locator(&entry.url) {
                Ok(normalized) => {
                    desired.push((raw_key, normalized, entry.token.trim().to_string()))
                }
                Err(_) => invalid_keys.push(raw_key),
            }
        }

        let mut guard = self.watchers.lock().unwrap_or_else(|e| e.into_inner());
        let valid_keys: HashSet<&str> = desired.iter().map(|(k, _, _)| k.as_str()).collect();
        guard.retain(|k, _| valid_keys.contains(k.as_str()));

        for key in &invalid_keys {
            set_presence_status(&self.statuses_tx, key, CentralPresence::Offline);
        }

        self.statuses_tx.send_if_modified(|map| {
            let before = map.len();
            map.retain(|k, _| k == LOCAL_KEY || active_keys.contains(k));
            let local_changed = map.insert(LOCAL_KEY.to_string(), CentralPresence::Online)
                != Some(CentralPresence::Online);
            local_changed || map.len() != before
        });

        let Some(backend) = self.backend.as_ref() else {
            for (raw_key, _, _) in desired {
                set_presence_status(&self.statuses_tx, &raw_key, CentralPresence::Offline);
            }
            return;
        };

        for (raw_key, normalized_url, token) in desired {
            let token_changed = match guard.get(&raw_key) {
                Some(existing) if existing.token == token => continue,
                Some(_) => {
                    guard.remove(&raw_key);
                    true
                }
                None => false,
            };
            self.statuses_tx.send_if_modified(|map| {
                if !token_changed && map.contains_key(&raw_key) {
                    false
                } else {
                    map.insert(raw_key.clone(), CentralPresence::Checking)
                        != Some(CentralPresence::Checking)
                }
            });
            let abort = tokio::spawn(backend.watch_central_presence(
                self.paths.clone(),
                raw_key.clone(),
                normalized_url,
                token.clone(),
                self.reconnect_tx.subscribe(),
                self.statuses_tx.clone(),
            ))
            .abort_handle();
            guard.insert(raw_key, WatchedCentral { token, abort });
        }
    }
}

pub(crate) fn set_presence_status(
    statuses_tx: &watch::Sender<BTreeMap<String, CentralPresence>>,
    key: &str,
    next: CentralPresence,
) {
    statuses_tx.send_if_modified(|map| {
        if map.get(key) == Some(&next) {
            false
        } else {
            map.insert(key.to_string(), next);
            true
        }
    });
}

pub async fn probe(locator: &str, token: Option<&str>) -> Result<ProbeReply, KernelError> {
    let backend = default_mq_backend()?;
    probe_with_backend(backend.as_ref(), locator, token).await
}

pub async fn probe_with_backend(
    backend: &dyn MqBackend,
    locator: &str,
    token: Option<&str>,
) -> Result<ProbeReply, KernelError> {
    let target = normalize_locator(locator).map_err(KernelError::Invalid)?;
    let default_paths = RidePaths::default();
    let credential = match token {
        Some(t) => PeerCredential::Token(Arc::from(t)),
        None => PeerCredential::key(&default_paths)
            .map_err(|err| KernelError::Unauthorized(err.to_string()))?,
    };
    let transport = backend
        .open_oneshot(&target, &credential, ONESHOT_CONNECT_TIMEOUT)
        .await?;
    let reply_seg = format!("probe-{}", fresh_connect_id());
    let endpoint = MqRpcEndpoint::new_client(Arc::clone(&transport), reply_seg)
        .await
        .map_err(KernelError::Transport)?;
    let result = endpoint.probe_ready(CENTRAL_NODE_SEG, AUTH_TIMEOUT).await;
    transport.close().await;
    result
}

pub async fn login(locator: &str, secret: &str) -> Result<String, KernelError> {
    let backend = default_mq_backend()?;
    login_with_backend(backend.as_ref(), locator, secret).await
}

pub async fn login_with_backend(
    backend: &dyn MqBackend,
    locator: &str,
    secret: &str,
) -> Result<String, KernelError> {
    let token =
        derive_remote_token(secret).map_err(|err| KernelError::Unauthorized(err.to_string()))?;
    let _ = probe_with_backend(backend, locator, Some(&token)).await?;
    Ok(token)
}

/// Short-lived authenticated MQ RPC client for CLI commands and host tooling.
pub struct MqClient {
    locator: String,
    credential: PeerCredential,
    backend: Option<Arc<dyn MqBackend>>,
    endpoint: tokio::sync::Mutex<Option<Arc<MqRpcEndpoint>>>,
}

impl MqClient {
    pub fn new(locator: impl Into<String>, credential: PeerCredential) -> Self {
        Self::with_backend(locator, credential, default_mq_backend().ok())
    }

    pub fn with_backend(
        locator: impl Into<String>,
        credential: PeerCredential,
        backend: Option<Arc<dyn MqBackend>>,
    ) -> Self {
        Self {
            locator: locator.into(),
            credential,
            backend,
            endpoint: tokio::sync::Mutex::new(None),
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

    async fn ensure_endpoint(&self) -> Result<Arc<MqRpcEndpoint>, KernelError> {
        let mut guard = self.endpoint.lock().await;
        if let Some(existing) = guard.as_ref()
            && !existing.transport().is_closed()
        {
            return Ok(Arc::clone(existing));
        }
        let backend = self.backend.as_ref().ok_or_else(|| {
            KernelError::Unavailable("no MQ backend configured for MqClient".into())
        })?;
        let transport = backend
            .open_oneshot(&self.locator, &self.credential, ONESHOT_CONNECT_TIMEOUT)
            .await?;
        let reply_seg = format!("cli-{}", fresh_connect_id());
        let ep = MqRpcEndpoint::new_client(transport, reply_seg)
            .await
            .map_err(KernelError::Transport)?;
        // Confirm bidirectional subscription routing is live on fresh connections.
        if let Err(err) = ep
            .probe_ready(CENTRAL_NODE_SEG, ONESHOT_CONNECT_TIMEOUT)
            .await
        {
            ep.transport().close().await;
            return Err(err);
        }
        *guard = Some(Arc::clone(&ep));
        Ok(ep)
    }

    async fn clear_if_transport_err<T>(
        &self,
        result: Result<T, KernelError>,
    ) -> Result<T, KernelError> {
        if matches!(result, Err(KernelError::Transport(_)))
            && let Some(old) = self.endpoint.lock().await.take()
        {
            old.transport().close().await;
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
        let ep = self.ensure_endpoint().await?;
        let caller = ModuleKey::host("cli");
        let meta = WireQueryMeta {
            peer_uid: Some("cli".to_string()),
            caller: Some(caller.as_str().to_string()),
            call_chain: vec![caller.as_str().to_string()],
            target: target.map(str::to_string),
            allow_draining: false,
            timeout_ms: u64::try_from(timeout.as_millis()).ok(),
        };
        let result = ep
            .request_unary(CENTRAL_NODE_SEG, channel, payload, meta, timeout)
            .await;
        self.clear_if_transport_err(result).await
    }

    pub async fn gather(
        &self,
        channel: &str,
        payload: Vec<u8>,
        timeout: Duration,
    ) -> Result<Vec<ContributionData>, KernelError> {
        let ep = self.ensure_endpoint().await?;
        let caller = ModuleKey::host("cli");
        let meta = WireQueryMeta {
            peer_uid: Some("cli".to_string()),
            caller: Some(caller.as_str().to_string()),
            call_chain: vec![caller.as_str().to_string()],
            target: None,
            allow_draining: false,
            timeout_ms: Some(
                u64::try_from(timeout.as_millis())
                    .map_err(|_| KernelError::invalid("gather timeout_ms overflows u64"))?,
            ),
        };
        let result = ep
            .gather(
                CENTRAL_NODE_SEG,
                channel,
                payload,
                meta,
                timeout.saturating_add(Duration::from_millis(500)),
            )
            .await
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
