//! Backend-agnostic message queue abstraction (4 universal primitives:
//! `publish`, `subscribe`, `declare_liveliness`, `subscribe_liveliness`),
//! unified Pub/Sub RPC/Stream/Gather protocol, HTTP gateway, and pluggable
//! MQ backends (with Zenoh as the default implementation behind `mq-zenoh`).

pub mod central;
pub mod client;
pub mod http_server;
pub mod peer;
pub mod protocol;
pub mod rpc_layer;
#[cfg(feature = "mq-zenoh")]
pub mod zenoh;

pub use crate::locator;

use std::any::Any;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::auth::{AuthGate, PeerCredential};
use crate::foundation::KernelError;
use crate::host::RidePaths;

pub use crate::locator::{
    DEFAULT_IP_DNS_DOMAIN, allocate_bind_addr, connectable_http_url, extract_module_subdomain,
    local_locator, locator_is_loopback, module_origin_url, mq_ws_url, normalize_locator,
    socket_addr_to_locator,
};
pub use central::MqCentral;
pub use client::{
    CentralPresence, CentralPresenceWatcher, MqClient, login, login_with_backend, probe,
    probe_with_backend,
};
pub use peer::MqPeer;
pub use protocol::{
    CENTRAL_NODE_SEG, ContributionData, DEFAULT_RPC_TIMEOUT, DeliveryStream, GatherOptions,
    GatherScope, LivelinessEventData, ProbeReply, PublishTarget, RequestNode, RequestOptions,
    WirePubMeta, WireQueryMeta, WireReplyError, format_peer_uid, fresh_connect_id,
};

/// Shared multi-thread executor used for Wasmtime actor loops and async MQ callbacks.
pub fn wasm_executor() -> &'static tokio::runtime::Runtime {
    static EXEC: std::sync::LazyLock<tokio::runtime::Runtime> = std::sync::LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(std::thread::available_parallelism().map_or(4, |n| n.get().clamp(4, 8)))
            .enable_all()
            .build()
            .expect("wasm executor runtime builds")
    });
    &EXEC
}

/// Callback invoked for each published message matching a topic subscription.
pub type MqMessageHandler = Arc<dyn Fn(&str, Vec<u8>) + Send + Sync>;

/// Opaque RAII subscription guard returned by [`MqTransport::subscribe`].
/// Dropping this handle cancels the underlying subscription.
pub struct MqSubscription(Option<Box<dyn Any + Send + Sync>>);

impl MqSubscription {
    pub fn new<T: Send + Sync + 'static>(guard: T) -> Self {
        Self(Some(Box::new(guard)))
    }
}

impl Drop for MqSubscription {
    fn drop(&mut self) {
        drop(self.0.take());
    }
}

/// Opaque RAII presence token returned by [`MqTransport::declare_liveliness`].
/// Dropping this handle retracts the declared presence entry.
pub struct MqLivelinessToken(Option<Box<dyn Any + Send + Sync>>);

impl MqLivelinessToken {
    pub fn new<T: Send + Sync + 'static>(token: T) -> Self {
        Self(Some(Box::new(token)))
    }
}

impl Drop for MqLivelinessToken {
    fn drop(&mut self) {
        drop(self.0.take());
    }
}

/// Minimal cross-node message queue transport primitive (4 universal verbs).
///
/// Designed to map cleanly onto MQTT (3.1.1 / 5.0), NATS, Redis Pub/Sub,
/// Zenoh, or custom WebSocket brokers across Rust / Go / C# hosts:
/// - Local in-process routing stays inside [`crate::wasm::Bus`].
/// - Cross-node Unary RPC, Streaming RPC (+ Cancel), Gather, and Probe all run
///   uniformly on top of `publish` + `subscribe` via [`rpc_layer::MqRpcEndpoint`].
/// - Topic filters use `*` (single segment) and trailing `**` (multi-segment).
pub trait MqTransport: Send + Sync {
    /// Reliably publish a message to `topic` across the cluster.
    fn publish(&self, topic: &str, payload: Vec<u8>) -> BoxFuture<'_, Result<(), String>>;

