//! Peer-side Zenoh client managing TLS 1.3 + `auth_usrpwd` link monitoring,
//! machine liveliness token, automatic reconnect, and CAS blob fetches.
//! `Bus` owns the single `zenoh::Session` for RPC, gather, pub/sub, and liveliness.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, watch};
use tokio::task::AbortHandle;
use zenoh::liveliness::LivelinessToken;
use zenoh::sample::SampleKind;

use super::locator::{locator_is_loopback, normalize_locator};
use super::protocol::{
    MachineIdentity, build_client_config, classify_zenoh_connect_error, encode_seg,
    fetch_verified_blob, guest_liveliness_key,
};
use crate::auth::ClientCredential;
use crate::host::RidePaths;
use crate::wasm::{
    Bus, KernelError, LINK_UP_CHANNEL, ModuleKey, PublishOptions, PublishTarget, ZenohGuard,
};

const LINK_WAIT_TIMEOUT: Duration = Duration::from_secs(15);
const BLOB_TIMEOUT: Duration = Duration::from_secs(180);
const RETRY_INIT_MS: u64 = 250;
const RETRY_MAX_MS: u64 = 4_000;

pub struct OpenedPeerSession {
    pub session: Option<zenoh::Session>,
    pub initial_err: Option<KernelError>,
    pub locator: String,
}

struct PeerTasks {
    handles: Vec<AbortHandle>,
}

impl Drop for PeerTasks {
    fn drop(&mut self) {
        for handle in self.handles.drain(..) {
            handle.abort();
        }
    }
}

pub struct ZenohPeer {
    session: Option<ZenohGuard<zenoh::Session>>,
    locator: String,
    peer_uid: String,
    takeover_paths: Option<RidePaths>,
    token: Mutex<Option<ZenohGuard<LivelinessToken>>>,
    linked_tx: watch::Sender<bool>,
    error_tx: watch::Sender<Option<KernelError>>,
    reconnect_notify: Arc<Notify>,
    tasks: Mutex<PeerTasks>,
}

impl ZenohPeer {
    /// Opens the single client `zenoh::Session` for a Peer node before `Bus` is constructed.
    ///
    /// Probes once with `exit_on_failure = true` so invalid credentials surface as
    /// `KernelError::Unauthorized` immediately; if the daemon is merely offline,
    /// opens a background-retrying client session (`exit_on_failure = false`) so
    /// Zenoh automatically connects once the daemon (or embedded takeover) boots.
    pub async fn open_session(
        locator: &str,
        credential: &ClientCredential,
    ) -> Result<OpenedPeerSession, String> {
        let normalized = normalize_locator(locator)?;
        let tls = match credential.client_tls_auth() {
            Ok(tls) => tls,
            Err(err) => {
                return Ok(OpenedPeerSession {
                    session: None,
                    initial_err: Some(err),
                    locator: normalized,
                });
            }
        };
        let cfg_probe =
            build_client_config(&normalized, &tls, 0, true, RETRY_INIT_MS, RETRY_MAX_MS)?;
        match zenoh::open(cfg_probe).await {
            Ok(session) => Ok(OpenedPeerSession {
                session: Some(session),
                initial_err: None,
                locator: normalized,
            }),
            Err(err) => {
                let classified = classify_zenoh_connect_error(&normalized, &err.to_string()).await;
                if classified.is_unauthorized() {
                    return Ok(OpenedPeerSession {
                        session: None,
                        initial_err: Some(classified),
                        locator: normalized,
                    });
                }
                let cfg_bg =
                    build_client_config(&normalized, &tls, 0, false, RETRY_INIT_MS, RETRY_MAX_MS)?;
                let session = zenoh::open(cfg_bg).await.ok();
                Ok(OpenedPeerSession {
                    session,
                    initial_err: None,
                    locator: normalized,
                })
            }
        }
    }

