//! Peer-side Zenoh session managing `/zenoh` WebSocket tunnel, `auth_usrpwd`
//! link monitoring, automatic reconnect, and Bearer-authenticated HTTP blob fetches.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, watch};
use tokio::task::AbortHandle;
use zenoh::sample::SampleKind;

use futures::future::BoxFuture;

use crate::auth::PeerCredential;
use crate::foundation::{KernelError, LINK_UP_CHANNEL, ModuleKey};
use crate::locator::{locator_is_loopback, normalize_locator};
use crate::wasm::{Bus, PublishOptions};
use crate::zenoh_proto::{
    NetworkLink, PublishTarget, ZenohGuard, build_peer_config, classify_zenoh_connect_error,
};

use super::ws_tunnel::{WsZenohTunnel, fetch_verified_http_blob};

pub(crate) type TakeoverHook = Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;

const LINK_WAIT_TIMEOUT: Duration = Duration::from_secs(15);
const BLOB_TIMEOUT: Duration = Duration::from_secs(180);
const RETRY_INIT_MS: u64 = 250;
const LOOPBACK_RETRY_MAX_MS: u64 = 500;
const RETRY_MAX_MS: u64 = 4_000;

pub struct OpenedPeerSession {
    pub session: Option<zenoh::Session>,
    pub initial_err: Option<KernelError>,
    pub locator: String,
    pub credential: PeerCredential,
    tunnel: Option<WsZenohTunnel>,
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
    _tunnel: Option<WsZenohTunnel>,
    locator: String,
    credential: PeerCredential,
    peer_uid: String,
    takeover: Option<TakeoverHook>,
    linked_tx: watch::Sender<bool>,
    error_tx: watch::Sender<Option<KernelError>>,
    reconnect_notify: Arc<Notify>,
    tasks: Mutex<PeerTasks>,
}

impl ZenohPeer {
    /// Opens the single peer `zenoh::Session` for a Peer node over a local
    /// `/zenoh` WebSocket tunnel before `Bus` is constructed.
    pub async fn open_session(
        locator: &str,
        credential: &PeerCredential,
    ) -> Result<OpenedPeerSession, String> {
        let normalized = normalize_locator(locator)?;
        let auth = match credential.peer_auth() {
            Ok(auth) => auth,
            Err(err) => {
                return Ok(OpenedPeerSession {
                    session: None,
                    initial_err: Some(err),
                    locator: normalized,
                    credential: credential.clone(),
                    tunnel: None,
                });
            }
        };
        let bearer_token = match credential.bearer_token() {
            Ok(token) => token,
            Err(err) => {
                return Ok(OpenedPeerSession {
                    session: None,
                    initial_err: Some(err),
                    locator: normalized,
                    credential: credential.clone(),
                    tunnel: None,
                });
            }
        };
        let tunnel = WsZenohTunnel::start(&normalized, bearer_token).await?;
        let retry_max_ms = if locator_is_loopback(&normalized) {
            LOOPBACK_RETRY_MAX_MS
        } else {
            RETRY_MAX_MS
        };
        let cfg_probe = build_peer_config(
            tunnel.local_locator(),
            &auth,
            0,
            true,
            RETRY_INIT_MS,
            retry_max_ms,
        )?;
        match zenoh::open(cfg_probe).await {
            Ok(session) => Ok(OpenedPeerSession {
                session: Some(session),
                initial_err: None,
                locator: normalized,
                credential: credential.clone(),
                tunnel: Some(tunnel),
            }),
            Err(err) => {
                let classified = classify_zenoh_connect_error(
                    &normalized,
                    &err.to_string(),
                    tunnel.last_http_status(),
                )
                .await;
                if classified.is_unauthorized() {
                    return Ok(OpenedPeerSession {
                        session: None,
                        initial_err: Some(classified),
                        locator: normalized,
                        credential: credential.clone(),
                        tunnel: None,
                    });
                }
                let cfg_bg = build_peer_config(
                    tunnel.local_locator(),
                    &auth,
                    0,
                    false,
                    RETRY_INIT_MS,
                    retry_max_ms,
                )?;
                let session = zenoh::open(cfg_bg).await.ok();
                Ok(OpenedPeerSession {
                    session,
                    initial_err: None,
                    locator: normalized,
                    credential: credential.clone(),
                    tunnel: Some(tunnel),
                })
            }
        }
    }

