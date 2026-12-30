//! Zenoh implementation of the 4-primitive [`MqTransport`] trait and
//! [`PeerTransportWatcher`], plus Zenoh session config builders and safe drop guard.

use std::sync::Mutex;

use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use zenoh::qos::CongestionControl;
use zenoh::sample::{Locality, SampleKind};

use crate::foundation::{ModuleKey, ensure_rustls_provider};
use crate::mq::protocol::{CENTRAL_NODE_SEG, LivelinessEventData, decode_guest_liveliness_key};
use crate::mq::{
    MqLivelinessToken, MqMessageHandler, MqSubscription, MqTransport, PeerTransportEvent,
    PeerTransportWatcher, wasm_executor,
};

use super::auth::{PeerAuth, RouterAuth};
use super::ws_tunnel::WsMqTunnel;

pub(crate) fn drop_zenoh_safe<T: Send + 'static>(val: T) {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread)
    {
        wasm_executor().spawn_blocking(move || drop(val));
    } else {
        drop(val);
    }
}

/// Drops any Zenoh RAII handle safely even when invoked on `RuntimeFlavor::CurrentThread`.
pub(crate) struct ZenohGuard<T: Send + 'static>(Option<T>);

impl<T: Send + 'static> ZenohGuard<T> {
    pub(crate) fn new(val: T) -> Self {
        Self(Some(val))
    }
}

impl<T: Send + 'static> std::ops::Deref for ZenohGuard<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("zenoh guard active")
    }
}

impl<T: Send + 'static> Drop for ZenohGuard<T> {
    fn drop(&mut self) {
        if let Some(val) = self.0.take() {
            drop_zenoh_safe(val);
        }
    }
}

/// Zenoh-backed [`MqTransport`] implementing the 4 universal MQ primitives
/// (`publish`, `subscribe`, `declare_liveliness`, `subscribe_liveliness`).
pub struct ZenohTransport {
    session: ZenohGuard<zenoh::Session>,
    tunnel: Mutex<Option<WsMqTunnel>>,
}

impl ZenohTransport {
    pub(crate) fn new(session: zenoh::Session, tunnel: Option<WsMqTunnel>) -> Self {
        Self {
            session: ZenohGuard::new(session),
            tunnel: Mutex::new(tunnel),
        }
    }
}

impl MqTransport for ZenohTransport {
    fn publish(&self, topic: &str, payload: Vec<u8>) -> BoxFuture<'_, Result<(), String>> {
        let topic = topic.to_string();
        Box::pin(async move {
            self.session
                .put(&topic, payload)
                .allowed_destination(Locality::Remote)
                .congestion_control(CongestionControl::Block)
                .express(true)
                .await
                .map_err(|err| err.to_string())
        })
    }

    fn subscribe(
        &self,
        pattern: &str,
        handler: MqMessageHandler,
    ) -> BoxFuture<'_, Result<MqSubscription, String>> {
        let pattern = pattern.to_string();
        Box::pin(async move {
            let sub = self
                .session
                .declare_subscriber(&pattern)
                .allowed_origin(Locality::Remote)
                .callback(move |sample| {
                    let topic = sample.key_expr().as_str();
                    let bytes = sample.payload().to_bytes().into_owned();
                    handler(topic, bytes);
                })
                .await
                .map_err(|err| err.to_string())?;
            Ok(MqSubscription::new(ZenohGuard::new(sub)))
        })
    }

    fn declare_liveliness(&self, key: &str) -> BoxFuture<'_, Result<MqLivelinessToken, String>> {
        let key = key.to_string();
        Box::pin(async move {
            let token = self
                .session
                .liveliness()
                .declare_token(&key)
                .await
                .map_err(|err| err.to_string())?;
            Ok(MqLivelinessToken::new(ZenohGuard::new(token)))
        })
    }

    fn subscribe_liveliness(
        &self,
        pattern: &str,
        history: bool,
    ) -> BoxFuture<'_, Result<BoxStream<'static, LivelinessEventData>, String>> {
        let pattern = pattern.to_string();
        Box::pin(async move {
            let sub = ZenohGuard::new(
                self.session
                    .liveliness()
                    .declare_subscriber(&pattern)
                    .history(history)
                    .await
                    .map_err(|err| err.to_string())?,
            );
            Ok(futures::stream::unfold(sub, |sub| async move {
                loop {
                    let sample = sub.recv_async().await.ok()?;
                    let raw_key = sample.key_expr().as_str();
                    let Ok((node_id, caller, channel)) = decode_guest_liveliness_key(raw_key)
                    else {
                        continue;
                    };
                    let peer = (node_id != CENTRAL_NODE_SEG).then_some(node_id);
                    let alive = sample.kind() != SampleKind::Delete;
                    return Some((
                        LivelinessEventData {
                            channel,
                            caller: ModuleKey::new(caller),
                            peer,
                            alive,
                        },
                        sub,
                    ));
                }
            })
            .boxed())
        })
    }

    fn is_closed(&self) -> bool {
        self.session.is_closed()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = self.session.close().await;
            let _ = self.tunnel.lock().unwrap_or_else(|e| e.into_inner()).take();
        })
    }
}

