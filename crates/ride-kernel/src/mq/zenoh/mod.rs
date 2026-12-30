//! Default Zenoh [`MqBackend`] implementation behind Cargo feature `mq-zenoh`.
//!
//! All Zenoh-specific code (`zenoh`, `flume`, `tokio-tungstenite`,
//! `tokio-rustls`, `webpki-roots`, `auth_usrpwd`, loopback `/mq` WS tunnel) is
//! strictly confined to this module tree.

mod auth;
mod transport;
mod ws_tunnel;

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::watch;

use crate::auth::{AuthGate, PeerCredential};
use crate::foundation::KernelError;
use crate::host::RidePaths;
use crate::locator::{
    allocate_bind_addr, connectable_http_url, locator_is_loopback, normalize_locator,
    socket_addr_to_locator,
};
use crate::mq::client::{CentralPresence, set_presence_status};
use crate::mq::http_server::{MqWsHandler, bind_http_listeners};
use crate::mq::{MqBackend, MqTransport, OpenedCentralMq, OpenedPeerMq, PeerTransportWatcher};

pub use transport::ZenohTransport;
pub use ws_tunnel::WsMqTunnel;

use auth::RouterAuth;
use transport::{ZenohGuard, ZenohPeerWatcher, build_peer_config, build_router_config};
use ws_tunnel::{bridge_axum_to_internal_ws, classify_zenoh_connect_error};

const RETRY_INIT_MS: u64 = 250;
const LOOPBACK_RETRY_MAX_MS: u64 = 500;
const RETRY_MAX_MS: u64 = 4_000;
const INITIAL_SETTLE_TIMEOUT: Duration = Duration::from_secs(3);

/// Default [`MqBackend`] backed by an embedded loopback Zenoh router on Central
/// and authenticated `/mq` WebSocket sessions on Peers.
#[derive(Debug, Default, Clone, Copy)]
pub struct ZenohMqBackend;

impl MqBackend for ZenohMqBackend {
    fn open_central(
        &self,
        bind: SocketAddr,
        auth: &AuthGate,
    ) -> BoxFuture<'_, Result<OpenedCentralMq, String>> {
        let auth = auth.clone();
        Box::pin(async move {
            let r_auth = auth::router_auth(&auth).map_err(|err| err.to_string())?;
            let (listeners, bound_addr) = bind_http_listeners(bind).await?;
            let (session, internal_ws_addr) = open_internal_ws_router(&r_auth).await?;
            let internal_ws_url = format!("ws://{internal_ws_addr}");
            let ws_handler: MqWsHandler = Arc::new(move |peer_ws| {
                let url = internal_ws_url.clone();
                Box::pin(async move {
                    bridge_axum_to_internal_ws(peer_ws, url).await;
                })
            });
            let transport: Arc<dyn MqTransport> = Arc::new(ZenohTransport::new(session, None));
            Ok(OpenedCentralMq {
                transport,
                ws_handler,
                port: bound_addr.port(),
                url: socket_addr_to_locator(bound_addr),
                connectable_url: connectable_http_url(bound_addr),
                listeners,
                auth,
            })
        })
    }

    fn open_peer(
        &self,
        locator: &str,
        credential: &PeerCredential,
    ) -> BoxFuture<'_, Result<OpenedPeerMq, String>> {
        let locator = locator.to_string();
        let credential = credential.clone();
        Box::pin(async move { open_zenoh_peer(&locator, &credential).await })
    }

    fn open_oneshot(
        &self,
        locator: &str,
        credential: &PeerCredential,
        connect_timeout: Duration,
    ) -> BoxFuture<'_, Result<Arc<dyn MqTransport>, KernelError>> {
        let locator = locator.to_string();
        let credential = credential.clone();
        Box::pin(async move {
            let normalized = normalize_locator(&locator).map_err(KernelError::Invalid)?;
            let p_auth = auth::peer_auth(&credential)?;
            let bearer_token = credential.bearer_token()?;
            let tunnel = WsMqTunnel::start(&normalized, bearer_token)
                .await
                .map_err(KernelError::Transport)?;
            let cfg = build_peer_config(tunnel.local_locator(), &p_auth, 0, true, 150, 1_000)
                .map_err(KernelError::Transport)?;
            let opened = tokio::time::timeout(connect_timeout, zenoh::open(cfg))
                .await
                .map_err(|_| {
                    KernelError::Transport(format!("no central answered on {normalized}"))
                })?;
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
            Ok(Arc::new(ZenohTransport::new(session, Some(tunnel))) as Arc<dyn MqTransport>)
        })
    }

    fn watch_central_presence(
        &self,
        paths: RidePaths,
        raw_key: String,
        normalized_url: String,
        token: String,
        reconnect_rx: watch::Receiver<u64>,
        statuses_tx: watch::Sender<BTreeMap<String, CentralPresence>>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(watch_single_central(
            paths,
            raw_key,
            normalized_url,
            token,
            reconnect_rx,
            statuses_tx,
        ))
    }
}

async fn open_internal_ws_router(
    auth: &RouterAuth,
) -> Result<(zenoh::Session, SocketAddr), String> {
    let mut last_err = String::new();
    for _ in 0..3 {
        let addr = allocate_bind_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .map_err(|err| format!("allocate internal Zenoh WS port: {err}"))?;
        let loc = format!("ws/{addr}");
        let cfg = build_router_config(&[loc], auth)?;
        match zenoh::open(cfg).await {
            Ok(session) => return Ok((session, addr)),
            Err(err) => last_err = err.to_string(),
        }
    }
    Err(format!("failed to open internal Zenoh router: {last_err}"))
}