    pub async fn attach(
        bus: Bus,
        opened: OpenedPeerSession,
        peer_uid: String,
        machine: Option<MachineIdentity>,
        takeover_paths: Option<RidePaths>,
    ) -> Arc<Self> {
        let initial_err = opened.initial_err;
        let (linked_tx, _) = watch::channel(false);
        let (error_tx, _) = watch::channel(initial_err.clone());
        let peer = Arc::new(Self {
            session: opened.session.map(ZenohGuard::new),
            locator: opened.locator,
            peer_uid,
            takeover_paths,
            token: Mutex::new(None),
            linked_tx,
            error_tx,
            reconnect_notify: Arc::new(Notify::new()),
            tasks: Mutex::new(PeerTasks {
                handles: Vec::new(),
            }),
        });
        bus.attach_peer(&peer);
        let sup = spawn_supervisor(Arc::clone(&peer), bus, machine, initial_err);
        peer.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .handles
            .push(sup);
        peer
    }

    pub fn locator(&self) -> &str {
        &self.locator
    }

    pub(crate) fn current_session(&self) -> Option<zenoh::Session> {
        self.session.as_ref().map(|guard| (**guard).clone())
    }

    pub fn peer_uid(&self) -> &str {
        &self.peer_uid
    }

    pub fn is_linked(&self) -> bool {
        *self.linked_tx.borrow()
    }

    pub(crate) fn linked_watch(&self) -> watch::Receiver<bool> {
        self.linked_tx.subscribe()
    }

    pub(crate) fn error_watch(&self) -> watch::Receiver<Option<KernelError>> {
        self.error_tx.subscribe()
    }

    pub fn last_error(&self) -> Option<KernelError> {
        self.error_tx.borrow().clone()
    }

    pub async fn wait_linked(&self, timeout: Duration) -> Result<(), KernelError> {
        if self.is_linked() {
            return Ok(());
        }
        if let Some(err) = self.last_error()
            && err.is_unauthorized()
        {
            return Err(err);
        }
        let mut linked = self.linked_tx.subscribe();
        let mut errors = self.error_tx.subscribe();
        let wait = async {
            loop {
                if *linked.borrow() {
                    return Ok(());
                }
                if let Some(err) = errors.borrow().clone()
                    && err.is_unauthorized()
                {
                    return Err(err);
                }
                tokio::select! {
                    res = linked.changed() => {
                        if res.is_err() {
                            return Err(KernelError::Unavailable("the daemon link closed".into()));
                        }
                    }
                    res = errors.changed() => {
                        if res.is_err() {
                            return Err(KernelError::Unavailable("the daemon link closed".into()));
                        }
                    }
                }
            }
        };
        tokio::time::timeout(timeout, wait)
            .await
            .unwrap_or_else(|_| {
                Err(self.last_error().unwrap_or_else(|| {
                    KernelError::Unavailable("the daemon link is not open yet".into())
                }))
            })
    }

    pub fn reconnect(&self) {
        self.error_tx.send_if_modified(|err| {
            let clear = !err.as_ref().is_some_and(KernelError::is_unauthorized);
            if clear && err.is_some() {
                *err = None;
                true
            } else {
                false
            }
        });
        self.reconnect_notify.notify_one();
    }

    pub async fn fetch_blob(&self, sha256: &str) -> Result<Vec<u8>, KernelError> {
        self.wait_linked(LINK_WAIT_TIMEOUT).await?;
        let session = self
            .current_session()
            .ok_or_else(|| KernelError::Unavailable("peer link is offline".into()))?;
        fetch_verified_blob(&session, sha256, BLOB_TIMEOUT).await
    }

    pub async fn shutdown(&self) {
        let handles =
            std::mem::take(&mut self.tasks.lock().unwrap_or_else(|e| e.into_inner()).handles);
        for handle in handles {
            handle.abort();
        }
        *self.token.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.linked_tx.send_replace(false);
        if let Some(guard) = &self.session {
            let _ = guard.close().await;
        }
    }

