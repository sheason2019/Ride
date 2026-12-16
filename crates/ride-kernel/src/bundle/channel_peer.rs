//! Peer-side handle (`BundleChannel`) and module (`PeerBundleModule`) for
//! `kernel::bundles` RPCs and pushed listing updates.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures::future::BoxFuture;
use serde_json::Value;
use tokio::sync::{broadcast, oneshot, watch};

use super::channel::{BUNDLES_CHANNEL, BundleChangeNotice, BundleMessage, BundleOp, BundleRequest};
use crate::bundle::{BundleReport, BundleView};
use crate::wasm::{
    Bus, BusModule, BusTopology, KernelError, LINK_ERROR_CHANNEL, LINK_GONE_CHANNEL,
    LINK_UP_CHANNEL, ListenRole, ListenerInvocation, ModuleManifest,
};

const RPC_TIMEOUT: Duration = Duration::from_secs(180);
const LINK_WAIT: Duration = Duration::from_secs(15);

/// What both ends keep: the requests waiting for an answer, the latest listing,
/// and whether the daemon link is open.
pub(crate) struct BundleChannelState {
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, KernelError>>>>,
    bundles: watch::Sender<Option<Vec<BundleView>>>,
    changes: broadcast::Sender<BundleChangeNotice>,
    linked: watch::Sender<bool>,
    link_error: watch::Sender<Option<String>>,
}

impl BundleChannelState {
    pub(crate) fn new() -> Self {
        let (bundles, _) = watch::channel(None);
        let (changes, _) = broadcast::channel(64);
        let (linked, _) = watch::channel(false);
        let (link_error, _) = watch::channel(None);
        Self {
            pending: Mutex::new(HashMap::new()),
            bundles,
            changes,
            linked,
            link_error,
        }
    }
}

/// The client's end: turns replies into the answers pending calls wait on,
/// folds `Changed` into the watch a screen draws, and seeds that watch with one
/// `List` whenever the link opens.
pub struct PeerBundleModule {
    state: Arc<BundleChannelState>,
}

impl PeerBundleModule {
    pub(crate) fn new(state: Arc<BundleChannelState>) -> Self {
        Self { state }
    }
}

impl BusModule for PeerBundleModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("peer-bundles")
            .with_listen(BUNDLES_CHANNEL, ListenRole::Default)
            .with_listen(LINK_UP_CHANNEL, ListenRole::Projector)
            .with_listen(LINK_GONE_CHANNEL, ListenRole::Projector)
            .with_listen(LINK_ERROR_CHANNEL, ListenRole::Projector)
    }

    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            match invocation.channel.as_str() {
                LINK_UP_CHANNEL => {
                    state.link_error.send_replace(None);
                    state.linked.send_replace(true);
                    crate::wasm::wasm_executor().spawn(async move {
                        let _ = BundleChannel { bus, state }.list().await;
                    });
                }
                LINK_ERROR_CHANNEL => {
                    let bytes = bus.network.request(invocation.chain_id);
                    let msg = serde_json::from_slice::<Value>(&bytes)
                        .ok()
                        .and_then(|val| {
                            let status = val["failure"]["status"].as_u64();
                            let text = val["failure"]["message"]
                                .as_str()
                                .or_else(|| val["message"].as_str())
                                .unwrap_or_default()
                                .trim();
                            match (status, text.is_empty()) {
                                (Some(code), false) => Some(format!("HTTP {code}: {text}")),
                                (Some(code), true) => Some(format!("HTTP {code}")),
                                (None, false) => Some(text.to_string()),
                                (None, true) => None,
                            }
                        })
                        .or_else(|| {
                            bus.connections()
                                .and_then(|hub| hub.last_error())
                                .map(|err| err.to_string())
                        });
                    state.link_error.send_replace(msg);
                }
                LINK_GONE_CHANNEL => {
                    state.linked.send_replace(false);
                    state
                        .pending
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clear();
                }
                _ => {
                    let request = bus.network.request(invocation.chain_id);
                    let Ok(message) = serde_json::from_slice::<BundleMessage>(&request) else {
                        return Ok(());
                    };
                    match message {
                        BundleMessage::Reply {
                            id,
                            ok,
                            data,
                            error,
                        } => {
                            let waiter = state
                                .pending
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .remove(&id);
                            let Some(waiter) = waiter else {
                                return Ok(());
                            };
                            let result = if ok {
                                Ok(data.unwrap_or(Value::Null))
                            } else {
                                Err(KernelError::Refused(
                                    error
                                        .unwrap_or_else(|| {
                                            "the daemon refused the request".to_string()
                                        })
                                        .to_string(),
                                ))
                            };
                            let _ = waiter.send(result);
                        }
                        BundleMessage::Changed {
                            generation,
                            changed_bundles,
                            bundles,
                        } => {
                            let _ = state.changes.send(BundleChangeNotice {
                                generation,
                                changed_bundles,
                                bundles: bundles.clone(),
                            });
                            state.bundles.send_replace(Some(bundles));
                        }
                    }
                }
            }
            Ok(())
        })
    }
}

