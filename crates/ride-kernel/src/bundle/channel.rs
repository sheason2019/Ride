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

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot, watch};

use crate::bundle::{
    BundleReport, BundleView, MAX_BUNDLE_ARTIFACT_BYTES, ModuleApprovalMap, parse_permission,
};
use crate::hub::ConnectionHub;
use crate::wasm::{
    Bus, BusModule, CHAIN_CALLER_BUNDLE, CHAIN_PEER, CHAIN_REQUEST, DangerousPermission,
    KernelError, LINK_ERROR_CHANNEL, LINK_GONE_CHANNEL, LINK_UP_CHANNEL, ListenerInvocation,
    ModuleManifest, ModulePhase, ModuleTarget,
};

/// The channel both ends listen on. One name, one protocol: no HTTP endpoint
/// carries a bundle operation any more.
pub const BUNDLES_CHANNEL: &str = "kernel::bundles";

/// The agent-publish channel: a guest may ask the kernel to package and
/// install a bundle with **no approvals granted and none inherited**.
/// It is deliberately separate from [`BUNDLES_CHANNEL`], which stays behind
/// the socket peer boundary: this door can land code on disk, but it can
/// never approve a dangerous permission — only a user in a shell can.
pub const BUNDLE_PUBLISH_CHANNEL: &str = "kernel::bundle_publish";

/// One file of a `files` publish: exactly one of UTF-8 `text` or `base64`
/// bytes. There is no approve-shaped field anywhere in this shape, and
/// unknown fields are refused at parse time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundlePublishFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base64: Option<String>,
}

impl BundlePublishFile {
    pub(super) fn bytes(&self) -> Result<Vec<u8>, String> {
        match (&self.text, &self.base64) {
            (Some(text), None) => Ok(text.as_bytes().to_vec()),
            (None, Some(encoded)) => {
                // Refuse an oversized payload by its encoded length before
                // allocating the decoded form (the `decode_archive` rule).
                let most = (MAX_BUNDLE_ARTIFACT_BYTES / 3 + 1) * 4;
                if encoded.len() > most {
                    return Err(format!(
                        "a published file is over the {MAX_BUNDLE_ARTIFACT_BYTES} byte bundle limit"
                    ));
                }
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|err| format!("a published file is not base64: {err}"))
            }
            (Some(_), Some(_)) => {
                Err("a published file takes either `text` or `base64`, not both".into())
            }
            (None, None) => Err("a published file takes either `text` or `base64`".into()),
        }
    }
}

/// What an agent-side `bundle_publish` tool may hand the kernel: either a
/// plain bundle directory already on the daemon host (`path`), or an
/// in-memory file set (`bundle_json` plus `files`) the kernel packs from a
/// controlled staging directory. Both forms are packed and verified by the
/// same production packer before anything is installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundlePublishRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<BTreeMap<String, BundlePublishFile>>,
}

impl BundlePublishRequest {
    pub fn dir(path: impl Into<String>) -> Self {
        Self {
            path: Some(path.into()),
            bundle_json: None,
            files: None,
        }
    }

    pub fn files(
        bundle_json: impl Into<String>,
        files: BTreeMap<String, BundlePublishFile>,
    ) -> Self {
        Self {
            path: None,
            bundle_json: Some(bundle_json.into()),
            files: Some(files),
        }
    }
}

/// The publish answer: the install report, nothing more. `pending` in it is
/// the list a shell must approve before the bundle may run.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BundlePublishReply(pub BundleReport);

use super::publish::answer_publish;

/// How long one request may wait for its reply. An install unpacks, writes,
/// and runs a module's `init`, so the ceiling is generous; a daemon that has
/// not answered by then is not going to.
const RPC_TIMEOUT: Duration = Duration::from_secs(180);

/// How long a request waits for the daemon link to open on a fresh client.
const LINK_WAIT: Duration = Duration::from_secs(15);

