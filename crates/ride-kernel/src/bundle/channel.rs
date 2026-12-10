//! The code-bundle door, as a native `ride-network` channel.
//!
//! Both ends are ordinary [`BusModule`]s, so the door exists before any guest
//! does: a daemon with zero installed bundles answers an install, and a daemon
//! whose `ride-std` is mid-swap keeps answering too. The wire is the same
//! `{channel, source, value}` envelope every other request rides, which means a
//! CLI, a TUI, and a GUI all knock on the one door over the one socket.
//!
//! The shape is request/reply: [`BundleRequest`] carries an `id` and one
//! [`BundleOp`], and every mutating op is followed by a [`BundleMessage::Changed`]
//! broadcast so an online screen refreshes without polling. `Reply` is
//! answerable — the daemon sends it back to the peer that asked; `Changed` is
//! fanned out to every live link.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot, watch};

use crate::bundle::{BundleReport, BundleView, MAX_BUNDLE_ARTIFACT_BYTES, parse_permission};
use crate::hub::ConnectionHub;
use crate::wasm::{
    Bus, BusModule, CHAIN_PEER, CHAIN_REQUEST, DangerousPermission, KernelError,
    LINK_ERROR_CHANNEL, LINK_GONE_CHANNEL, LINK_UP_CHANNEL, ListenerInvocation, ModuleManifest,
    ModulePhase, ModuleTarget,
};

/// The channel both ends listen on. One name, one protocol: no HTTP endpoint
/// carries a bundle operation any more.
pub const BUNDLES_CHANNEL: &str = "kernel::bundles";

/// How long one request may wait for its reply. An install unpacks, writes,
/// and runs a module's `init`, so the ceiling is generous; a daemon that has
/// not answered by then is not going to.
const RPC_TIMEOUT: Duration = Duration::from_secs(180);

/// How long a request waits for the daemon link to open on a fresh client.
const LINK_WAIT: Duration = Duration::from_secs(15);