/// The handle a client keeps: one type for every shell, so the TUI, the GUI,
/// and the CLI-shaped client cannot drift apart.
#[derive(Clone)]
pub struct BundleChannel {
    bus: Bus,
    state: Arc<BundleChannelState>,
}

impl BundleChannel {
    pub(crate) fn new(bus: Bus, state: Arc<BundleChannelState>) -> Self {
        Self { bus, state }
    }

    /// The latest listing, pushed whenever the daemon broadcasts a change.
    pub fn watch(&self) -> watch::Receiver<Option<Vec<BundleView>>> {
        self.state.bundles.subscribe()
    }

    pub fn changes(&self) -> broadcast::Receiver<BundleChangeNotice> {
        self.state.changes.subscribe()
    }

    pub fn linked_watch(&self) -> watch::Receiver<bool> {
        self.state.linked.subscribe()
    }

    pub fn link_error_watch(&self) -> watch::Receiver<Option<String>> {
        self.state.link_error.subscribe()
    }

    pub async fn peer_manifest(&self) -> Result<crate::bundle::PeerBundleManifest, KernelError> {
        let value = self.rpc(BundleOp::PeerManifest).await?;
        serde_json::from_value(value).map_err(|err| KernelError::internal(err.to_string()))
    }

    pub async fn list(&self) -> Result<Vec<BundleView>, KernelError> {
        let value = self.rpc(BundleOp::List).await?;
        let bundles: Vec<BundleView> =
            serde_json::from_value(value).map_err(|err| KernelError::internal(err.to_string()))?;
        self.state.bundles.send_replace(Some(bundles.clone()));
        Ok(bundles)
    }

    pub async fn version(&self) -> Result<Value, KernelError> {
        self.rpc(BundleOp::Version).await
    }

    pub async fn topology(&self) -> Result<BusTopology, KernelError> {
        let value = self.rpc(BundleOp::Topology).await?;
        serde_json::from_value(value).map_err(|err| KernelError::internal(err.to_string()))
    }

    pub async fn set_bus_order(
        &self,
        channel: &str,
        role: ListenRole,
        modules: Vec<String>,
    ) -> Result<BusTopology, KernelError> {
        let value = self
            .rpc(BundleOp::SetBusOrder {
                channel: channel.to_string(),
                role,
                modules,
            })
            .await?;
        serde_json::from_value(value).map_err(|err| KernelError::internal(err.to_string()))
    }

    pub async fn install(
        &self,
        archive: Vec<u8>,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        let archive_base64 = base64::engine::general_purpose::STANDARD.encode(archive);
        let value = self
            .rpc(BundleOp::Install {
                archive_base64,
                approve: approve.clone(),
                approve_channels: BTreeMap::new(),
            })
            .await?;
        report_of(value)
    }

    pub async fn inspect_remote(
        &self,
        spec: &str,
    ) -> Result<crate::bundle::RemoteBundlePreview, KernelError> {
        let value = self
            .rpc(BundleOp::InspectRemote {
                spec: spec.to_string(),
            })
            .await?;
        serde_json::from_value(value).map_err(|err| KernelError::internal(err.to_string()))
    }

