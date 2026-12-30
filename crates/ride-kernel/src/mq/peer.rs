//! Peer-side MQ session supervisor managing transport link monitoring,
//! bidirectional readiness probes, automatic reconnect, embedded Central
//! takeover, and Bearer-authenticated HTTP blob fetches.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::{Notify, watch};
use tokio::task::AbortHandle;

use crate::auth::PeerCredential;
use crate::foundation::{KernelError, LINK_UP_CHANNEL, ModuleKey};
use crate::locator::locator_is_loopback;
use crate::wasm::{Bus, PublishOptions};

use super::http_server::fetch_verified_http_blob;
use super::protocol::{CENTRAL_NODE_SEG, PublishTarget};
use super::{
    MqBackend, MqLink, MqTransport, OpenedPeerMq, PeerTransportEvent, PeerTransportWatcher,
    default_mq_backend,
};

pub(crate) type TakeoverHook = Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;

const LINK_WAIT_TIMEOUT: Duration = Duration::from_secs(15);
const BLOB_TIMEOUT: Duration = Duration::from_secs(180);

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

pub struct MqPeer {
    transport: Option<Arc<dyn MqTransport>>,
    watcher: Option<Arc<dyn PeerTransportWatcher>>,
    locator: String,
    credential: PeerCredential,
    peer_uid: String,
    takeover: Option<TakeoverHook>,
    linked_tx: watch::Sender<bool>,
    error_tx: watch::Sender<Option<KernelError>>,
    reconnect_notify: Arc<Notify>,
    tasks: Mutex<PeerTasks>,
}

impl MqPeer {
    /// Opens the single peer MQ transport before `Bus` is constructed.
    pub async fn open_session(
        locator: &str,
        credential: &PeerCredential,
    ) -> Result<OpenedPeerMq, String> {
        let backend = default_mq_backend().map_err(|err| err.to_string())?;
        Self::open_session_with(backend.as_ref(), locator, credential).await
    }

    pub async fn open_session_with(
        backend: &dyn MqBackend,
        locator: &str,
        credential: &PeerCredential,
    ) -> Result<OpenedPeerMq, String> {
        backend.open_peer(locator, credential).await
    }