/// What a daemon answers when its bus has no install surface: a `Bus` built by
/// hand (a test) has no disk to install onto.
const NO_LOADER: &str = "this bus cannot install bundles: it was built without a loader";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleRequest {
    pub id: String,
    #[serde(flatten)]
    pub op: BundleOp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BundleOp {
    List,
    /// The protocol version, what is mounted, and every installed bundle.
    Version,
    ClientManifest,
    Install {
        archive_base64: String,
        #[serde(default)]
        approve: Vec<String>,
    },
    InstallPath {
        path: String,
        #[serde(default)]
        approve: Vec<String>,
    },
    InspectRemote {
        spec: String,
    },
    InstallUrl {
        spec: String,
        #[serde(default)]
        approve: Vec<String>,
    },
    Upgrade {
        name: String,
        #[serde(default)]
        approve: Vec<String>,
    },
    Rollback {
        name: String,
    },
    Gc,
    Enable {
        name: String,
        #[serde(default)]
        approve: Vec<String>,
    },
    Disable {
        name: String,
    },
    Remove {
        name: String,
        #[serde(default)]
        purge: bool,
    },
}

impl BundleOp {
    /// Whether running it changes what is on disk or on the table, which is
    /// what decides if every client hears a `Changed` afterwards.
    fn mutates(&self) -> bool {
        !matches!(
            self,
            Self::List
                | Self::Version
                | Self::ClientManifest
                | Self::InspectRemote { .. }
                | Self::Gc
        )
    }

    fn bundle_name_hint(&self) -> Option<String> {
        match self {
            Self::Upgrade { name, .. }
            | Self::Rollback { name }
            | Self::Enable { name, .. }
            | Self::Disable { name }
            | Self::Remove { name, .. } => Some(name.clone()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BundleMessage {
    Reply {
        id: String,
        ok: bool,
        #[serde(default)]
        data: Option<Value>,
        #[serde(default)]
        error: Option<String>,
    },
    Changed {
        #[serde(default)]
        generation: u64,
        #[serde(default)]
        changed_bundles: Vec<String>,
        bundles: Vec<BundleView>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleChangeNotice {
    pub generation: u64,
    pub changed_bundles: Vec<String>,
    pub bundles: Vec<BundleView>,
}

/// The daemon's end: parses a request off the chain, runs it against the
/// [`crate::bundle::ModuleLoader`], replies to the peer, and broadcasts the new
/// listing when something changed.
pub struct KernelBundleModule;

impl BusModule for KernelBundleModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("kernel-bundles")
            .with_target(ModuleTarget::Kernel)
            .with_phase(ModulePhase::Core)
            .with_listen(BUNDLES_CHANNEL)
    }

    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        Box::pin(async move {
            let Some(request) = bus.chain_value(invocation.chain_id, CHAIN_REQUEST) else {
                return Err("a bundle chain carries no request".into());
            };
            let BundleRequest { id, op } =
                serde_json::from_slice(&request).map_err(|err| format!("bundle request: {err}"))?;
            let peer = bus
                .chain_value(invocation.chain_id, CHAIN_PEER)
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .ok_or_else(|| "a bundle request names no peer".to_string())?;
            let hub = bus
                .connections()
                .ok_or_else(|| "no socket hub on this host".to_string())?;
            let mutates = op.mutates();
            let name_hint = op.bundle_name_hint();
            let old_gen = bus.loader().map_or(0, |loader| loader.generation());
            let mut changed_bundles = Vec::new();
            let mut succeeded = false;
            let reply = match answer(&bus, op).await {
                Ok(data) => {
                    succeeded = true;
                    if let Some(name) = name_hint.or_else(|| {
                        data.get("name")
                            .and_then(|value| value.as_str())
                            .map(str::to_string)
                    }) {
                        changed_bundles.push(name);
                    }
                    BundleMessage::Reply {
                        id,
                        ok: true,
                        data: Some(data),
                        error: None,
                    }
                }
                Err(err) => BundleMessage::Reply {
                    id,
                    ok: false,
                    data: None,
                    error: Some(err),
                },
            };
            let text = serde_json::to_string(&reply).map_err(|err| err.to_string())?;
            hub.deliver(Some(&peer), BUNDLES_CHANNEL, text)
                .map_err(|err| err.reason())?;
            if succeeded && mutates {
                let new_gen = bus.loader().map_or(0, |loader| loader.generation());
                if new_gen > old_gen {
                    broadcast(&bus, &hub, new_gen, changed_bundles);
                }
            }
            Ok(())
        })
    }
}

/// One op against the loader. Every failure is a sentence a person can act on;
/// the wire puts it in `Reply::error`.
async fn answer(bus: &Bus, op: BundleOp) -> Result<Value, String> {
    let Some(loader) = bus.loader() else {
        return Err(NO_LOADER.to_string());
    };
    match op {
        BundleOp::List => Ok(json!(loader.list_views()?)),
        BundleOp::Version => Ok(json!({
            "version": crate::BUILD_INFO.version,
            "git_sha": crate::BUILD_INFO.git_sha,
            "build_time": crate::BUILD_INFO.build_time,
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "mounted": bus.mounted_modules(),
            "bundles": loader.list_views()?,
        })),
        BundleOp::ClientManifest => Ok(json!(loader.client_manifest()?)),
        BundleOp::Install {
            archive_base64,
            approve,
        } => {
            let approve = approved(&approve)?;
            let archive = decode_archive(&archive_base64)?;
            let report = loader.install(bus, &archive, &approve).await?;
            Ok(json!(report))
        }
        BundleOp::InstallPath { path, approve } => {
            let approve = approved(&approve)?;
            let report = loader
                .install_path(bus, std::path::Path::new(&path), &approve)
                .await?;
            Ok(json!(report))
        }
        BundleOp::InspectRemote { spec } => {
            let preview = loader.inspect_remote(&spec).await?;
            Ok(json!(preview))
        }
        BundleOp::InstallUrl { spec, approve } => {
            let approve = approved(&approve)?;
            let report = loader.install_remote(bus, &spec, &approve).await?;
            Ok(json!(report))
        }
        BundleOp::Upgrade { name, approve } => {
            let approve = approved(&approve)?;
            let report = loader.upgrade(bus, &name, &approve).await?;
            Ok(json!(report))
        }
        BundleOp::Rollback { name } => {
            let report = loader.rollback(bus, &name).await?;
            Ok(json!(report))
        }
        BundleOp::Gc => {
            let report = loader.gc_blobs().await?;
            Ok(json!(report))
        }
        BundleOp::Enable { name, approve } => {
            let approve = approved(&approve)?;
            let report = loader.set_enabled(bus, &name, true, &approve).await?;
            Ok(json!(report))
        }
        BundleOp::Disable { name } => {
            let report = loader.set_enabled(bus, &name, false, &[]).await?;
            Ok(json!(report))
        }
        BundleOp::Remove { name, purge } => {
            loader.remove(bus, &name, purge).await?;
            Ok(json!({ "removed": name }))
        }
    }
}

/// Fan the fresh listing out to every live link. No client connected is not an
/// error: the next one asks for its own copy.
fn broadcast(bus: &Bus, hub: &ConnectionHub, generation: u64, changed_bundles: Vec<String>) {
    let Some(loader) = bus.loader() else {
        return;
    };
    let Ok(bundles) = loader.list_views() else {
        return;
    };
    let Ok(text) = serde_json::to_string(&BundleMessage::Changed {
        generation,
        changed_bundles,
        bundles,
    }) else {
        return;
    };
    let _ = hub.deliver(None, BUNDLES_CHANNEL, text);
}

pub fn notify_bundles_changed(bus: &Bus, changed_bundles: Vec<String>) {
    let (Some(loader), Some(hub)) = (bus.loader(), bus.connections()) else {
        return;
    };
    broadcast(bus, &hub, loader.generation(), changed_bundles);
}

/// The approvals a request carries, by the spelling a manifest uses. An
/// unknown name is refused rather than ignored.
fn approved(names: &[String]) -> Result<Vec<DangerousPermission>, String> {
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let permission = parse_permission(name)?;
        if !out.contains(&permission) {
            out.push(permission);
        }
    }
    Ok(out)
}

/// Whether `bytes` starts like a tar (the `ustar` magic at offset 257) or a
/// gzip stream wrapping one.
fn is_oci_archive_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b]) || bytes.get(257..262) == Some(b"ustar")
}