    async fn has_router(&self) -> bool {
        let Some(session) = self.current_session() else {
            return false;
        };
        session.info().routers_zid().await.next().is_some()
    }

    async fn publish_link_event(&self, bus: &Bus, channel: &str, payload: Vec<u8>) {
        let _ = bus
            .publish_from(
                ModuleKey::host("kernel"),
                Some(self.peer_uid.clone()),
                channel,
                payload,
                PublishOptions {
                    target: PublishTarget::Local,
                    ordering_key: Some(self.peer_uid.clone()),
                    ..Default::default()
                },
            )
            .await;
    }

    fn report_error(&self, err: KernelError) {
        self.error_tx.send_replace(Some(err));
    }

    async fn mark_connected(
        &self,
        bus: &Bus,
        machine: Option<&MachineIdentity>,
    ) -> Result<(), KernelError> {
        let session = self
            .current_session()
            .ok_or_else(|| KernelError::Unavailable("peer link is offline".into()))?;
        let token = if let Some(identity) = machine {
            let encoded = serde_json::to_string(identity)
                .map_err(|err| KernelError::internal(err.to_string()))?;
            let key = guest_liveliness_key(
                &self.peer_uid,
                "host/peer",
                &format!("host/kernel#machines/{}", encode_seg(&encoded)),
            )
            .map_err(KernelError::invalid)?;
            Some(ZenohGuard::new(
                session
                    .liveliness()
                    .declare_token(key)
                    .await
                    .map_err(|err| KernelError::Transport(err.to_string()))?,
            ))
        } else {
            None
        };
        *self.token.lock().unwrap_or_else(|e| e.into_inner()) = token;
        self.error_tx.send_replace(None);
        self.linked_tx.send_replace(true);
        self.publish_link_event(bus, LINK_UP_CHANNEL, Vec::new())
            .await;
        Ok(())
    }

    fn mark_disconnected(&self) -> bool {
        *self.token.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.linked_tx.send_replace(false)
    }
}

fn spawn_supervisor(
    peer: Arc<ZenohPeer>,
    bus: Bus,
    machine: Option<MachineIdentity>,
    initial_err: Option<KernelError>,
) -> AbortHandle {
    tokio::spawn(async move {
        if let Some(err) = initial_err {
            peer.report_error(err);
            return;
        }
        let Some(session) = peer.current_session() else {
            return;
        };
        if !peer.has_router().await {
            maybe_takeover_embedded(&peer).await;
        }
        let Ok(events) = session
            .info()
            .transport_events_listener()
            .history(true)
            .with(flume::bounded(64))
            .await
        else {
            return;
        };
        loop {
            if peer.has_router().await && !peer.is_linked() {
                if let Err(err) = peer.mark_connected(&bus, machine.as_ref()).await {
                    peer.report_error(err);
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                        _ = peer.reconnect_notify.notified() => {}
                    }
                    continue;
                }
            } else if !peer.has_router().await && peer.mark_disconnected() {
                maybe_takeover_embedded(&peer).await;
            }
            tokio::select! {
                ev = events.recv_async() => match ev {
                    Ok(event) if event.kind() == SampleKind::Delete => {
                        if !peer.has_router().await {
                            peer.mark_disconnected();
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                },
                _ = peer.reconnect_notify.notified() => {}
            }
        }
    })
    .abort_handle()
}

async fn maybe_takeover_embedded(peer: &ZenohPeer) {
    if !locator_is_loopback(&peer.locator) {
        return;
    }
    let Some(paths) = &peer.takeover_paths else {
        return;
    };
    if crate::runtime::KernelRuntime::running_daemon_url(paths).is_some() {
        return;
    }
    if crate::runtime::KernelRuntime::last_daemon_port(paths)
        .is_some_and(|p| !peer.locator.ends_with(&format!(":{p}")))
    {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    if !peer.has_router().await {
        let _ = crate::runtime::KernelRuntime::ensure_embedded_in(paths).await;
    }
}