async fn open_zenoh_peer(
    locator: &str,
    credential: &PeerCredential,
) -> Result<OpenedPeerMq, String> {
    let normalized = normalize_locator(locator)?;
    let p_auth = match auth::peer_auth(credential) {
        Ok(a) => a,
        Err(err) => {
            return Ok(OpenedPeerMq {
                transport: None,
                watcher: None,
                initial_err: Some(err),
                locator: normalized,
                credential: credential.clone(),
            });
        }
    };
    let bearer_token = match credential.bearer_token() {
        Ok(token) => token,
        Err(err) => {
            return Ok(OpenedPeerMq {
                transport: None,
                watcher: None,
                initial_err: Some(err),
                locator: normalized,
                credential: credential.clone(),
            });
        }
    };
    let tunnel = WsMqTunnel::start(&normalized, bearer_token).await?;
    let retry_max_ms = if locator_is_loopback(&normalized) {
        LOOPBACK_RETRY_MAX_MS
    } else {
        RETRY_MAX_MS
    };
    let cfg_probe = build_peer_config(
        tunnel.local_locator(),
        &p_auth,
        0,
        true,
        RETRY_INIT_MS,
        retry_max_ms,
    )?;
    let session = match zenoh::open(cfg_probe).await {
        Ok(session) => Some(session),
        Err(err) => {
            let classified = classify_zenoh_connect_error(
                &normalized,
                &err.to_string(),
                tunnel.last_http_status(),
            )
            .await;
            if classified.is_unauthorized() {
                return Ok(OpenedPeerMq {
                    transport: None,
                    watcher: None,
                    initial_err: Some(classified),
                    locator: normalized,
                    credential: credential.clone(),
                });
            }
            let cfg_bg = build_peer_config(
                tunnel.local_locator(),
                &p_auth,
                0,
                false,
                RETRY_INIT_MS,
                retry_max_ms,
            )?;
            zenoh::open(cfg_bg).await.ok()
        }
    };
    match session {
        Some(session) => {
            let watcher = ZenohPeerWatcher::open(session.clone()).await?;
            let transport: Arc<dyn MqTransport> =
                Arc::new(ZenohTransport::new(session, Some(tunnel)));
            Ok(OpenedPeerMq {
                transport: Some(transport),
                watcher: Some(Arc::new(watcher) as Arc<dyn PeerTransportWatcher>),
                initial_err: None,
                locator: normalized,
                credential: credential.clone(),
            })
        }
        None => Ok(OpenedPeerMq {
            transport: None,
            watcher: None,
            initial_err: None,
            locator: normalized,
            credential: credential.clone(),
        }),
    }
}

async fn wait_for_reconnect(reconnect_rx: &mut watch::Receiver<u64>) -> bool {
    reconnect_rx.changed().await.is_ok()
}

async fn wait_retry_or_reconnect(reconnect_rx: &mut watch::Receiver<u64>, retry_ms: u64) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(retry_ms)) => true,
        res = reconnect_rx.changed() => res.is_ok(),
    }
}