    pub async fn attach(
        bus: Bus,
        opened: OpenedPeerMq,
        peer_uid: String,
        takeover: Option<TakeoverHook>,
    ) -> Arc<Self> {
        let initial_err = opened.initial_err;
        let (linked_tx, _) = watch::channel(false);
        let (error_tx, _) = watch::channel(initial_err.clone());
        let peer = Arc::new(Self {
            transport: opened.transport,
            watcher: opened.watcher,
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
        let link: Arc<dyn MqLink> = peer.clone();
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
        if let Some(transport) = &self.transport {
            transport.close().await;
        }
    }

    async fn current_epoch(&self) -> Option<String> {
        match &self.watcher {
            Some(watcher) => watcher.current_epoch().await,
            None => None,
        }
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
                    trace_id: None,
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

pub(crate) fn is_terminal_probe_error(err: &KernelError) -> bool {
    !matches!(
        err,
        KernelError::Timeout(_) | KernelError::Unavailable(_) | KernelError::Transport(_)
    )
}

fn spawn_supervisor(peer: Arc<MqPeer>, bus: Bus, initial_err: Option<KernelError>) -> AbortHandle {
    tokio::spawn(async move {
        if let Some(err) = initial_err {
            peer.report_error(err);
            return;
        }
        let Some(watcher) = peer.watcher.clone() else {
            return;
        };
        let Some(rpc) = bus.rpc_endpoint() else {
            return;
        };
        if peer.current_epoch().await.is_none() {
            maybe_takeover_embedded(&peer).await;
        }
        let mut connected_epoch: Option<String> = None;
        loop {
            match peer.current_epoch().await {
                None => {
                    connected_epoch = None;
                    if peer.mark_disconnected() {
                        maybe_takeover_embedded(&peer).await;
                    }
                }
                Some(epoch) if !peer.is_linked() || connected_epoch.as_deref() != Some(&epoch) => {
                    if peer
                        .last_error()
                        .as_ref()
                        .is_some_and(is_terminal_probe_error)
                    {
                        connected_epoch = None;
                    } else {
                        if peer.is_linked() {
                            peer.mark_disconnected();
                        }
                        // Verify Central's MQ RPC subscriptions are actually
                        // bidirectional before advertising `linked = true`.
                        match rpc
                            .probe_ready(CENTRAL_NODE_SEG, Duration::from_secs(2))
                            .await
                        {
                            Ok(_) => {
                                if let Some(live_epoch) = peer.current_epoch().await {
                                    connected_epoch = Some(live_epoch);
                                    peer.mark_connected(&bus).await;
                                }
                            }
                            Err(err) if is_terminal_probe_error(&err) => {
                                connected_epoch = None;
                                peer.report_error(err);
                            }
                            Err(err) => {
                                connected_epoch = None;
                                eprintln!(
                                    "warning: peer central readiness probe failed (will retry): {err}"
                                );
                            }
                        }
                    }
                }
                Some(_) => {}
            }
            let retry_unverified = peer.current_epoch().await.is_some()
                && !peer.is_linked()
                && !peer
                    .last_error()
                    .as_ref()
                    .is_some_and(is_terminal_probe_error);
            tokio::select! {
                ev = watcher.recv_event() => match ev {
                    Some(PeerTransportEvent::Disconnected) => {
                        connected_epoch = None;
                        let was_linked = peer.mark_disconnected();
                        peer.error_tx.send_if_modified(|err| {
                            let clear = err.as_ref().is_some_and(|e| {
                                is_terminal_probe_error(e) && !e.is_unauthorized()
                            });
                            if clear {
                                *err = None;
                            }
                            clear
                        });
                        if was_linked && peer.current_epoch().await.is_none() {
                            maybe_takeover_embedded(&peer).await;
                        }
                    }
                    Some(PeerTransportEvent::Connected) => {}
                    None => break,
                },
                _ = peer.reconnect_notify.notified() => {
                    if !peer.is_linked() {
                        connected_epoch = None;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(500)), if retry_unverified => {}
            }
        }
    })
    .abort_handle()
}

impl MqLink for MqPeer {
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

    fn wait_linked(&self, timeout: Duration) -> BoxFuture<'_, Result<(), KernelError>> {
        Box::pin(self.wait_linked(timeout))
    }
}

async fn maybe_takeover_embedded(peer: &MqPeer) {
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
    use crate::mq::rpc_layer::test_broker::InMemoryMqBroker;
    use crate::mq::rpc_layer::{MqRpcEndpoint, RpcInboundReply};

    struct StaticWatcher {
        epoch: Arc<Mutex<Option<String>>>,
        tx: tokio::sync::mpsc::UnboundedSender<PeerTransportEvent>,
        rx: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<PeerTransportEvent>>,
    }

    impl StaticWatcher {
        fn new(epoch: Option<&str>) -> Self {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            Self {
                epoch: Arc::new(Mutex::new(epoch.map(str::to_string))),
                tx,
                rx: tokio::sync::Mutex::new(rx),
            }
        }
    }

    impl PeerTransportWatcher for StaticWatcher {
        fn current_epoch(&self) -> BoxFuture<'_, Option<String>> {
            let val = self.epoch.lock().unwrap().clone();
            Box::pin(async move { val })
        }

        fn recv_event(&self) -> BoxFuture<'_, Option<PeerTransportEvent>> {
            Box::pin(async { self.rx.lock().await.recv().await })
        }
    }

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
        let paths = crate::host::RidePaths::new(tmp.path());
        let cred = PeerCredential::key(&paths).unwrap();

        let broker = InMemoryMqBroker::default();
        let central_mq: Arc<dyn MqTransport> = broker.connect();
        let peer_mq: Arc<dyn MqTransport> = broker.connect();

        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let _central_rpc = MqRpcEndpoint::new_node(
            Arc::clone(&central_mq),
            CENTRAL_NODE_SEG.to_string(),
            Arc::new(move |_req| {
                let hits_c = Arc::clone(&hits_c);
                Box::pin(async move {
                    hits_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    RpcInboundReply::Unary(Ok(b"{not-json".to_vec()))
                })
            }),
        )
        .await
        .unwrap();

        let watcher = Arc::new(StaticWatcher::new(Some("epoch-1")));
        let _keep_tx = watcher.tx.clone();
        let orch = crate::wasm::Orchestrator::with_mq(
            crate::wasm::NodeRole::Peer,
            Arc::clone(&peer_mq),
            crate::mq::protocol::peer_node_seg("node-bad@00001111"),
            "00001111".into(),
        )
        .await
        .unwrap();
        let peer = MqPeer::attach(
            orch.bus(),
            OpenedPeerMq {
                transport: Some(peer_mq),
                watcher: Some(watcher),
                initial_err: None,
                locator: "http://127.0.0.1:17433".into(),
                credential: cred,
            },
            "node-bad@00001111".into(),
            None,
        )
        .await;

        let mut errs = peer.error_watch();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while peer.last_error().is_none() && tokio::time::Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            let _ = tokio::time::timeout(rem, errs.changed()).await;
        }
        let err = peer
            .last_error()
            .expect("terminal malformed probe reply must be surfaced");
        assert!(matches!(err, KernelError::Internal(_)), "got {err:?}");
        assert!(!peer.is_linked());

        let count_after_err = hits.load(std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            count_after_err,
            "supervisor must stop 500ms probe polling after terminal error"
        );

        peer.shutdown().await;
    }
}