/// The OCI tar archive an install carries, after the two cheap checks: a size
/// cap and the tar / gzip magic. Both run before the loader touches a disk.
fn decode_archive(encoded: &str) -> Result<Vec<u8>, String> {
    // base64 is 4 bytes per 3 decoded: refuse a payload whose decoded form
    // could not fit before allocating it.
    let most = (MAX_BUNDLE_ARTIFACT_BYTES / 3 + 1) * 4;
    if encoded.len() > most {
        return Err(format!(
            "a bundle artifact may be at most {MAX_BUNDLE_ARTIFACT_BYTES} bytes"
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|err| format!("the bundle payload is not base64: {err}"))?;
    if bytes.len() > MAX_BUNDLE_ARTIFACT_BYTES {
        return Err(format!(
            "a bundle artifact may be at most {MAX_BUNDLE_ARTIFACT_BYTES} bytes"
        ));
    }
    if !is_oci_archive_bytes(&bytes) {
        return Err("an install payload is an OCI tar archive (.oci.tar / .oci.tar.gz); zip archives are not accepted".into());
    }
    Ok(bytes)
}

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
pub struct ClientBundleModule {
    state: Arc<BundleChannelState>,
}

impl ClientBundleModule {
    pub(crate) fn new(state: Arc<BundleChannelState>) -> Self {
        Self { state }
    }
}

impl BusModule for ClientBundleModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("client-bundles")
            .with_target(ModuleTarget::Client)
            .with_phase(ModulePhase::Core)
            .with_listen(BUNDLES_CHANNEL)
            .with_listen(LINK_UP_CHANNEL)
            .with_listen(LINK_GONE_CHANNEL)
            .with_listen(LINK_ERROR_CHANNEL)
    }

    fn invoke_listener(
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
                    // The ask runs off this chain: waiting for its reply here
                    // would hold the very loop that delivers the reply.
                    crate::wasm::wasm_executor().spawn(async move {
                        let _ = BundleChannel { bus, state }.list().await;
                    });
                }
                LINK_ERROR_CHANNEL => {
                    let msg = bus
                        .chain_value(invocation.chain_id, CHAIN_REQUEST)
                        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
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
                    // A request cannot be answered on a link that is gone:
                    // drop every waiter so each caller wakes with "the link
                    // closed" instead of waiting out the RPC timeout.
                    state
                        .pending
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clear();
                }
                _ => {
                    let Some(request) = bus.chain_value(invocation.chain_id, CHAIN_REQUEST) else {
                        return Ok(());
                    };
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

    pub async fn client_manifest(
        &self,
    ) -> Result<crate::bundle::ClientBundleManifest, KernelError> {
        let value = self.rpc(BundleOp::ClientManifest).await?;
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

    pub async fn install(
        &self,
        archive: Vec<u8>,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let archive_base64 = base64::engine::general_purpose::STANDARD.encode(archive);
        let value = self
            .rpc(BundleOp::Install {
                archive_base64,
                approve: approve.to_vec(),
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
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let value = self
            .rpc(BundleOp::InstallUrl {
                spec: spec.to_string(),
                approve: approve.to_vec(),
            })
            .await?;
        report_of(value)
    }

    pub async fn install_path(
        &self,
        path: &str,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let value = self
            .rpc(BundleOp::InstallPath {
                path: path.to_string(),
                approve: approve.to_vec(),
            })
            .await?;
        report_of(value)
    }

    pub async fn upgrade(
        &self,
        name: &str,
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let value = self
            .rpc(BundleOp::Upgrade {
                name: name.to_string(),
                approve: approve.to_vec(),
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
        approve: &[String],
    ) -> Result<BundleReport, KernelError> {
        let op = if enabled {
            BundleOp::Enable {
                name: name.to_string(),
                approve: approve.to_vec(),
            }
        } else {
            BundleOp::Disable {
                name: name.to_string(),
            }
        };
        report_of(self.rpc(op).await?)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_round_trips_through_the_wire_shape() {
        let request = BundleRequest {
            id: "1".into(),
            op: BundleOp::Enable {
                name: "hello".into(),
                approve: vec!["host_fs".into()],
            },
        };
        let text = serde_json::to_string(&request).expect("serializes");
        assert!(text.contains("\"op\":\"enable\""), "{text}");
        let read: BundleRequest = serde_json::from_str(&text).expect("parses");
        assert_eq!(read.id, "1");
        assert!(matches!(read.op, BundleOp::Enable { .. }));

        let url_req = BundleRequest {
            id: "2".into(),
            op: BundleOp::InstallUrl {
                spec: "owner/repo".into(),
                approve: vec![],
            },
        };
        let url_text = serde_json::to_string(&url_req).expect("serializes");
        assert!(url_text.contains("\"op\":\"install_url\""), "{url_text}");
        assert!(matches!(
            serde_json::from_str::<BundleRequest>(&url_text)
                .expect("parses")
                .op,
            BundleOp::InstallUrl { .. }
        ));
    }

    #[test]
    fn an_unknown_permission_is_refused_rather_than_ignored() {
        let err = approved(&["host_disk".into()]).expect_err("unknown");
        assert!(err.contains("host_disk"), "{err}");
        assert_eq!(
            approved(&["host_fs".into(), "host_fs".into()]).expect("known"),
            vec![DangerousPermission::HostFs],
            "a repeated approval is one approval"
        );
    }

    #[test]
    fn an_install_payload_must_be_an_oci_tar_archive() {
        let garbage = base64::engine::general_purpose::STANDARD.encode(b"not an archive");
        assert!(decode_archive(&garbage).is_err());
        let zip = base64::engine::general_purpose::STANDARD.encode(b"PK\x03\x04rest");
        assert!(decode_archive(&zip).is_err(), "a zip is not accepted");
        let gz = base64::engine::general_purpose::STANDARD.encode(b"\x1f\x8brest");
        assert_eq!(decode_archive(&gz).expect("a tar.gz"), b"\x1f\x8brest");
        let mut tar = vec![0u8; 512];
        tar[257..262].copy_from_slice(b"ustar");
        let tar_b64 = base64::engine::general_purpose::STANDARD.encode(&tar);
        assert_eq!(decode_archive(&tar_b64).expect("a tar"), tar);
    }

    #[test]
    fn only_a_mutating_op_asks_for_a_broadcast() {
        assert!(!BundleOp::List.mutates());
        assert!(!BundleOp::Version.mutates());
        assert!(
            BundleOp::InstallUrl {
                spec: "owner/repo".into(),
                approve: vec![],
            }
            .mutates()
        );
        assert!(
            BundleOp::Upgrade {
                name: "x".into(),
                approve: vec![],
            }
            .mutates()
        );
        assert!(
            BundleOp::Remove {
                name: "x".into(),
                purge: false
            }
            .mutates()
        );
    }
}