    pub async fn install_url(
        &self,
        spec: &str,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        let value = self
            .rpc(BundleOp::InstallUrl {
                spec: spec.to_string(),
                approve: approve.clone(),
                approve_channels: BTreeMap::new(),
            })
            .await?;
        report_of(value)
    }

    pub async fn install_path(
        &self,
        path: &str,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        let value = self
            .rpc(BundleOp::InstallPath {
                path: path.to_string(),
                approve: approve.clone(),
                approve_channels: BTreeMap::new(),
            })
            .await?;
        report_of(value)
    }

    pub async fn upgrade(
        &self,
        name: &str,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        let value = self
            .rpc(BundleOp::Upgrade {
                name: name.to_string(),
                approve: approve.clone(),
                approve_channels: BTreeMap::new(),
            })
            .await?;
        report_of(value)
    }

    pub async fn rollback(&self, name: &str) -> Result<BundleReport, KernelError> {
        let value = self
            .rpc(BundleOp::Rollback {
                name: name.to_string(),
            })
            .await?;
        report_of(value)
    }

    pub async fn gc(&self) -> Result<crate::bundle::GcReport, KernelError> {
        let value = self.rpc(BundleOp::Gc).await?;
        serde_json::from_value(value).map_err(|err| KernelError::internal(err.to_string()))
    }

    pub async fn set_enabled(
        &self,
        name: &str,
        enabled: bool,
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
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
        report_of(self.rpc(op).await?)
    }

    pub async fn set_module_enabled(
        &self,
        name: &str,
        module: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        report_of(
            self.rpc(BundleOp::SetModuleEnabled {
                name: name.to_string(),
                module: module.to_string(),
                enabled,
                approve: approve.to_vec(),
                approve_channels: Vec::new(),
            })
            .await?,
        )
    }

    pub async fn remove(&self, name: &str, purge: bool) -> Result<Value, KernelError> {
        self.rpc(BundleOp::Remove {
            name: name.to_string(),
            purge,
        })
        .await
    }

    async fn rpc(&self, op: BundleOp) -> Result<Value, KernelError> {
        let id = uuid::Uuid::new_v4().to_string();
        let request = BundleRequest { id: id.clone(), op };
        let request = serde_json::to_string(&request)
            .map_err(|err| KernelError::internal(err.to_string()))?;
        let (tx, rx) = oneshot::channel();
        self.state
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id.clone(), tx);
        let outcome = self.exchange(&request, rx).await;
        self.state
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id);
        outcome
    }

    async fn exchange(
        &self,
        request: &str,
        rx: oneshot::Receiver<Result<Value, KernelError>>,
    ) -> Result<Value, KernelError> {
        self.wait_linked().await?;
        let hub = self
            .bus
            .connections()
            .ok_or_else(|| KernelError::Unavailable("no socket hub on this client".to_string()))?;
        hub.deliver(None, BUNDLES_CHANNEL, request.to_string())?;
        match tokio::time::timeout(RPC_TIMEOUT, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(KernelError::Unavailable(
                "the daemon link closed before it answered".to_string(),
            )),
            Err(_) => Err(KernelError::Timeout(format!(
                "the daemon did not answer in {}s",
                RPC_TIMEOUT.as_secs()
            ))),
        }
    }

    async fn wait_linked(&self) -> Result<(), KernelError> {
        let mut linked = self.state.linked.subscribe();
        if *linked.borrow() {
            return Ok(());
        }
        match tokio::time::timeout(LINK_WAIT, linked.wait_for(|open| *open)).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(_)) => Err(KernelError::Unavailable(
                "the bundle channel closed".to_string(),
            )),
            Err(_) => Err(self
                .bus
                .connections()
                .and_then(|hub| hub.last_error())
                .unwrap_or_else(|| {
                    KernelError::Unavailable("the daemon link is not open yet".to_string())
                })),
        }
    }
}

fn report_of(value: Value) -> Result<BundleReport, KernelError> {
    serde_json::from_value(value).map_err(|err| KernelError::internal(err.to_string()))
}