    /// Subscribe to remote messages matching `pattern`.
    fn subscribe(
        &self,
        pattern: &str,
        handler: MqMessageHandler,
    ) -> BoxFuture<'_, Result<MqSubscription, String>>;

    /// Declare a session-scoped presence token (auto-retracted on drop or disconnect).
    fn declare_liveliness(&self, key: &str) -> BoxFuture<'_, Result<MqLivelinessToken, String>>;

    /// Subscribe to cluster presence transitions matching `pattern`.
    fn subscribe_liveliness(
        &self,
        pattern: &str,
        history: bool,
    ) -> BoxFuture<'_, Result<BoxStream<'static, LivelinessEventData>, String>>;

    fn is_closed(&self) -> bool;

    fn close(&self) -> BoxFuture<'_, ()>;
}

/// Backend-agnostic network link attached to [`crate::wasm::Bus`].
pub(crate) trait MqLink: Send + Sync {
    fn is_central(&self) -> bool;
    fn peer_uid(&self) -> Option<&str>;
    fn is_linked(&self) -> bool;
    fn linked_watch(&self) -> Option<watch::Receiver<bool>>;
    fn wait_linked(&self, timeout: Duration) -> BoxFuture<'_, Result<(), KernelError>>;
}

/// Link-level transition reported by a [`PeerTransportWatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerTransportEvent {
    Connected,
    Disconnected,
}

/// Backend-provided peer transport connectivity observer used by [`MqPeer`].
pub trait PeerTransportWatcher: Send + Sync {
    /// Returns the current broker/router session epoch when connected, or `None`.
    fn current_epoch(&self) -> BoxFuture<'_, Option<String>>;

    /// Waits for the next transport connectivity event (`None` when closed).
    fn recv_event(&self) -> BoxFuture<'_, Option<PeerTransportEvent>>;
}

/// Opened Central MQ transport + HTTP listener bundle returned by [`MqBackend::open_central`].
pub struct OpenedCentralMq {
    pub transport: Arc<dyn MqTransport>,
    pub ws_handler: http_server::MqWsHandler,
    pub port: u16,
    pub url: String,
    pub connectable_url: String,
    pub listeners: Vec<TcpListener>,
    pub auth: AuthGate,
}

/// Opened Peer MQ session bundle returned by [`MqBackend::open_peer`].
pub struct OpenedPeerMq {
    pub transport: Option<Arc<dyn MqTransport>>,
    pub watcher: Option<Arc<dyn PeerTransportWatcher>>,
    pub initial_err: Option<KernelError>,
    pub locator: String,
    pub credential: PeerCredential,
}

/// Pluggable message queue backend driver (default: Zenoh behind `mq-zenoh`).
pub trait MqBackend: Send + Sync {
    fn open_central(
        &self,
        bind: SocketAddr,
        auth: &AuthGate,
    ) -> BoxFuture<'_, Result<OpenedCentralMq, String>>;

    fn open_peer(
        &self,
        locator: &str,
        credential: &PeerCredential,
    ) -> BoxFuture<'_, Result<OpenedPeerMq, String>>;

    fn open_oneshot(
        &self,
        locator: &str,
        credential: &PeerCredential,
        connect_timeout: Duration,
    ) -> BoxFuture<'_, Result<Arc<dyn MqTransport>, KernelError>>;

    fn watch_central_presence(
        &self,
        paths: RidePaths,
        raw_key: String,
        normalized_url: String,
        token: String,
        reconnect_rx: watch::Receiver<u64>,
        statuses_tx: watch::Sender<BTreeMap<String, CentralPresence>>,
    ) -> BoxFuture<'static, ()>;
}

/// Returns the default compiled MQ backend (`ZenohMqBackend` when feature
/// `mq-zenoh` is enabled).
pub fn default_mq_backend() -> Result<Arc<dyn MqBackend>, KernelError> {
    #[cfg(feature = "mq-zenoh")]
    {
        Ok(Arc::new(zenoh::ZenohMqBackend))
    }
    #[cfg(not(feature = "mq-zenoh"))]
    {
        Err(KernelError::Unavailable(
            "no default MQ backend is compiled in (enable `mq-zenoh` feature or pass a custom MqBackend)"
                .into(),
        ))
    }
}