/// Zenoh router-connection watcher implementing [`PeerTransportWatcher`].
pub(crate) struct ZenohPeerWatcher {
    session: ZenohGuard<zenoh::Session>,
    rx: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<PeerTransportEvent>>,
    forward_task: tokio::task::AbortHandle,
}

impl Drop for ZenohPeerWatcher {
    fn drop(&mut self) {
        self.forward_task.abort();
    }
}

impl ZenohPeerWatcher {
    pub(crate) async fn open(session: zenoh::Session) -> Result<Self, String> {
        let events = ZenohGuard::new(
            session
                .info()
                .transport_events_listener()
                .history(true)
                .with(flume::bounded(64))
                .await
                .map_err(|err| err.to_string())?,
        );
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let forward_task = tokio::spawn(async move {
            while let Ok(event) = events.recv_async().await {
                let mapped = if event.kind() == SampleKind::Delete {
                    PeerTransportEvent::Disconnected
                } else {
                    PeerTransportEvent::Connected
                };
                if tx.send(mapped).await.is_err() {
                    break;
                }
            }
        })
        .abort_handle();
        Ok(Self {
            session: ZenohGuard::new(session),
            rx: tokio::sync::Mutex::new(rx),
            forward_task,
        })
    }
}

impl PeerTransportWatcher for ZenohPeerWatcher {
    fn current_epoch(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async move {
            self.session
                .info()
                .routers_zid()
                .await
                .next()
                .map(|zid| zid.to_string())
        })
    }

    fn recv_event(&self) -> BoxFuture<'_, Option<PeerTransportEvent>> {
        Box::pin(async move { self.rx.lock().await.recv().await })
    }
}

fn base_peer_config() -> Result<zenoh::Config, String> {
    let mut cfg = zenoh::Config::default();
    insert_json(
        &mut cfg,
        "scouting/multicast/enabled",
        &serde_json::json!(false),
    )?;
    insert_json(
        &mut cfg,
        "scouting/gossip/enabled",
        &serde_json::json!(false),
    )?;
    insert_json(&mut cfg, "adminspace/enabled", &serde_json::json!(false))?;
    Ok(cfg)
}

pub(crate) fn build_router_config(
    listen_locators: &[String],
    auth: &RouterAuth,
) -> Result<zenoh::Config, String> {
    if listen_locators.is_empty() {
        return Err("Zenoh router requires at least one listen endpoint".into());
    }
    let mut cfg = base_peer_config()?;
    insert_json(&mut cfg, "mode", &serde_json::json!("router"))?;
    insert_json(
        &mut cfg,
        "listen/endpoints",
        &serde_json::json!(listen_locators),
    )?;
    insert_json(&mut cfg, "scouting/delay", &serde_json::json!(0))?;
    insert_json(
        &mut cfg,
        "connect/exit_on_failure",
        &serde_json::json!(false),
    )?;
    insert_json(
        &mut cfg,
        "transport/auth/usrpwd/dictionary_file",
        &serde_json::json!(auth.dict_path.to_string_lossy()),
    )?;
    Ok(cfg)
}

pub(crate) fn build_peer_config(
    connect_locator: &str,
    auth: &PeerAuth,
    connect_timeout_ms: i64,
    exit_on_failure: bool,
    retry_init_ms: u64,
    retry_max_ms: u64,
) -> Result<zenoh::Config, String> {
    ensure_rustls_provider();
    let mut cfg = base_peer_config()?;
    insert_json(&mut cfg, "mode", &serde_json::json!("client"))?;
    insert_json(
        &mut cfg,
        "connect/endpoints",
        &serde_json::json!([connect_locator]),
    )?;
    insert_json(
        &mut cfg,
        "connect/timeout_ms",
        &serde_json::json!(connect_timeout_ms),
    )?;
    insert_json(
        &mut cfg,
        "connect/exit_on_failure",
        &serde_json::json!(exit_on_failure),
    )?;
    insert_json(
        &mut cfg,
        "connect/retry",
        &serde_json::json!({
            "period_init_ms": retry_init_ms,
            "period_max_ms": retry_max_ms,
            "period_increase_factor": 2,
        }),
    )?;
    insert_json(&mut cfg, "scouting/delay", &serde_json::json!(0))?;
    insert_json(
        &mut cfg,
        "transport/auth/usrpwd",
        &serde_json::json!({
            "user": auth.user,
            "password": auth.password,
        }),
    )?;
    Ok(cfg)
}

fn insert_json(cfg: &mut zenoh::Config, path: &str, val: &serde_json::Value) -> Result<(), String> {
    let encoded = serde_json::to_string(val).map_err(|err| err.to_string())?;
    cfg.insert_json5(path, &encoded)
        .map_err(|err| format!("zenoh config `{path}`: {err}"))
}