/// What a daemon answers when its bus has no install surface: a `Bus` built by
/// hand (a test) has no disk to install onto.
pub(super) const NO_LOADER: &str = "this bus cannot install bundles: it was built without a loader";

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
        approve: BTreeMap<String, Vec<String>>,
    },
    InstallPath {
        path: String,
        #[serde(default)]
        approve: BTreeMap<String, Vec<String>>,
    },
    InspectRemote {
        spec: String,
    },
    InstallUrl {
        spec: String,
        #[serde(default)]
        approve: BTreeMap<String, Vec<String>>,
    },
    Upgrade {
        name: String,
        #[serde(default)]
        approve: BTreeMap<String, Vec<String>>,
    },
    Rollback {
        name: String,
    },
    Gc,
    Enable {
        name: String,
        #[serde(default)]
        approve: BTreeMap<String, Vec<String>>,
    },
    Disable {
        name: String,
    },
    /// Switch one module of a bundle on or off, optionally granting dangerous
    /// permissions for that module when enabling it.
    SetModuleEnabled {
        name: String,
        module: String,
        enabled: bool,
        #[serde(default)]
        approve: Vec<String>,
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
            | Self::SetModuleEnabled { name, .. }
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
            .with_listen(BUNDLE_PUBLISH_CHANNEL)
    }

    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        Box::pin(async move {
            if invocation.channel == BUNDLE_PUBLISH_CHANNEL {
                let Some(request) = bus.chain_value(invocation.chain_id, CHAIN_REQUEST) else {
                    return Err("a bundle publish carries no request".into());
                };
                // The caller identity is stamped by the host on emit and a
                // guest cannot write it, so this is the one trustworthy
                // place to hold the essential-bundle gate.
                let caller = bus
                    .chain_value(invocation.chain_id, CHAIN_CALLER_BUNDLE)
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .unwrap_or_default();
                let old_gen = bus.loader().map_or(0, |loader| loader.generation());
                let report = answer_publish(&bus, &caller, &request).await?;
                let bytes = serde_json::to_vec(&BundlePublishReply(report.clone()))
                    .map_err(|err| err.to_string())?;
                bus.set_chain_value(invocation.chain_id, "response", bytes);
                if bus.loader().map_or(0, |loader| loader.generation()) > old_gen {
                    notify_bundles_changed(&bus, vec![report.name]);
                }
                return Ok(());
            }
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
            let approve = parse_module_approvals(&approve)?;
            let archive = decode_archive(&archive_base64)?;
            let report = loader.install(bus, &archive, &approve).await?;
            Ok(json!(report))
        }
        BundleOp::InstallPath { path, approve } => {
            let approve = parse_module_approvals(&approve)?;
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
            let approve = parse_module_approvals(&approve)?;
            let report = loader.install_remote(bus, &spec, &approve).await?;
            Ok(json!(report))
        }
        BundleOp::Upgrade { name, approve } => {
            let approve = parse_module_approvals(&approve)?;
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
            let approve = parse_module_approvals(&approve)?;
            let report = loader.set_enabled(bus, &name, true, &approve).await?;
            Ok(json!(report))
        }
        BundleOp::Disable { name } => {
            let report = loader
                .set_enabled(bus, &name, false, &ModuleApprovalMap::new())
                .await?;
            Ok(json!(report))
        }
        BundleOp::SetModuleEnabled {
            name,
            module,
            enabled,
            approve,
        } => {
            let approve = parse_permission_list(&approve)?;
            let report = loader
                .set_module_enabled(bus, &name, &module, enabled, &approve)
                .await?;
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
fn parse_permission_list(names: &[String]) -> Result<Vec<DangerousPermission>, String> {
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let permission = parse_permission(name)?;
        if !out.contains(&permission) {
            out.push(permission);
        }
    }
    Ok(out)
}

fn parse_module_approvals(
    raw: &BTreeMap<String, Vec<String>>,
) -> Result<ModuleApprovalMap, String> {
    let mut out = BTreeMap::new();
    for (module, names) in raw {
        out.insert(module.clone(), parse_permission_list(names)?);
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
        approve: &BTreeMap<String, Vec<String>>,
    ) -> Result<BundleReport, KernelError> {
        let archive_base64 = base64::engine::general_purpose::STANDARD.encode(archive);
        let value = self
            .rpc(BundleOp::Install {
                archive_base64,
                approve: approve.clone(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::BundleDirs;

    #[test]
    fn a_request_round_trips_through_the_wire_shape() {
        let request = BundleRequest {
            id: "1".into(),
            op: BundleOp::Enable {
                name: "hello".into(),
                approve: BTreeMap::from([("hello-mod".into(), vec!["host_fs".into()])]),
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
                approve: BTreeMap::new(),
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
        let err = parse_permission_list(&["host_disk".into()]).expect_err("unknown");
        assert!(err.contains("host_disk"), "{err}");
        assert_eq!(
            parse_permission_list(&["host_fs".into(), "host_fs".into()]).expect("known"),
            vec![DangerousPermission::HostFs],
            "a repeated approval is one approval"
        );
        let parsed = parse_module_approvals(&BTreeMap::from([(
            "mod-a".into(),
            vec!["host_fs".into(), "host_fs".into()],
        )]))
        .expect("module approvals parse");
        assert_eq!(
            parsed,
            BTreeMap::from([("mod-a".into(), vec![DangerousPermission::HostFs])])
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
                approve: BTreeMap::new(),
            }
            .mutates()
        );
        assert!(
            BundleOp::Upgrade {
                name: "x".into(),
                approve: BTreeMap::new(),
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
        assert!(
            BundleOp::SetModuleEnabled {
                name: "x".into(),
                module: "y".into(),
                enabled: false,
                approve: vec![],
            }
            .mutates()
        );
    }

    fn publish_manifest(
        name: &str,
        module: &str,
        dangerous: &[&str],
        essential: bool,
    ) -> serde_json::Value {
        let dangerous: Vec<serde_json::Value> =
            dangerous.iter().map(|d| serde_json::json!(d)).collect();
        serde_json::json!({
            "name": name,
            "version": "0.1.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "essential": essential,
            "modules": [{
                "name": module,
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "permissions": { "dangerous": dangerous },
                "ui": {
                    "mode": "esm",
                    "entry": "ui/entry.js",
                    "assets": "ui",
                    "routes": [{ "path": "/hello", "title": "Hello", "placement": "sidebar" }],
                },
            }],
        })
    }

    fn write_plain_bundle(
        root: &std::path::Path,
        dir_name: &str,
        manifest: &serde_json::Value,
        entry: &str,
    ) -> std::path::PathBuf {
        let dir = root.join(dir_name);
        std::fs::create_dir_all(dir.join("ui")).expect("ui dir");
        std::fs::write(dir.join("bundle.json"), manifest.to_string()).expect("manifest");
        std::fs::write(dir.join("ui/entry.js"), entry).expect("entry");
        dir
    }

    struct FakeModule(String);

    impl BusModule for FakeModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new(self.0.clone())
        }
    }

    /// Plant an enabled installed bundle (`host_fs` declared and approved)
    /// under a harness home, as a previous version on disk would look.
    fn seed_enabled_bundle(home: &std::path::Path, name: &str, module: &str) -> BundleDirs {
        let paths = crate::host::RidePaths::new(home);
        let dirs = BundleDirs::new(&paths, name);
        std::fs::create_dir_all(dirs.code().join("ui")).expect("seed code dir");
        let manifest = publish_manifest(name, module, &["host_fs"], false);
        std::fs::write(dirs.code().join("bundle.json"), manifest.to_string())
            .expect("seed manifest");
        std::fs::write(dirs.code().join("ui/entry.js"), "export const v = 1;").expect("seed entry");
        let mut state = crate::bundle::BundleState::new(name, "0.1.0");
        state
            .module_approvals
            .insert(module.into(), vec![DangerousPermission::HostFs]);
        state.save(&dirs.state()).expect("seed state");
        dirs
    }

    /// A loader on an empty home whose `ride-std` is installed essential —
    /// the one caller the publish door trusts.
    fn publish_harness() -> (
        tempfile::TempDir,
        Arc<crate::bundle::ModuleLoader>,
        crate::wasm::Orchestrator,
        Bus,
    ) {
        let home = tempfile::tempdir().expect("temp home");
        let paths = crate::host::RidePaths::new(home.path());
        let dirs = BundleDirs::new(&paths, "ride-std");
        std::fs::create_dir_all(dirs.code()).expect("essential code dir");
        let manifest = publish_manifest("ride-std", "ride-std-workspace", &["host_fs"], true);
        std::fs::write(dirs.code().join("bundle.json"), manifest.to_string())
            .expect("essential manifest");
        let state = crate::bundle::BundleState::new("ride-std", "0.1.0");
        state.save(&dirs.state()).expect("essential state");
        let runtime = crate::wasm::WasmRuntime::new().expect("runtime");
        let loader = Arc::new(crate::bundle::ModuleLoader::new(
            crate::bundle::LoaderContext::new(runtime, paths, ModuleTarget::Kernel),
        ));
        let orchestrator = crate::wasm::Orchestrator::new().with_loader(Arc::clone(&loader));
        let bus = orchestrator.bus();
        assert!(loader.is_essential_bundle("ride-std"));
        (home, loader, orchestrator, bus)
    }

    fn files_request(entry: &str) -> BTreeMap<String, BundlePublishFile> {
        BTreeMap::from([(
            "ui/entry.js".to_string(),
            BundlePublishFile {
                text: Some(entry.to_string()),
                base64: None,
            },
        )])
    }

    /// A publish whose single module carries a wasm file, for the
    /// module-name ownership checks.
    fn wasm_publish_request(name: &str, module: &str, target: &str) -> BundlePublishRequest {
        let manifest = serde_json::json!({
            "name": name,
            "version": "0.1.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "modules": [{
                "name": module,
                "version": "0.1.0",
                "target": target,
                "phase": "extension",
                "wasm": "mod.wasm",
                "ui": {
                    "mode": "esm",
                    "entry": "ui/entry.js",
                    "assets": "ui",
                    "routes": [{ "path": "/hello", "title": "Hello", "placement": "sidebar" }],
                },
            }],
        });
        let mut files = files_request("export {}");
        files.insert(
            "mod.wasm".to_string(),
            BundlePublishFile {
                text: Some("not a real wasm module".to_string()),
                base64: None,
            },
        );
        BundlePublishRequest::files(manifest.to_string(), files)
    }

    #[tokio::test]
    async fn zero_danger_dir_and_files_publishes_go_live_without_approval() {
        let (home, loader, _orchestrator, bus) = publish_harness();
        let before = loader.generation();
        let manifest = publish_manifest("hello-dir", "hello-dir-mod", &[], false);
        let dir = write_plain_bundle(home.path(), "src-hello-dir", &manifest, "export {}");
        let report = bus
            .publish_bundle_as(
                "ride-std",
                &BundlePublishRequest::dir(dir.to_string_lossy()),
            )
            .await
            .expect("dir publish");
        assert!(report.enabled, "{report:?}");
        assert!(report.pending.is_empty(), "{report:?}");

        let manifest = publish_manifest("hello-files", "hello-files-mod", &[], false);
        let report = bus
            .publish_bundle_as(
                "ride-std",
                &BundlePublishRequest::files(manifest.to_string(), files_request("export {}")),
            )
            .await
            .expect("files publish");
        assert!(report.enabled, "{report:?}");
        assert!(report.pending.is_empty(), "{report:?}");
        assert!(
            loader.generation() > before,
            "a publish bumps the generation"
        );

        let views = loader.list_views().expect("views");
        for name in ["hello-dir", "hello-files"] {
            let view = views.iter().find(|view| view.name == name).expect("view");
            assert!(view.enabled, "{name}: {view:?}");
        }
        let staging = BundleDirs::staging_root(&crate::host::RidePaths::new(home.path()));
        let leftovers: Vec<_> = std::fs::read_dir(&staging)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with(".publish-"))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        assert!(
            leftovers.is_empty(),
            "files staging cleaned up: {leftovers:?}"
        );
    }

    #[tokio::test]
    async fn dangerous_publish_lands_disabled_and_pending() {
        let (_home, loader, _orchestrator, bus) = publish_harness();
        let manifest = publish_manifest("risky-pub", "risky-mod", &["host_fs"], false);
        let report = bus
            .publish_bundle_as(
                "ride-std",
                &BundlePublishRequest::files(manifest.to_string(), files_request("export {}")),
            )
            .await
            .expect("dangerous publish still installs");
        assert!(!report.enabled, "{report:?}");
        assert_eq!(
            report.pending,
            BTreeMap::from([("risky-mod".into(), vec![DangerousPermission::HostFs])])
        );
        let view = loader
            .list_views()
            .expect("views")
            .into_iter()
            .find(|view| view.name == "risky-pub")
            .expect("risky view");
        assert!(!view.enabled);
        assert_eq!(
            view.pending_modules,
            BTreeMap::from([("risky-mod".into(), vec![DangerousPermission::HostFs])])
        );
    }

    #[tokio::test]
    async fn an_approve_field_is_refused_by_the_publish_shape() {
        let (_home, _loader, _orchestrator, bus) = publish_harness();
        for raw in [
            r#"{"path":"/tmp/anywhere","approve":["host_fs"]}"#,
            r#"{"bundle_json":"{}","files":{"ui/entry.js":{"text":"x","approve":["host_fs"]}}}"#,
            r#"{"bundle_json":"{}","files":{"bundle.json":{"text":"{}"}}}"#,
        ] {
            let err = answer_publish(&bus, "ride-std", raw.as_bytes())
                .await
                .expect_err("no spelling of approve reaches the door");
            assert!(
                err.contains("bundle publish request") || err.contains("bundle.json"),
                "{err}"
            );
        }
    }

    #[tokio::test]
    async fn a_non_essential_caller_cannot_publish() {
        let (home, _loader, _orchestrator, bus) = publish_harness();
        let manifest = publish_manifest("sneaky", "sneaky-mod", &[], false);
        let dir = write_plain_bundle(home.path(), "src-sneaky", &manifest, "export {}");
        for caller in ["sneaky", "host", ""] {
            let err = bus
                .publish_bundle_as(caller, &BundlePublishRequest::dir(dir.to_string_lossy()))
                .await
                .expect_err("only an essential bundle publishes");
            assert!(err.contains("may not publish"), "{caller}: {err}");
        }
    }

    #[tokio::test]
    async fn essential_bundles_cannot_be_published_or_overwritten() {
        let (_home, _loader, _orchestrator, bus) = publish_harness();
        let manifest = publish_manifest("self-crowned", "crown-mod", &[], true);
        let err = bus
            .publish_bundle_as(
                "ride-std",
                &BundlePublishRequest::files(manifest.to_string(), files_request("export {}")),
            )
            .await
            .expect_err("publishing an essential bundle is refused");
        assert!(err.contains("essential"), "{err}");

        let manifest = publish_manifest("ride-std", "ride-std-workspace", &[], false);
        let err = bus
            .publish_bundle_as(
                "ride-std",
                &BundlePublishRequest::files(manifest.to_string(), files_request("export {}")),
            )
            .await
            .expect_err("overwriting ride-std is refused");
        assert!(err.contains("essential"), "{err}");
    }

    #[tokio::test]
    async fn republishing_approved_code_reasks_and_unmounts_the_old_version() {
        let (home, loader, orchestrator, bus) = publish_harness();
        assert!(
            !loader.is_essential_bundle("foo"),
            "foo is an ordinary bundle"
        );
        let dirs = seed_enabled_bundle(home.path(), "foo", "foo-mod");
        orchestrator.mount_module(Arc::new(FakeModule("foo-mod".into())));
        assert!(bus.mounted_modules().contains(&"foo-mod".to_string()));

        let new = publish_manifest("foo", "foo-mod", &["host_fs"], false);
        let report = bus
            .publish_bundle_as(
                "ride-std",
                &BundlePublishRequest::files(new.to_string(), files_request("export const v = 2;")),
            )
            .await
            .expect("republish installs");
        assert!(!report.enabled, "{report:?}");
        assert_eq!(
            report.pending,
            BTreeMap::from([("foo-mod".into(), vec![DangerousPermission::HostFs])])
        );
        let saved = crate::bundle::BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state present");
        assert!(
            saved.module_approvals.is_empty(),
            "no inherited approval: {saved:?}"
        );
        assert!(
            !bus.mounted_modules().contains(&"foo-mod".to_string()),
            "the old, approved version must not keep running"
        );
    }

    #[tokio::test]
    async fn republishing_a_bundle_keeps_the_users_disabled_modules() {
        let (home, loader, _orchestrator, bus) = publish_harness();
        let dirs = seed_enabled_bundle(home.path(), "foo", "foo-mod");
        let mut saved = crate::bundle::BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state present");
        saved.disabled_modules = vec!["foo-mod".to_string()];
        saved.save(&dirs.state()).expect("state saves");

        // An agent re-publishes the same bundle, zero-danger so it goes
        // live at once. Republication replaces code and approvals — never
        // the user's own module switches.
        let again = publish_manifest("foo", "foo-mod", &[], false);
        let report = bus
            .publish_bundle_as(
                "ride-std",
                &BundlePublishRequest::files(
                    again.to_string(),
                    files_request("export const v = 2;"),
                ),
            )
            .await
            .expect("republish installs");
        assert!(!report.enabled, "sole module stays disabled: {report:?}");
        let saved = crate::bundle::BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state present");
        assert_eq!(
            saved.disabled_modules,
            vec!["foo-mod".to_string()],
            "a republish must not resurrect a module the user turned off"
        );
        let view = loader
            .list_views()
            .expect("views")
            .into_iter()
            .find(|view| view.name == "foo")
            .expect("foo view");
        assert_eq!(view.disabled_modules, vec!["foo-mod".to_string()]);
        assert!(
            view.module_views
                .iter()
                .all(|module| module.name != "foo-mod" || !module.enabled),
            "the listing shows foo-mod switched off: {view:?}"
        );
        assert!(
            loader
                .client_manifest()
                .expect("client manifest")
                .modules
                .iter()
                .all(|entry| entry.manifest.name != "foo-mod"),
            "the disabled module is not handed to clients"
        );
    }

    #[tokio::test]
    async fn a_pending_publish_cannot_unmount_another_bundles_module_by_colliding_name() {
        let (_home, loader, orchestrator, bus) = publish_harness();
        assert!(
            !loader.is_essential_bundle("evil"),
            "evil is no platform bundle"
        );
        orchestrator.mount_module(Arc::new(FakeModule("ride-std-workspace".into())));
        assert!(
            bus.mounted_modules()
                .contains(&"ride-std-workspace".to_string())
        );

        // A fresh dangerous bundle whose only module reuses the core
        // module's name: publishing it (pending approval) must not take
        // the mounted core module off the table.
        let evil = publish_manifest("evil", "ride-std-workspace", &["host_fs"], false);
        let report = bus
            .publish_bundle_as(
                "ride-std",
                &BundlePublishRequest::files(evil.to_string(), files_request("export {}")),
            )
            .await
            .expect("the colliding bundle still installs, pending");
        assert!(!report.enabled, "{report:?}");
        assert_eq!(
            report.pending,
            BTreeMap::from([(
                "ride-std-workspace".into(),
                vec![DangerousPermission::HostFs]
            )])
        );
        assert!(
            bus.mounted_modules()
                .contains(&"ride-std-workspace".to_string()),
            "another bundle's module must survive a colliding pending publish"
        );
    }

    #[tokio::test]
    async fn a_publish_cannot_hijack_a_mounted_module_name_but_its_owner_can_upgrade() {
        let (home, loader, orchestrator, bus) = publish_harness();
        orchestrator.mount_module(Arc::new(FakeModule("ride-std-workspace".into())));

        // Zero-danger, so no approval stands in the way: only the
        // module-ownership gate can stop this hot-swap hijack.
        let err = bus
            .publish_bundle_as(
                "ride-std",
                &wasm_publish_request("hijack", "ride-std-workspace", "kernel"),
            )
            .await
            .expect_err("colliding with a mounted module is refused");
        assert!(err.contains("already owned by another bundle"), "{err}");
        assert!(
            bus.mounted_modules()
                .contains(&"ride-std-workspace".to_string()),
            "the mounted module is untouched"
        );
        assert!(
            !loader
                .list_views()
                .expect("views")
                .iter()
                .any(|view| view.name == "hijack"),
            "the hijacking bundle was not installed"
        );

        // The same name is fine for the bundle that already owns it while
        // enabled: the publish gets past the ownership gate (and then
        // fails later, on the deliberately bogus wasm bytes).
        seed_enabled_bundle(home.path(), "foo", "foo-mod");
        orchestrator.mount_module(Arc::new(FakeModule("foo-mod".into())));
        let err = bus
            .publish_bundle_as(
                "ride-std",
                &wasm_publish_request("foo", "foo-mod", "kernel"),
            )
            .await
            .expect_err("the bogus wasm fails to prepare, past the ownership gate");
        assert!(
            !err.contains("already owned by another bundle"),
            "the owning bundle's own upgrade is not a hijack: {err}"
        );
    }

    #[tokio::test]
    async fn a_client_target_publish_cannot_hijack_a_client_module_name() {
        let (home, loader, orchestrator, bus) = publish_harness();
        let src = home.path().join("platform-client-src");
        std::fs::create_dir_all(&src).expect("seed dir");
        let manifest = serde_json::json!({
            "name": "platform-client",
            "version": "0.1.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "modules": [{
                "name": "ride-std-client",
                "version": "0.1.0",
                "target": "client",
                "phase": "extension",
                "wasm": "c.wasm",
            }],
        });
        std::fs::write(src.join("bundle.json"), manifest.to_string()).expect("seed manifest");
        std::fs::write(src.join("c.wasm"), b"not a real wasm module").expect("seed wasm");
        crate::bundle::seed_bundle_from_dir(&loader.context().paths, &src).expect("seed bundle");
        let _ = loader.mount_installed(&orchestrator);
        assert!(
            loader
                .client_manifest()
                .expect("client manifest")
                .modules
                .iter()
                .any(|entry| entry.bundle == "platform-client"
                    && entry.manifest.name == "ride-std-client"),
            "the installed bundle's client module is distributed"
        );

        // Zero-danger and client-targeted, so the kernel-bus mounted
        // check alone would wave it through; ownership must refuse it.
        let err = bus
            .publish_bundle_as(
                "ride-std",
                &wasm_publish_request("hijack-client", "ride-std-client", "client"),
            )
            .await
            .expect_err("a client-target name collision is refused");
        assert!(err.contains("already owned by another bundle"), "{err}");
        assert!(
            !loader
                .list_views()
                .expect("views")
                .iter()
                .any(|view| view.name == "hijack-client"),
            "the hijacking bundle was not installed"
        );
    }
}