async fn watch_single_central(
    paths: RidePaths,
    raw_key: String,
    normalized_url: String,
    token: String,
    mut reconnect_rx: watch::Receiver<u64>,
    statuses_tx: watch::Sender<BTreeMap<String, CentralPresence>>,
) {
    let retry_max_ms = if locator_is_loopback(&normalized_url) {
        LOOPBACK_RETRY_MAX_MS
    } else {
        RETRY_MAX_MS
    };

    loop {
        let credential = if !token.is_empty() {
            PeerCredential::Token(Arc::from(token.as_str()))
        } else {
            match PeerCredential::key(&paths) {
                Ok(cred) => cred,
                Err(_) => {
                    set_presence_status(&statuses_tx, &raw_key, CentralPresence::AuthRequired);
                    if !wait_for_reconnect(&mut reconnect_rx).await {
                        return;
                    }
                    continue;
                }
            }
        };

        let (p_auth, bearer_token) = match (auth::peer_auth(&credential), credential.bearer_token())
        {
            (Ok(a), Ok(bearer)) => (a, bearer),
            _ => {
                set_presence_status(&statuses_tx, &raw_key, CentralPresence::AuthRequired);
                if !wait_for_reconnect(&mut reconnect_rx).await {
                    return;
                }
                continue;
            }
        };

        let tunnel = match WsMqTunnel::start(&normalized_url, bearer_token).await {
            Ok(tunnel) => tunnel,
            Err(_) => {
                set_presence_status(&statuses_tx, &raw_key, CentralPresence::Offline);
                if !wait_retry_or_reconnect(&mut reconnect_rx, retry_max_ms).await {
                    return;
                }
                continue;
            }
        };

        let cfg = match build_peer_config(
            tunnel.local_locator(),
            &p_auth,
            0,
            false,
            RETRY_INIT_MS,
            retry_max_ms,
        ) {
            Ok(cfg) => cfg,
            Err(_) => {
                set_presence_status(&statuses_tx, &raw_key, CentralPresence::Offline);
                if !wait_for_reconnect(&mut reconnect_rx).await {
                    return;
                }
                continue;
            }
        };

        let session = match zenoh::open(cfg).await {
            Ok(session) => ZenohGuard::new(session),
            Err(_) => {
                if matches!(tunnel.last_http_status(), Some(401 | 403)) {
                    set_presence_status(&statuses_tx, &raw_key, CentralPresence::AuthRequired);
                    drop(tunnel);
                    if !wait_for_reconnect(&mut reconnect_rx).await {
                        return;
                    }
                    continue;
                }
                set_presence_status(&statuses_tx, &raw_key, CentralPresence::Offline);
                if !wait_retry_or_reconnect(&mut reconnect_rx, retry_max_ms).await {
                    return;
                }
                continue;
            }
        };

        let mut dial_rx = tunnel.dial_status_watch();
        let events = match session
            .info()
            .transport_events_listener()
            .history(true)
            .with(flume::bounded(16))
            .await
        {
            Ok(events) => ZenohGuard::new(events),
            Err(err) => {
                eprintln!("presence: transport events listener failed for {raw_key}: {err}");
                let _ = session.close().await;
                set_presence_status(&statuses_tx, &raw_key, CentralPresence::Offline);
                if !wait_retry_or_reconnect(&mut reconnect_rx, retry_max_ms).await {
                    return;
                }
                continue;
            }
        };

        let mut settled = false;
        let settle_deadline = tokio::time::Instant::now() + INITIAL_SETTLE_TIMEOUT;
        let mut settle_armed = true;

        loop {
            let has_router = session.info().routers_zid().await.next().is_some();
            let dial_code = *dial_rx.borrow_and_update();

            if has_router {
                settled = true;
                settle_armed = false;
                set_presence_status(&statuses_tx, &raw_key, CentralPresence::Online);
            } else if matches!(dial_code, Some(401 | 403)) {
                set_presence_status(&statuses_tx, &raw_key, CentralPresence::AuthRequired);
                let _ = session.close().await;
                drop(tunnel);
                if !wait_for_reconnect(&mut reconnect_rx).await {
                    return;
                }
                break;
            } else if settled || matches!(dial_code, Some(code) if code != 101) {
                settled = true;
                settle_armed = false;
                set_presence_status(&statuses_tx, &raw_key, CentralPresence::Offline);
            }

            tokio::select! {
                ev = events.recv_async() => {
                    if ev.is_err() {
                        let _ = session.close().await;
                        set_presence_status(&statuses_tx, &raw_key, CentralPresence::Offline);
                        break;
                    }
                }
                res = dial_rx.changed() => {
                    if res.is_err() {
                        let _ = session.close().await;
                        break;
                    }
                }
                _ = tokio::time::sleep_until(settle_deadline), if settle_armed => {
                    settled = true;
                    settle_armed = false;
                }
                res = reconnect_rx.changed() => {
                    let _ = session.close().await;
                    if res.is_err() {
                        return;
                    }
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use futures::StreamExt;
    use futures::future::BoxFuture;

    use super::*;
    use crate::auth::{AuthGate, CentralEntry, PeerCredential};
    use crate::host::RidePaths;
    use crate::locator::{locator_is_loopback, mq_ws_url, normalize_locator};
    use crate::mq::protocol::{CENTRAL_NODE_SEG, fresh_connect_id, peer_node_seg};
    use crate::mq::{CentralPresenceWatcher, MqCentral, MqPeer, login, probe};
    use crate::wasm::{
        Bus, BusModule, Delivery, ModuleKey, ModuleManifest, NodeRole, Orchestrator,
        PublishOptions, PublishTarget, RequestNode, RequestOptions,
    };

    struct TestModule {
        id: &'static str,
        subs: Vec<&'static str>,
        seen: Arc<Mutex<Vec<(String, String)>>>,
        reply_tag: &'static str,
    }

    impl BusModule for TestModule {
        fn manifest(&self) -> ModuleManifest {
            let spec: crate::wasm::AsyncApiSpec = if self.id == "local/central-b" {
                serde_json::from_value(serde_json::json!({
                    "asyncapi": "3.0.0",
                    "info": { "title": self.id, "version": "0.1.0" },
                    "channels": {
                        "echo": { "address": "test/ext/fan-echo", "x-default-permissions": "allow" }
                    },
                    "operations": {
                        "gatherEcho": { "action": "receive", "channel": { "$ref": "#/channels/echo" }, "x-mode": "gather" }
                    }
                }))
                .expect("valid central-b asyncapi")
            } else {
                serde_json::from_value(serde_json::json!({
                    "asyncapi": "3.0.0",
                    "info": { "title": self.id, "version": "0.1.0" },
                    "channels": {
                        "echo": { "address": "test/ext/echo", "x-default-permissions": "allow" },
                        "fanEcho": { "address": "test/ext/fan-echo", "x-default-permissions": "allow" },
                        "fan": { "address": "test/ext/fan", "x-default-permissions": "allow" },
                        "pub": { "address": "peer/worker/pub", "x-default-permissions": "allow" },
                        "op": { "address": "peer/worker/op", "x-default-permissions": "allow" },
                        "live": { "address": "test/events/live/*", "x-default-permissions": "allow" },
                        "status": { "address": "peer/status/a", "x-default-permissions": "allow" },
                        "online": { "address": "peer/workers/online", "x-default-permissions": "allow" }
                    },
                    "operations": {
                        "sendEcho": { "action": "send", "channel": { "$ref": "#/channels/echo" }, "x-mode": "request" },
                        "recvEcho": { "action": "receive", "channel": { "$ref": "#/channels/echo" }, "x-mode": "request" },
                        "gatherFanEcho": { "action": "send", "channel": { "$ref": "#/channels/fanEcho" }, "x-mode": "gather" },
                        "recvFanEcho": { "action": "receive", "channel": { "$ref": "#/channels/fanEcho" }, "x-mode": "gather" },
                        "gatherFan": { "action": "send", "channel": { "$ref": "#/channels/fan" }, "x-mode": "gather" },
                        "recvFan": { "action": "receive", "channel": { "$ref": "#/channels/fan" }, "x-mode": "gather" },
                        "sendPub": { "action": "send", "channel": { "$ref": "#/channels/pub" }, "x-mode": "publish" },
                        "recvPub": { "action": "receive", "channel": { "$ref": "#/channels/pub" }, "x-mode": "publish" },
                        "recvOp": { "action": "receive", "channel": { "$ref": "#/channels/op" }, "x-mode": "request" },
                        "recvLive": { "action": "receive", "channel": { "$ref": "#/channels/live" }, "x-mode": "publish" },
                        "liveStatus": { "action": "send", "channel": { "$ref": "#/channels/status" }, "x-mode": "liveliness" },
                        "liveOnline": { "action": "send", "channel": { "$ref": "#/channels/online" }, "x-mode": "liveliness" }
                    }
                }))
                .expect("valid test asyncapi")
            };
            ModuleManifest::new(self.id).with_asyncapi(spec).unwrap()
        }

        fn subscriptions(&self) -> Vec<String> {
            self.subs.iter().map(|s| (*s).to_string()).collect()
        }

        fn deliver(
            &self,
            _bus: &Bus,
            delivery: Delivery,
        ) -> BoxFuture<'_, Result<Vec<u8>, String>> {
            let text = String::from_utf8_lossy(&delivery.payload).into_owned();
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((delivery.meta.channel.clone(), text.clone()));
            let out = format!("{}:{text}", self.reply_tag).into_bytes();
            Box::pin(async move { Ok(out) })
        }
    }

    #[test]
    fn locator_normalization_accepts_http_https_and_rejects_legacy_schemes() {
        assert_eq!(
            normalize_locator("127.0.0.1").unwrap(),
            "http://127.0.0.1:17433"
        );
        assert_eq!(
            normalize_locator("127.0.0.1:9000/").unwrap(),
            "http://127.0.0.1:9000"
        );
        assert_eq!(
            normalize_locator("[::1]:9000").unwrap(),
            "http://[::1]:9000"
        );
        assert_eq!(
            normalize_locator("http://127.0.0.1:17433/").unwrap(),
            "http://127.0.0.1:17433"
        );
        assert_eq!(
            normalize_locator("https://ride.example.com/").unwrap(),
            "https://ride.example.com"
        );
        assert_eq!(
            normalize_locator("https://ride.example.com/sub/").unwrap(),
            "https://ride.example.com/sub"
        );
        assert_eq!(
            mq_ws_url("http://127.0.0.1:17433").unwrap(),
            "ws://127.0.0.1:17433/mq"
        );
        assert_eq!(
            mq_ws_url("https://ride.example.com/sub").unwrap(),
            "wss://ride.example.com/sub/mq"
        );

        for bad in [
            "",
            "tcp/127.0.0.1:17433",
            "tls/example.com:17433",
            "quic/127.0.0.1:17433",
            "ws/127.0.0.1:17433",
            "wss/example.com:443",
            "unixsock-stream//tmp/ride.sock",
            "ftp://example.com",
            "https://user:pass@example.com",
            "https://example.com?a=1",
        ] {
            assert!(normalize_locator(bad).is_err(), "expected err for `{bad}`");
        }

        assert!(locator_is_loopback("http://127.0.0.1:17433"));
        assert!(locator_is_loopback("http://localhost:17433"));
        assert!(locator_is_loopback("http://[::1]:17433"));
        assert!(locator_is_loopback("https://localhost:8443"));
        assert!(!locator_is_loopback("https://ride.example.com"));
        assert!(!locator_is_loopback("http://192.168.1.5:17433"));
        assert!(!locator_is_loopback("http://0.0.0.0:17433"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn auth_probe_and_secret_login_roundtrip_over_single_port_http_ws() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let gate = AuthGate::open(&paths).unwrap();
        gate.admit(Some("s3cr3t".into())).unwrap();
        let opened = ZenohMqBackend
            .open_central("127.0.0.1:0".parse().unwrap(), &gate)
            .await
            .unwrap();
        assert!(opened.url.starts_with("http://127.0.0.1:"));
        let orch = Orchestrator::with_mq(
            NodeRole::Central,
            Arc::clone(&opened.transport),
            CENTRAL_NODE_SEG.to_string(),
            fresh_connect_id(),
        )
        .await
        .unwrap();
        let central = MqCentral::attach(orch, opened).await.unwrap();
        let locator = central.locator();

        let unauth = probe(locator, Some("bad-token")).await.unwrap_err();
        assert!(
            unauth.is_unauthorized(),
            "expected unauthorized on {locator}, got {unauth:?}"
        );

        let bad_login = login(locator, "wrong").await.unwrap_err();
        assert!(
            bad_login.is_unauthorized(),
            "expected unauthorized on {locator}, got {bad_login:?}"
        );

        let local_secret = std::fs::read_to_string(paths.auth_secret()).unwrap();
        assert!(
            probe(locator, Some(local_secret.trim()))
                .await
                .is_err_and(|e| e.is_unauthorized()),
            "home secret is only valid as user=local, never remote token ({locator})"
        );

        let token = login(locator, "s3cr3t").await.unwrap();
        let ok = probe(locator, Some(&token)).await.unwrap();
        assert!(ok.authenticated);
        assert_eq!(ok.protocol, crate::foundation::PROTOCOL_VERSION);

        central.shutdown().await;
    }

    async fn wait_seen(
        seen: &Arc<Mutex<Vec<(String, String)>>>,
        timeout: Duration,
        pred: impl Fn(&[(String, String)]) -> bool,
    ) {
        tokio::time::timeout(timeout, async {
            loop {
                if pred(&seen.lock().unwrap()) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn assert_usrpwd_blocks_unauthorized_peer(locator: &str) {
        let wrong_token = crate::auth::derive_remote_token("wrong-secret").unwrap();
        let wrong_cred = PeerCredential::Token(Arc::from(wrong_token));
        let err = ZenohMqBackend
            .open_oneshot(locator, &wrong_cred, Duration::from_secs(5))
            .await
            .err()
            .expect("wrong token must be rejected");
        assert!(
            err.is_unauthorized(),
            "unauthorized peer must be rejected at auth_usrpwd handshake, got {err:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn central_and_peer_bus_rpc_gather_pubsub_and_liveliness() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let gate = AuthGate::open(&paths).unwrap();
        let cred = PeerCredential::key(&paths).unwrap();

        let central_seen = Arc::new(Mutex::new(Vec::new()));
        let opened_central = ZenohMqBackend
            .open_central("127.0.0.1:0".parse().unwrap(), &gate)
            .await
            .unwrap();
        let central_orch = Orchestrator::with_mq(
            NodeRole::Central,
            Arc::clone(&opened_central.transport),
            CENTRAL_NODE_SEG.to_string(),
            fresh_connect_id(),
        )
        .await
        .unwrap();
        central_orch
            .bus()
            .mount_local(Arc::new(TestModule {
                id: "local/central-a",
                subs: vec![
                    "test/ext/echo",
                    "test/ext/fan-echo",
                    "test/ext/fan",
                    "peer/worker/pub",
                ],
                seen: Arc::clone(&central_seen),
                reply_tag: "ca",
            }))
            .unwrap();
        central_orch
            .bus()
            .mount_local(Arc::new(TestModule {
                id: "local/central-b",
                subs: vec!["test/ext/fan-echo"],
                seen: Arc::new(Mutex::new(Vec::new())),
                reply_tag: "cb",
            }))
            .unwrap();
        let central = MqCentral::attach(central_orch.clone(), opened_central)
            .await
            .unwrap();

        let mut guest_live = central_orch
            .bus()
            .subscribe_liveliness("peer/workers/*", true)
            .await
            .unwrap();

        let peer_seen = Arc::new(Mutex::new(Vec::new()));
        let opened_peer = ZenohMqBackend
            .open_peer(central.locator(), &cred)
            .await
            .unwrap();
        let peer_orch = Orchestrator::with_mq(
            NodeRole::Peer,
            Arc::clone(opened_peer.transport.as_ref().unwrap()),
            peer_node_seg("node-1@abc12345"),
            "abc12345".into(),
        )
        .await
        .unwrap();
        peer_orch
            .bus()
            .mount_local(Arc::new(TestModule {
                id: "local/peer-worker",
                subs: vec![
                    "peer/worker/op",
                    "test/ext/fan",
                    "peer/worker/pub",
                    "test/events/live/*",
                ],
                seen: Arc::clone(&peer_seen),
                reply_tag: "pw",
            }))
            .unwrap();

        let offline_err = peer_orch
            .bus()
            .gather_from(
                ModuleKey::new("local/peer-worker"),
                None,
                "test/ext/fan",
                b"offline".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Central,
                    timeout_ms: Some(2_000),
                    trace_id: None,
                },
            )
            .await
            .expect_err("central-scoped gather fails while peer link is offline");
        assert!(offline_err.contains("offline"), "got: {offline_err}");

        let peer =
            MqPeer::attach(peer_orch.bus(), opened_peer, "node-1@abc12345".into(), None).await;
        peer.wait_linked(Duration::from_secs(5)).await.unwrap();

        let online_token = peer_orch
            .bus()
            .declare_liveliness(&ModuleKey::new("local/peer-worker"), "peer/workers/online")
            .await
            .unwrap();
        let joined = tokio::time::timeout(Duration::from_secs(3), guest_live.next())
            .await
            .unwrap()
            .unwrap();
        assert!(joined.alive);
        assert_eq!(joined.peer.as_deref(), Some("node-1@abc12345"));
        assert_eq!(joined.channel, "peer/workers/online");

        let req_reply = peer_orch
            .bus()
            .request_typed(
                ModuleKey::new("local/peer-worker"),
                None,
                "test/ext/echo",
                b"ping".to_vec(),
                RequestOptions {
                    node: RequestNode::Central,
                    ..RequestOptions::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(req_reply, b"ca:ping");

        let gathered = peer_orch
            .bus()
            .gather_from(
                ModuleKey::host("host"),
                None,
                "test/ext/fan-echo",
                b"fan".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::All,
                    timeout_ms: Some(2_000),
                    trace_id: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(gathered.len(), 2);
        assert_eq!(gathered[0].outcome.as_deref(), Ok(&b"ca:fan"[..]));
        assert_eq!(gathered[1].outcome.as_deref(), Ok(&b"cb:fan"[..]));

        let local_only_gather = peer_orch
            .bus()
            .gather_from(
                ModuleKey::host("host"),
                None,
                "test/ext/fan",
                b"local-only".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Local,
                    timeout_ms: Some(2_000),
                    trace_id: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(local_only_gather.len(), 1);
        assert_eq!(local_only_gather[0].source.as_str(), "local/peer-worker");
        assert_eq!(
            local_only_gather[0].outcome.as_deref(),
            Ok(&b"pw:local-only"[..])
        );
        assert!(
            !central_seen
                .lock()
                .unwrap()
                .iter()
                .any(|(ch, _)| ch == "test/ext/fan"),
            "GatherScope::Local must not dispatch to central"
        );

        let central_only_gather = peer_orch
            .bus()
            .gather_from(
                ModuleKey::host("host"),
                None,
                "test/ext/fan",
                b"central-only".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Central,
                    timeout_ms: Some(2_000),
                    trace_id: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(central_only_gather.len(), 1);
        assert_eq!(central_only_gather[0].source.as_str(), "local/central-a");
        assert_eq!(
            central_only_gather[0].outcome.as_deref(),
            Ok(&b"ca:central-only"[..])
        );
        assert!(
            !peer_seen
                .lock()
                .unwrap()
                .iter()
                .any(|(ch, body)| ch == "test/ext/fan" && body == "central-only"),
            "GatherScope::Central must not dispatch to peer"
        );

        let all_gather = peer_orch
            .bus()
            .gather_from(
                ModuleKey::host("host"),
                None,
                "test/ext/fan",
                b"both".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::All,
                    timeout_ms: Some(2_000),
                    trace_id: None,
                },
            )
            .await
            .unwrap();
        let sources: Vec<&str> = all_gather.iter().map(|c| c.source.as_str()).collect();
        assert_eq!(sources, vec!["local/central-a", "local/peer-worker"]);
        assert_eq!(all_gather[0].outcome.as_deref(), Ok(&b"ca:both"[..]));
        assert_eq!(all_gather[1].outcome.as_deref(), Ok(&b"pw:both"[..]));

        let flush_err = peer_orch
            .bus()
            .gather_from(
                ModuleKey::host("host"),
                None,
                crate::foundation::KERNEL_FLUSH_CHANNEL,
                b"\"Flush\"".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Central,
                    timeout_ms: Some(2_000),
                    trace_id: None,
                },
            )
            .await
            .expect_err("local-only channel must be rejected for GatherScope::Central");
        assert!(flush_err.contains("local-only"), "got: {flush_err}");

        let peer_reply = central_orch
            .bus()
            .request_typed(
                ModuleKey::host("host"),
                None,
                "peer/worker/op",
                b"run".to_vec(),
                RequestOptions {
                    node: RequestNode::Peer("node-1@abc12345".into()),
                    ..RequestOptions::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(peer_reply, b"pw:run");

        assert_usrpwd_blocks_unauthorized_peer(central.locator()).await;

        central_orch
            .bus()
            .publish_from(
                ModuleKey::host("host"),
                None,
                "test/events/live/agent-1",
                b"wild-delta".to_vec(),
                PublishOptions::default(),
            )
            .await
            .unwrap();
        wait_seen(&peer_seen, Duration::from_secs(3), |items| {
            items
                .iter()
                .any(|(ch, body)| ch == "test/events/live/agent-1" && body == "wild-delta")
        })
        .await;

        let mut central_live = central_orch
            .bus()
            .subscribe_liveliness("peer/status/*", true)
            .await
            .unwrap();
        let peer_token = peer_orch
            .bus()
            .declare_liveliness(&ModuleKey::new("local/peer-worker"), "peer/status/a")
            .await
            .unwrap();
        let born = tokio::time::timeout(Duration::from_secs(3), central_live.next())
            .await
            .unwrap()
            .unwrap();
        assert!(born.alive);
        assert_eq!(born.channel, "peer/status/a");
        assert_eq!(born.peer.as_deref(), Some("node-1@abc12345"));
        drop(peer_token);
        let gone = tokio::time::timeout(Duration::from_secs(3), central_live.next())
            .await
            .unwrap()
            .unwrap();
        assert!(!gone.alive);
        assert_eq!(gone.channel, "peer/status/a");
        drop(central_live);

        let peer_b_seen = Arc::new(Mutex::new(Vec::new()));
        let peer_b_cred = PeerCredential::key(&paths).unwrap();
        let opened_peer_b = ZenohMqBackend
            .open_peer(central.locator(), &peer_b_cred)
            .await
            .unwrap();
        let peer_b_orch = Orchestrator::with_mq(
            NodeRole::Peer,
            Arc::clone(opened_peer_b.transport.as_ref().unwrap()),
            peer_node_seg("node-2@def67890"),
            "def67890".into(),
        )
        .await
        .unwrap();
        peer_b_orch
            .bus()
            .mount_local(Arc::new(TestModule {
                id: "local/peer-b",
                subs: vec!["peer/worker/pub"],
                seen: Arc::clone(&peer_b_seen),
                reply_tag: "pb",
            }))
            .unwrap();
        let peer_b = MqPeer::attach(
            peer_b_orch.bus(),
            opened_peer_b,
            "node-2@def67890".into(),
            None,
        )
        .await;
        peer_b.wait_linked(Duration::from_secs(5)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;

        peer_orch
            .bus()
            .publish_from(
                ModuleKey::new("local/peer-worker"),
                Some("node-1@abc12345".into()),
                "peer/worker/pub",
                b"peer-broadcast".to_vec(),
                PublishOptions {
                    target: PublishTarget::Broadcast,
                    ..PublishOptions::default()
                },
            )
            .await
            .unwrap();
        wait_seen(&central_seen, Duration::from_secs(3), |items| {
            items
                .iter()
                .any(|(ch, body)| ch == "peer/worker/pub" && body == "peer-broadcast")
        })
        .await;
        wait_seen(&peer_b_seen, Duration::from_secs(3), |items| {
            items
                .iter()
                .any(|(ch, body)| ch == "peer/worker/pub" && body == "peer-broadcast")
        })
        .await;

        peer_orch
            .bus()
            .publish_from(
                ModuleKey::new("local/peer-worker"),
                Some("node-1@abc12345".into()),
                "peer/worker/pub",
                b"central-only".to_vec(),
                PublishOptions {
                    target: PublishTarget::Central,
                    ..PublishOptions::default()
                },
            )
            .await
            .unwrap();
        wait_seen(&central_seen, Duration::from_secs(3), |items| {
            items
                .iter()
                .any(|(ch, body)| ch == "peer/worker/pub" && body == "central-only")
        })
        .await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !peer_b_seen
                .lock()
                .unwrap()
                .iter()
                .any(|(_, body)| body == "central-only")
        );
        peer_b.shutdown().await;

        drop(online_token);
        peer.shutdown().await;
        let left = tokio::time::timeout(Duration::from_secs(5), guest_live.next())
            .await
            .unwrap()
            .unwrap();
        assert!(!left.alive);
        assert_eq!(left.peer.as_deref(), Some("node-1@abc12345"));
        drop(guest_live);

        central.shutdown().await;
    }

    struct GatedProvider;

    impl crate::wasm::BusModule for GatedProvider {
        fn manifest(&self) -> ModuleManifest {
            let spec: crate::wasm::AsyncApiSpec = serde_json::from_value(serde_json::json!({
                "asyncapi": "3.0.0",
                "info": { "title": "gated", "version": "0.1.0" },
                "channels": {
                    "exec": {
                        "address": "gated/ops/exec",
                        "description": "Run gated exec",
                        "x-default-permissions": "approve"
                    },
                    "peek": {
                        "address": "gated/ext/peek",
                        "description": "Read gated peek",
                        "x-default-permissions": "reject"
                    }
                },
                "operations": {
                    "serveExec": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/exec" },
                        "x-mode": "request"
                    },
                    "servePeek": {
                        "action": "receive",
                        "channel": { "$ref": "#/channels/peek" },
                        "x-mode": "gather"
                    }
                }
            }))
            .unwrap();
            ModuleManifest::new("local/gated")
                .with_asyncapi(spec)
                .unwrap()
        }
        fn subscriptions(&self) -> Vec<String> {
            vec!["gated/ops/exec".into(), "gated/ext/peek".into()]
        }
        fn deliver(
            &self,
            _bus: &Bus,
            _delivery: crate::wasm::Delivery,
        ) -> futures::future::BoxFuture<'_, Result<Vec<u8>, String>> {
            Box::pin(async { Ok(b"gated-ok".to_vec()) })
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_node_prompt_authorizes_once_and_remote_gather_enforces_channel_permission() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use crate::permission_broker::mount_permission_control;
        use crate::permissions::{PermissionGrants, RuntimeApprovalDecision};
        use crate::wasm::{GatherOptions, GatherScope, RequestNode};

        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path().to_path_buf());
        let gate = AuthGate::open(&paths).unwrap();
        let opened_central = ZenohMqBackend
            .open_central("127.0.0.1:0".parse().unwrap(), &gate)
            .await
            .unwrap();
        let central_orch = Orchestrator::with_mq(
            NodeRole::Central,
            Arc::clone(&opened_central.transport),
            CENTRAL_NODE_SEG.into(),
            "central-perm".into(),
        )
        .await
        .unwrap();
        mount_permission_control(&central_orch);
        central_orch
            .bus()
            .mount_local(Arc::new(GatedProvider))
            .unwrap();

        let caller_spec: crate::wasm::AsyncApiSpec = serde_json::from_value(serde_json::json!({
            "asyncapi": "3.0.0",
            "info": { "title": "caller", "version": "0.1.0" },
            "channels": {
                "exec": { "address": "gated/ops/exec" }
            },
            "operations": {
                "callExec": {
                    "action": "send",
                    "channel": { "$ref": "#/channels/exec" },
                    "x-mode": "request"
                }
            }
        }))
        .unwrap();
        let caller_manifest = ModuleManifest::new("local/caller")
            .with_asyncapi(caller_spec)
            .unwrap();
        crate::wasm::tests::mount_stub_manifest(
            &central_orch,
            caller_manifest.clone(),
            PermissionGrants::new(),
        );
        let central = MqCentral::attach(central_orch.clone(), opened_central)
            .await
            .unwrap();

        let peer_cred = PeerCredential::key(&paths).unwrap();
        let opened_peer = ZenohMqBackend
            .open_peer(central.locator(), &peer_cred)
            .await
            .unwrap();
        let peer_orch = Orchestrator::with_mq(
            NodeRole::Peer,
            Arc::clone(opened_peer.transport.as_ref().unwrap()),
            peer_node_seg("node-perm@11112222"),
            "11112222".into(),
        )
        .await
        .unwrap();
        peer_orch
            .bus()
            .mount_local(Arc::new(GatedProvider))
            .unwrap();
        crate::wasm::tests::mount_stub_manifest(
            &peer_orch,
            caller_manifest,
            PermissionGrants::new(),
        );
        let peer = MqPeer::attach(
            peer_orch.bus(),
            opened_peer,
            "node-perm@11112222".into(),
            None,
        )
        .await;
        peer.wait_linked(Duration::from_secs(5)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;

        let broker = central_orch.approval_broker();
        let prompt_count = Arc::new(AtomicUsize::new(0));
        let count_c = Arc::clone(&prompt_count);
        let resolver = tokio::spawn(async move {
            for _ in 0..80 {
                let pending = broker.list_pending();
                for req in pending {
                    count_c.fetch_add(1, Ordering::SeqCst);
                    assert!(broker.resolve(&req.request_id, RuntimeApprovalDecision::AllowOnce));
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });

        let resp = peer_orch
            .bus()
            .request_typed(
                ModuleKey::new("local/caller"),
                None,
                "gated/ops/exec",
                b"hi".to_vec(),
                RequestOptions {
                    node: RequestNode::Central,
                    timeout_ms: Some(5_000),
                    ..Default::default()
                },
                false,
            )
            .await
            .expect("AllowOnce must permit cross-node call");
        assert_eq!(resp, b"gated-ok");
        tokio::time::sleep(Duration::from_millis(100)).await;
        resolver.abort();
        assert!(
            prompt_count.load(Ordering::SeqCst) >= 1,
            "cross-node approve request must trigger runtime prompt"
        );

        let err = peer_orch
            .bus()
            .gather_from(
                ModuleKey::new("local/caller"),
                None,
                "gated/ext/peek",
                b"peek".to_vec(),
                GatherOptions {
                    scope: GatherScope::Central,
                    timeout_ms: Some(3_000),
                    trace_id: None,
                },
            )
            .await
            .expect_err("caller did not declare gather operation");
        assert!(
            err.contains("did not declare") || err.contains("gated/ext/peek"),
            "unexpected gather error: {err}"
        );

        peer.shutdown().await;
        central.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn peer_recovers_and_routes_queries_across_central_restart_on_same_port() {
        use crate::module::channel::ModuleChannelState;
        use crate::module::{LoaderContext, ModuleLoader, ModuleRpcExt, mount_module_loader};

        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let auth = AuthGate::open(&paths).unwrap();
        let cred = PeerCredential::key(&paths).unwrap();

        let start_central_on = |bind: SocketAddr| {
            let paths = paths.clone();
            let auth = auth.clone();
            async move {
                let opened = ZenohMqBackend.open_central(bind, &auth).await.unwrap();
                let orch = Orchestrator::with_mq(
                    NodeRole::Central,
                    Arc::clone(&opened.transport),
                    CENTRAL_NODE_SEG.into(),
                    "c0ffee00".into(),
                )
                .await
                .unwrap();
                let loader = Arc::new(ModuleLoader::new(LoaderContext::new(
                    crate::WasmRuntime::with_cache_dir(paths.cwasm_cache()).unwrap(),
                    paths,
                    NodeRole::Central,
                )));
                mount_module_loader(&orch, loader);
                let port = opened.port;
                let central = MqCentral::attach(orch, opened).await.unwrap();
                (central, port)
            }
        };

        let (central_1, port) = start_central_on(SocketAddr::from(([127, 0, 0, 1], 0))).await;
        let bind_addr = SocketAddr::from(([127, 0, 0, 1], port));
        let opened_peer = ZenohMqBackend
            .open_peer(central_1.locator(), &cred)
            .await
            .unwrap();
        let peer_orch = Orchestrator::with_mq(
            NodeRole::Peer,
            Arc::clone(opened_peer.transport.as_ref().unwrap()),
            peer_node_seg("node-restart@12345678"),
            "12345678".into(),
        )
        .await
        .unwrap();
        let peer = MqPeer::attach(
            peer_orch.bus(),
            opened_peer,
            "node-restart@12345678".into(),
            None,
        )
        .await;
        let module_state = Arc::new(ModuleChannelState::new(&peer_orch.bus()));
        let module_channel =
            crate::module::channel::ModuleChannel::new(peer_orch.bus(), module_state);

        peer.wait_linked(Duration::from_secs(5)).await.unwrap();
        let m1 = module_channel
            .peer_manifest()
            .await
            .expect("initial peer_manifest succeeds immediately after wait_linked");
        assert!(m1.modules.is_empty());

        central_1.shutdown().await;
        let down_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while peer.is_linked() && tokio::time::Instant::now() < down_deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!peer.is_linked(), "peer must unlink after central shutdown");

        let central_2 = {
            let mut attempt = 0;
            loop {
                match ZenohMqBackend.open_central(bind_addr, &auth).await {
                    Ok(opened) => {
                        let orch = Orchestrator::with_mq(
                            NodeRole::Central,
                            Arc::clone(&opened.transport),
                            CENTRAL_NODE_SEG.into(),
                            "cafebabe".into(),
                        )
                        .await
                        .unwrap();
                        let loader = Arc::new(ModuleLoader::new(LoaderContext::new(
                            crate::WasmRuntime::with_cache_dir(paths.cwasm_cache()).unwrap(),
                            paths.clone(),
                            NodeRole::Central,
                        )));
                        mount_module_loader(&orch, loader);
                        break MqCentral::attach(orch, opened).await.unwrap();
                    }
                    Err(err) if attempt < 20 => {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        if attempt == 20 {
                            panic!("failed to rebind port {port}: {err}");
                        }
                    }
                    Err(err) => panic!("failed to rebind port {port}: {err}"),
                }
            }
        };

        peer.wait_linked(Duration::from_secs(10)).await.unwrap();
        let m2 = module_channel
            .peer_manifest()
            .await
            .expect("peer_manifest succeeds immediately after reconnect across central restart");
        assert!(m2.modules.is_empty());
        let listed = module_channel
            .list()
            .await
            .expect("module list succeeds immediately after reconnect");
        assert!(listed.is_empty());

        peer.shutdown().await;
        central_2.shutdown().await;
    }

    fn unused_port_url() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        format!("http://127.0.0.1:{port}")
    }

    async fn start_presence_central(paths: &RidePaths) -> Arc<MqCentral> {
        let auth = AuthGate::open(paths).expect("open auth");
        let opened = ZenohMqBackend
            .open_central(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0), &auth)
            .await
            .expect("open central");
        let orch = Orchestrator::with_mq(
            NodeRole::Central,
            Arc::clone(&opened.transport),
            CENTRAL_NODE_SEG.into(),
            fresh_connect_id(),
        )
        .await
        .expect("central orch");
        MqCentral::attach(orch, opened)
            .await
            .expect("attach central")
    }

    async fn wait_for_status(
        rx: &mut watch::Receiver<BTreeMap<String, CentralPresence>>,
        key: &str,
        expected: CentralPresence,
    ) {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if rx.borrow_and_update().get(key) == Some(&expected) {
                    return;
                }
                rx.changed().await.expect("watcher alive");
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "timed out waiting for {key} -> {expected:?}, got {:?}",
                rx.borrow().get(key)
            )
        });
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tracks_online_auth_required_offline_and_shutdown_reactively() {
        let tmp = tempfile::tempdir().unwrap();
        let paths_ok = RidePaths::new(tmp.path().join("ok"));
        let paths_other = RidePaths::new(tmp.path().join("other"));

        let central_ok = start_presence_central(&paths_ok).await;
        let central_auth = start_presence_central(&paths_other).await;
        let url_ok = central_ok.locator().to_string();
        let url_auth = central_auth.locator().to_string();
        let url_offline = unused_port_url();

        let watcher = CentralPresenceWatcher::new(paths_ok.clone());
        let mut rx = watcher.subscribe();
        watcher.sync_entries(&[
            CentralEntry {
                url: url_ok.clone(),
                token: String::new(),
                last_used: String::new(),
            },
            CentralEntry {
                url: url_auth.clone(),
                token: String::new(),
                last_used: String::new(),
            },
            CentralEntry {
                url: url_offline.clone(),
                token: String::new(),
                last_used: String::new(),
            },
        ]);

        assert_eq!(rx.borrow().get("__local__"), Some(&CentralPresence::Online));
        wait_for_status(&mut rx, &url_ok, CentralPresence::Online).await;
        wait_for_status(&mut rx, &url_auth, CentralPresence::AuthRequired).await;
        wait_for_status(&mut rx, &url_offline, CentralPresence::Offline).await;

        central_ok.shutdown().await;
        wait_for_status(&mut rx, &url_ok, CentralPresence::Offline).await;

        central_auth.shutdown().await;
        drop(watcher);
    }
}