    pub async fn attach(
        bus: Bus,
        opened: OpenedPeerSession,
        peer_uid: String,
        takeover: Option<TakeoverHook>,
    ) -> Arc<Self> {
        let initial_err = opened.initial_err;
        let (linked_tx, _) = watch::channel(false);
        let (error_tx, _) = watch::channel(initial_err.clone());
        let peer = Arc::new(Self {
            session: opened.session.map(ZenohGuard::new),
            _tunnel: opened.tunnel,
            locator: opened.locator,
            credential: opened.credential,
            peer_uid,
            takeover,
            linked_tx,
            error_tx,
            reconnect_notify: Arc::new(Notify::new()),
            tasks: Mutex::new(PeerTasks {
                handles: Vec::new(),
            }),
        });
        let link: Arc<dyn NetworkLink> = peer.clone();
        bus.attach_link(Arc::downgrade(&link));
        let sup = spawn_supervisor(Arc::clone(&peer), bus, initial_err);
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
                            return Err(KernelError::Unavailable("the central link closed".into()));
                        }
                    }
                    res = errors.changed() => {
                        if res.is_err() {
                            return Err(KernelError::Unavailable("the central link closed".into()));
                        }
                    }
                }
            }
        };
        tokio::time::timeout(timeout, wait)
            .await
            .unwrap_or_else(|_| {
                Err(self.last_error().unwrap_or_else(|| {
                    KernelError::Unavailable("the central link is not open yet".into())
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
        let token = self.credential.bearer_token()?;
        fetch_verified_http_blob(&self.locator, &token, sha256, BLOB_TIMEOUT).await
    }

    pub async fn shutdown(&self) {
        let handles =
            std::mem::take(&mut self.tasks.lock().unwrap_or_else(|e| e.into_inner()).handles);
        for handle in handles {
            handle.abort();
        }
        self.linked_tx.send_replace(false);
        if let Some(guard) = &self.session {
            let _ = guard.close().await;
        }
    }

    async fn router_zid(&self) -> Option<zenoh::session::ZenohId> {
        let session = self.current_session()?;
        session.info().routers_zid().await.next()
    }

    async fn has_router(&self) -> bool {
        self.router_zid().await.is_some()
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

    async fn mark_connected(&self, bus: &Bus) {
        self.error_tx.send_replace(None);
        self.linked_tx.send_replace(true);
        self.publish_link_event(bus, LINK_UP_CHANNEL, Vec::new())
            .await;
    }

    fn mark_disconnected(&self) -> bool {
        self.linked_tx.send_replace(false)
    }
}

fn is_terminal_probe_error(err: &KernelError) -> bool {
    !matches!(
        err,
        KernelError::Timeout(_) | KernelError::Unavailable(_) | KernelError::Transport(_)
    )
}

fn spawn_supervisor(
    peer: Arc<ZenohPeer>,
    bus: Bus,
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
        let mut connected_router: Option<zenoh::session::ZenohId> = None;
        loop {
            match peer.router_zid().await {
                None => {
                    connected_router = None;
                    if peer.mark_disconnected() {
                        maybe_takeover_embedded(&peer).await;
                    }
                }
                Some(zid) if !peer.is_linked() || connected_router != Some(zid) => {
                    if peer
                        .last_error()
                        .as_ref()
                        .is_some_and(is_terminal_probe_error)
                    {
                        connected_router = None;
                    } else {
                        if peer.is_linked() {
                            peer.mark_disconnected();
                        }
                        // Verify Central's queryables are actually routable over this
                        // transport before advertising `linked = true`, avoiding
                        // post-OpenAck 0-reply races in Zenoh 1.10.
                        match crate::zenoh_proto::query_info_ready(&session, Duration::from_secs(2))
                            .await
                        {
                            Ok(_) => {
                                if let Some(live_zid) = peer.router_zid().await {
                                    connected_router = Some(live_zid);
                                    peer.mark_connected(&bus).await;
                                }
                            }
                            Err(err) if is_terminal_probe_error(&err) => {
                                connected_router = None;
                                peer.report_error(err);
                            }
                            Err(err) => {
                                connected_router = None;
                                eprintln!(
                                    "warning: peer central readiness probe failed (will retry): {err}"
                                );
                            }
                        }
                    }
                }
                Some(_) => {}
            }
            let retry_unverified = peer.router_zid().await.is_some()
                && !peer.is_linked()
                && !peer
                    .last_error()
                    .as_ref()
                    .is_some_and(is_terminal_probe_error);
            tokio::select! {
                ev = events.recv_async() => match ev {
                    Ok(event) if event.kind() == SampleKind::Delete => {
                        connected_router = None;
                        let was_linked = peer.mark_disconnected();
                        // Clear non-auth terminal errors when the router disconnects so a
                        // restarted/fixed Central is probed automatically.
                        peer.error_tx.send_if_modified(|err| {
                            let clear = err.as_ref().is_some_and(|e| {
                                is_terminal_probe_error(e) && !e.is_unauthorized()
                            });
                            if clear {
                                *err = None;
                            }
                            clear
                        });
                        if was_linked && peer.router_zid().await.is_none() {
                            maybe_takeover_embedded(&peer).await;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                },
                _ = peer.reconnect_notify.notified() => {
                    if !peer.is_linked() {
                        connected_router = None;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(500)), if retry_unverified => {}
            }
        }
    })
    .abort_handle()
}

impl NetworkLink for ZenohPeer {
    fn is_central(&self) -> bool {
        false
    }

    fn peer_uid(&self) -> Option<&str> {
        Some(&self.peer_uid)
    }

    fn is_linked(&self) -> bool {
        self.is_linked()
    }

    fn linked_watch(&self) -> Option<watch::Receiver<bool>> {
        Some(self.linked_watch())
    }

    fn session(&self) -> Option<zenoh::Session> {
        self.current_session()
    }

    fn wait_linked(&self, timeout: Duration) -> BoxFuture<'_, Result<(), KernelError>> {
        Box::pin(self.wait_linked(timeout))
    }
}

async fn maybe_takeover_embedded(peer: &ZenohPeer) {
    if !locator_is_loopback(&peer.locator) {
        return;
    }
    let Some(hook) = &peer.takeover else {
        return;
    };
    hook(peer.locator.clone()).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AuthGate;
    use crate::host::RidePaths;
    use crate::zenoh_proto::{KEY_INFO, build_router_config, reply_ok_bytes, spawn_queryable};

    #[test]
    fn terminal_probe_error_classification() {
        assert!(!is_terminal_probe_error(&KernelError::Timeout("t".into())));
        assert!(!is_terminal_probe_error(&KernelError::Unavailable(
            "u".into()
        )));
        assert!(!is_terminal_probe_error(&KernelError::Transport(
            "x".into()
        )));
        assert!(is_terminal_probe_error(&KernelError::Unauthorized(
            "auth".into()
        )));
        assert!(is_terminal_probe_error(&KernelError::Internal(
            "bad json".into()
        )));
        assert!(is_terminal_probe_error(&KernelError::Invalid(
            "bad req".into()
        )));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn supervisor_reports_terminal_probe_error_and_stops_retry_polling() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let auth = AuthGate::open(&paths).unwrap();
        let cred = PeerCredential::key(&paths).unwrap();
        let router_auth = auth.router_auth().unwrap();

        let (listeners, bound) = crate::zenoh_net::http_server::bind_http_listeners(
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .await
        .unwrap();
        let ws_addr =
            crate::locator::allocate_bind_addr(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
                .unwrap();
        let rcfg = build_router_config(&[format!("ws/{ws_addr}")], &router_auth).unwrap();
        let rsession = zenoh::open(rcfg).await.unwrap();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let q_abort = spawn_queryable(&rsession, KEY_INFO, move |query| {
            let hits_c = Arc::clone(&hits_c);
            async move {
                hits_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                reply_ok_bytes(&query, b"{not-json".to_vec()).await;
            }
        })
        .await
        .unwrap();
        let http = crate::zenoh_net::http_server::KernelHttpServer::spawn(
            listeners,
            crate::zenoh_net::http_server::GatewayMode::Central(
                crate::zenoh_net::http_server::CentralApex {
                    auth,
                    internal_zenoh_ws_url: format!("ws://{ws_addr}"),
                    read_blob: Arc::new(|_| Ok(None)),
                },
            ),
            Arc::new(|_| None),
        );
        let url = crate::locator::socket_addr_to_locator(bound);
        let opened = ZenohPeer::open_session(&url, &cred).await.unwrap();
        let orch = crate::wasm::Orchestrator::for_role(crate::wasm::NodeRole::Peer);
        let peer = ZenohPeer::attach(orch.bus(), opened, "node-bad@00001111".into(), None).await;

        let mut errs = peer.error_watch();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while peer.last_error().is_none() && tokio::time::Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            let _ = tokio::time::timeout(rem, errs.changed()).await;
        }
        let err = peer
            .last_error()
            .expect("terminal malformed KEY_INFO error must be surfaced");
        assert!(matches!(err, KernelError::Internal(_)), "got {err:?}");
        assert!(!peer.is_linked());

        let count_after_err = hits.load(std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            count_after_err,
            "supervisor must stop 500ms KEY_INFO polling after terminal error"
        );

        peer.shutdown().await;
        q_abort.abort();
        drop(http);
        let _ = rsession.close().await;
    }
}
