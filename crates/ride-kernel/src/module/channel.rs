//! Host-owned package management RPC over the kernel Zenoh bus
//! (`host/kernel#modules`).

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use zenoh::pubsub::Subscriber;
use zenoh::sample::Locality;

use crate::module::{
    BatchInstallReport, CandidateCatalogSnapshot, CandidateSourceView, GcReport,
    MAX_MODULE_ARTIFACT_BYTES, ModuleReport, ModuleView, PeerModuleManifest, RemoteModulePreview,
};
use crate::permissions::canonicalize_permission_id;
use crate::wasm::{
    Bus, KernelError, ModuleKey, RequestNode, RequestOptions, ZenohGuard, run_zenoh_sync,
};
use crate::zenoh_proto::{WirePubMeta, bus_pub_key};

pub const MODULES_CHANNEL: &str = "host/kernel#modules";
pub const MODULES_INSTALL_CHANNEL: &str = "host/kernel#modules/install";
const PEER_RPC_TIMEOUT: Duration = Duration::from_secs(180);

pub(super) const NO_LOADER: &str =
    "this bus cannot install module packages: it was built without a loader";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ModuleOp {
    List,
    Version,
    PeerManifest,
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
    InstallBatch {
        specs: Vec<String>,
    },
    Rollback {
        package_id: String,
    },
    Gc,
    Enable {
        package_id: String,
        #[serde(default)]
        approve: Vec<String>,
    },
    Disable {
        package_id: String,
    },
    Remove {
        package_id: String,
        #[serde(default)]
        purge: bool,
    },
    CandidateList,
    CandidateSubscribe {
        reference: String,
    },
    CandidateUnsubscribe {
        reference: String,
    },
    CandidateSetEnabled {
        reference: String,
        enabled: bool,
    },
    CandidateRefresh {
        #[serde(default)]
        reference: Option<String>,
    },
    CandidateUpgrade {
        #[serde(default = "default_true")]
        refresh: bool,
    },
}

fn default_true() -> bool {
    true
}

impl ModuleOp {
    fn mutates(&self) -> bool {
        !matches!(
            self,
            Self::List
                | Self::Version
                | Self::PeerManifest
                | Self::InspectRemote { .. }
                | Self::Gc
                | Self::CandidateList
                | Self::CandidateSubscribe { .. }
                | Self::CandidateUnsubscribe { .. }
                | Self::CandidateSetEnabled { .. }
                | Self::CandidateRefresh { .. }
        )
    }

    fn module_id_hint(&self) -> Option<String> {
        match self {
            Self::Rollback { package_id }
            | Self::Enable { package_id, .. }
            | Self::Disable { package_id }
            | Self::Remove { package_id, .. } => Some(package_id.clone()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleChangeNotice {
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub changed_modules: Vec<String>,
    pub modules: Vec<ModuleView>,
}

pub(crate) struct ModuleChannelState {
    modules: watch::Sender<Option<Vec<ModuleView>>>,
    changes: broadcast::Sender<ModuleChangeNotice>,
    _sub: Option<ZenohGuard<Subscriber<()>>>,
}

impl ModuleChannelState {
    pub(crate) fn new(bus: &Bus) -> Self {
        let (modules, _) = watch::channel(None);
        let (changes, _) = broadcast::channel(64);
        let sub = bus_pub_key(MODULES_CHANNEL).ok().and_then(|key| {
            let session = bus.session().clone();
            let allowed_origin = match bus.role() {
                crate::wasm::NodeRole::Central => Locality::SessionLocal,
                crate::wasm::NodeRole::Peer => Locality::Any,
            };
            let modules_tx = modules.clone();
            let changes_tx = changes.clone();
            run_zenoh_sync(async move {
                session
                    .declare_subscriber(&key)
                    .allowed_origin(allowed_origin)
                    .callback(move |sample| {
                        let Some(att) = sample.attachment() else {
                            return;
                        };
                        let Ok(meta) = serde_json::from_slice::<WirePubMeta>(&att.to_bytes())
                        else {
                            return;
                        };
                        if !ModuleKey::new(&meta.caller).is_host() {
                            return;
                        }
                        let Ok(notice) = serde_json::from_slice::<ModuleChangeNotice>(
                            &sample.payload().to_bytes(),
                        ) else {
                            return;
                        };
                        let next_modules = notice.modules.clone();
                        let _ = changes_tx.send(notice);
                        modules_tx.send_replace(Some(next_modules));
                    })
                    .await
                    .ok()
                    .map(ZenohGuard::new)
            })
        });
        Self {
            modules,
            changes,
            _sub: sub,
        }
    }
}

#[derive(Clone)]
pub struct ModuleChannel {
    bus: Bus,
    state: Arc<ModuleChannelState>,
}

impl ModuleRpcExt for ModuleChannel {
    async fn call_module_raw(
        &self,
        channel: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, KernelError> {
        self.bus
            .request_typed(
                ModuleKey::host("peer"),
                None,
                channel,
                payload,
                RequestOptions {
                    node: RequestNode::Auto,
                    allow_draining: false,
                    target: None,
                    timeout_ms: Some(
                        u64::try_from(PEER_RPC_TIMEOUT.as_millis()).unwrap_or(180_000),
                    ),
                    trace_id: None,
                },
                false,
            )
            .await
    }
}

impl ModuleChannel {
    pub(crate) fn new(bus: Bus, state: Arc<ModuleChannelState>) -> Self {
        Self { bus, state }
    }

    pub fn watch(&self) -> watch::Receiver<Option<Vec<ModuleView>>> {
        self.state.modules.subscribe()
    }

    pub fn changes(&self) -> broadcast::Receiver<ModuleChangeNotice> {
        self.state.changes.subscribe()
    }

    pub async fn list(&self) -> Result<Vec<ModuleView>, KernelError> {
        let modules = ModuleRpcExt::list(self).await?;
        self.state.modules.send_replace(Some(modules.clone()));
        Ok(modules)
    }
}

/// Shared typed RPC facade for `host/kernel#modules`, reused by both
/// `ModuleChannel` (peer bus) and `ZenohRpc` (CLI one-shot peer).
pub trait ModuleRpcExt {
    fn call_module_raw(
        &self,
        channel: &str,
        payload: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, KernelError>> + Send;

    fn call_module_op(
        &self,
        op: ModuleOp,
    ) -> impl std::future::Future<Output = Result<Value, KernelError>> + Send
    where
        Self: Sync,
    {
        async move {
            let payload =
                serde_json::to_vec(&op).map_err(|err| KernelError::internal(err.to_string()))?;
            let raw = self.call_module_raw(MODULES_CHANNEL, payload).await?;
            if raw.is_empty() {
                return Ok(Value::Null);
            }
            serde_json::from_slice(&raw).map_err(|err| KernelError::internal(err.to_string()))
        }
    }

    fn call_module_typed<T: serde::de::DeserializeOwned>(
        &self,
        op: ModuleOp,
    ) -> impl std::future::Future<Output = Result<T, KernelError>> + Send
    where
        Self: Sync,
    {
        async move {
            let value = self.call_module_op(op).await?;
            serde_json::from_value(value).map_err(|err| KernelError::internal(err.to_string()))
        }
    }

    fn peer_manifest(
        &self,
    ) -> impl std::future::Future<Output = Result<PeerModuleManifest, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_module_typed(ModuleOp::PeerManifest)
    }

    fn list(&self) -> impl std::future::Future<Output = Result<Vec<ModuleView>, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_module_typed(ModuleOp::List)
    }

    fn version(&self) -> impl std::future::Future<Output = Result<Value, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_module_op(ModuleOp::Version)
    }

    fn install(
        &self,
        archive: Vec<u8>,
        approve: &[String],
    ) -> impl std::future::Future<Output = Result<ModuleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let approve = approve.to_vec();
        async move {
            let frame = encode_install_frame(&approve, &archive).map_err(KernelError::internal)?;
            let raw = self.call_module_raw(MODULES_INSTALL_CHANNEL, frame).await?;
            serde_json::from_slice(&raw).map_err(|err| KernelError::internal(err.to_string()))
        }
    }

    fn inspect_remote(
        &self,
        spec: &str,
    ) -> impl std::future::Future<Output = Result<RemoteModulePreview, KernelError>> + Send
    where
        Self: Sync,
    {
        let spec = spec.to_string();
        self.call_module_typed(ModuleOp::InspectRemote { spec })
    }

    fn install_url(
        &self,
        spec: &str,
        approve: &[String],
    ) -> impl std::future::Future<Output = Result<ModuleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let spec = spec.to_string();
        let approve = approve.to_vec();
        self.call_module_typed(ModuleOp::InstallUrl { spec, approve })
    }

    fn install_batch(
        &self,
        specs: &[String],
    ) -> impl std::future::Future<Output = Result<BatchInstallReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let specs = specs.to_vec();
        self.call_module_typed(ModuleOp::InstallBatch { specs })
    }

    fn install_path(
        &self,
        path: &str,
        approve: &[String],
    ) -> impl std::future::Future<Output = Result<ModuleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let path = path.to_string();
        let approve = approve.to_vec();
        self.call_module_typed(ModuleOp::InstallPath { path, approve })
    }

    fn rollback(
        &self,
        id: &str,
    ) -> impl std::future::Future<Output = Result<ModuleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let id = id.to_string();
        async move {
            let package_id = crate::module::CanonicalId::parse(&id)
                .map_err(KernelError::invalid)?
                .into_string();
            self.call_module_typed(ModuleOp::Rollback { package_id })
                .await
        }
    }

    fn gc(&self) -> impl std::future::Future<Output = Result<GcReport, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_module_typed(ModuleOp::Gc)
    }

    fn set_enabled(
        &self,
        id: &str,
        enabled: bool,
        approve: &[String],
    ) -> impl std::future::Future<Output = Result<ModuleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let id = id.to_string();
        let approve = approve.to_vec();
        async move {
            let package_id = crate::module::CanonicalId::parse(&id)
                .map_err(KernelError::invalid)?
                .into_string();
            let op = if enabled {
                ModuleOp::Enable {
                    package_id,
                    approve,
                }
            } else {
                ModuleOp::Disable { package_id }
            };
            self.call_module_typed(op).await
        }
    }

    fn remove(
        &self,
        id: &str,
        purge: bool,
    ) -> impl std::future::Future<Output = Result<Value, KernelError>> + Send
    where
        Self: Sync,
    {
        let id = id.to_string();
        async move {
            let package_id = crate::module::CanonicalId::parse(&id)
                .map_err(KernelError::invalid)?
                .into_string();
            self.call_module_op(ModuleOp::Remove { package_id, purge })
                .await
        }
    }

    fn candidate_list(
        &self,
    ) -> impl std::future::Future<Output = Result<CandidateCatalogSnapshot, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_module_typed(ModuleOp::CandidateList)
    }

    fn candidate_subscribe(
        &self,
        reference: &str,
    ) -> impl std::future::Future<Output = Result<CandidateSourceView, KernelError>> + Send
    where
        Self: Sync,
    {
        let reference = reference.to_string();
        self.call_module_typed(ModuleOp::CandidateSubscribe { reference })
    }

    fn candidate_unsubscribe(
        &self,
        reference: &str,
    ) -> impl std::future::Future<Output = Result<Value, KernelError>> + Send
    where
        Self: Sync,
    {
        let reference = reference.to_string();
        self.call_module_op(ModuleOp::CandidateUnsubscribe { reference })
    }

    fn candidate_set_enabled(
        &self,
        reference: &str,
        enabled: bool,
    ) -> impl std::future::Future<Output = Result<CandidateSourceView, KernelError>> + Send
    where
        Self: Sync,
    {
        let reference = reference.to_string();
        self.call_module_typed(ModuleOp::CandidateSetEnabled { reference, enabled })
    }

    fn candidate_refresh(
        &self,
        reference: Option<&str>,
    ) -> impl std::future::Future<Output = Result<CandidateCatalogSnapshot, KernelError>> + Send
    where
        Self: Sync,
    {
        let reference = reference.map(str::to_string);
        self.call_module_typed(ModuleOp::CandidateRefresh { reference })
    }

    fn candidate_upgrade(
        &self,
        refresh: bool,
    ) -> impl std::future::Future<Output = Result<BatchInstallReport, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_module_typed(ModuleOp::CandidateUpgrade { refresh })
    }
}

async fn notify_if_advanced(
    bus: &crate::wasm::Bus,
    old_gen: u64,
    id_hint: Option<String>,
    data: &Value,
) {
    let new_gen = super::bus_loader(bus).map_or(0, |loader| loader.generation());
    if new_gen > old_gen {
        let mut changed_modules = Vec::new();
        if let Some(mod_id) =
            id_hint.or_else(|| data.get("id").and_then(Value::as_str).map(str::to_string))
        {
            changed_modules.push(mod_id);
        } else if let Some(results) = data.get("results").and_then(Value::as_array) {
            for item in results {
                if let Some(id) = item
                    .get("report")
                    .and_then(|r| r.get("id"))
                    .and_then(Value::as_str)
                {
                    let id = id.to_string();
                    if !changed_modules.contains(&id) {
                        changed_modules.push(id);
                    }
                }
            }
        }
        broadcast_changed(bus, new_gen, changed_modules).await;
    }
}

pub(crate) async fn handle_module_rpc(
    bus: &crate::wasm::Bus,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    if payload.is_empty() {
        return Err("a module request carries no payload".into());
    }
    let op: ModuleOp =
        serde_json::from_slice(payload).map_err(|err| format!("module request: {err}"))?;
    let mutates = op.mutates();
    let id_hint = op.module_id_hint();
    let old_gen = super::bus_loader(bus).map_or(0, |loader| loader.generation());
    let data = answer(bus, op).await?;
    if mutates {
        notify_if_advanced(bus, old_gen, id_hint, &data).await;
    }
    serde_json::to_vec(&data).map_err(|err| err.to_string())
}

pub(crate) async fn handle_module_install(
    bus: &crate::wasm::Bus,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let Some(loader) = super::bus_loader(bus) else {
        return Err(NO_LOADER.to_string());
    };
    let (approve, archive) = decode_install_frame(payload)?;
    let perms = parse_permission_list(&approve)?;
    validate_archive_bytes(archive)?;
    let old_gen = loader.generation();
    let data = json!(loader.install(bus, archive, &perms).await?);
    notify_if_advanced(bus, old_gen, None, &data).await;
    serde_json::to_vec(&data).map_err(|err| err.to_string())
}

async fn answer(bus: &crate::wasm::Bus, op: ModuleOp) -> Result<Value, String> {
    let Some(loader) = super::bus_loader(bus) else {
        return Err(NO_LOADER.to_string());
    };
    match op {
        ModuleOp::List => Ok(json!(loader.list_views()?)),
        ModuleOp::Version => Ok(json!({
            "version": crate::build_info::BUILD_INFO.version,
            "git_sha": crate::build_info::BUILD_INFO.git_sha,
            "build_time": crate::build_info::BUILD_INFO.build_time,
            "protocol": crate::foundation::PROTOCOL_VERSION,
            "mounted": bus.mounted_modules(),
            "modules": loader.list_views()?,
        })),
        ModuleOp::PeerManifest => Ok(json!(loader.peer_manifest()?)),
        ModuleOp::InstallPath { path, approve } => {
            let perms = parse_permission_list(&approve)?;
            Ok(json!(
                loader
                    .install_path(bus, std::path::Path::new(&path), &perms)
                    .await?
            ))
        }
        ModuleOp::InspectRemote { spec } => Ok(json!(loader.inspect_remote(&spec).await?)),
        ModuleOp::InstallUrl { spec, approve } => {
            let perms = parse_permission_list(&approve)?;
            Ok(json!(loader.install_remote(bus, &spec, &perms).await?))
        }
        ModuleOp::InstallBatch { specs } => {
            Ok(json!(loader.install_remote_batch(bus, &specs).await?))
        }
        ModuleOp::Rollback { package_id } => Ok(json!(loader.rollback(bus, &package_id).await?)),
        ModuleOp::Gc => Ok(json!(loader.gc_blobs().await?)),
        ModuleOp::Enable {
            package_id,
            approve,
        } => {
            let perms = parse_permission_list(&approve)?;
            Ok(json!(
                loader.set_enabled(bus, &package_id, true, &perms).await?
            ))
        }
        ModuleOp::Disable { package_id } => Ok(json!(
            loader.set_enabled(bus, &package_id, false, &[]).await?
        )),
        ModuleOp::Remove { package_id, purge } => {
            loader.remove(bus, &package_id, purge).await?;
            Ok(json!({ "removed": package_id }))
        }
        ModuleOp::CandidateList => Ok(json!(loader.candidate_snapshot()?)),
        ModuleOp::CandidateSubscribe { reference } => {
            Ok(json!(loader.candidate_subscribe(&reference).await?))
        }
        ModuleOp::CandidateUnsubscribe { reference } => {
            let removed = loader.candidate_unsubscribe(&reference).await?;
            Ok(json!({ "removed": removed }))
        }
        ModuleOp::CandidateSetEnabled { reference, enabled } => Ok(json!(
            loader.candidate_set_enabled(&reference, enabled).await?
        )),
        ModuleOp::CandidateRefresh { reference } => {
            Ok(json!(loader.candidate_refresh(reference.as_deref()).await?))
        }
        ModuleOp::CandidateUpgrade { refresh } => {
            Ok(json!(loader.candidate_upgrade(bus, refresh).await?))
        }
    }
}

fn parse_permission_list(raw: &[String]) -> Result<Vec<String>, String> {
    let mut perms = Vec::new();
    for token in raw {
        let p = canonicalize_permission_id(token)?;
        if !perms.contains(&p) {
            perms.push(p);
        }
    }
    Ok(perms)
}

async fn broadcast_changed(bus: &crate::wasm::Bus, generation: u64, changed_modules: Vec<String>) {
    let Some(loader) = super::bus_loader(bus) else {
        return;
    };
    let Ok(modules) = loader.list_views() else {
        return;
    };
    let Ok(bytes) = serde_json::to_vec(&ModuleChangeNotice {
        generation,
        changed_modules,
        modules,
    }) else {
        return;
    };
    let _ = bus
        .publish_from(
            crate::wasm::ModuleKey::host("kernel"),
            None,
            MODULES_CHANNEL,
            bytes,
            crate::wasm::PublishOptions {
                congestion: crate::wasm::BusCongestion::Block,
                priority: crate::wasm::BusPriority::InteractiveHigh,
                ..Default::default()
            },
        )
        .await;
}

pub fn notify_modules_changed(bus: &crate::wasm::Bus, changed_modules: Vec<String>) {
    let Some(loader) = super::bus_loader(bus) else {
        return;
    };
    let generation = loader.generation();
    let bus = bus.clone();
    crate::wasm::wasm_executor().spawn(async move {
        broadcast_changed(&bus, generation, changed_modules).await;
    });
}

fn is_oci_archive_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b]) || bytes.get(257..262) == Some(b"ustar")
}

fn encode_install_frame(approve: &[String], archive: &[u8]) -> Result<Vec<u8>, String> {
    let header = serde_json::to_vec(approve).map_err(|err| err.to_string())?;
    let len = u32::try_from(header.len())
        .map_err(|_| "module install approval header exceeds u32::MAX".to_string())?;
    let mut frame = Vec::with_capacity(4 + header.len() + archive.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(archive);
    Ok(frame)
}

fn decode_install_frame(payload: &[u8]) -> Result<(Vec<String>, &[u8]), String> {
    if payload.len() < 4 {
        return Err("module install frame missing header length".into());
    }
    let hdr_len = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
    let body_start = 4usize
        .checked_add(hdr_len)
        .filter(|&end| end <= payload.len())
        .ok_or_else(|| "module install frame header length out of bounds".to_string())?;
    let approve: Vec<String> = serde_json::from_slice(&payload[4..body_start])
        .map_err(|err| format!("invalid module install header: {err}"))?;
    Ok((approve, &payload[body_start..]))
}

fn validate_archive_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_MODULE_ARTIFACT_BYTES {
        return Err(format!(
            "a package artifact may be at most {MAX_MODULE_ARTIFACT_BYTES} bytes"
        ));
    }
    if !is_oci_archive_bytes(bytes) {
        return Err("an install payload is an OCI tar archive (.oci.tar / .oci.tar.gz); zip archives are not accepted".into());
    }
    Ok(())
}

pub(crate) struct ModuleControlModule;

impl crate::wasm::BusModule for ModuleControlModule {
    fn manifest(&self) -> crate::wasm::ModuleManifest {
        crate::wasm::ModuleManifest::new("host/modules")
    }

    fn subscriptions(&self) -> Vec<String> {
        vec![
            MODULES_CHANNEL.to_string(),
            MODULES_INSTALL_CHANNEL.to_string(),
        ]
    }

    fn deliver_publish(
        &self,
        _bus: &crate::wasm::Bus,
        _delivery: crate::wasm::Delivery,
    ) -> futures::future::BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn deliver_kernel(
        &self,
        bus: &crate::wasm::Bus,
        delivery: crate::wasm::Delivery,
    ) -> futures::future::BoxFuture<'_, Result<Vec<u8>, KernelError>> {
        let bus = bus.clone();
        Box::pin(async move {
            if !delivery.meta.caller.is_host() {
                return Err(KernelError::Forbidden(
                    "module control plane requires host caller".into(),
                ));
            }
            let res = if delivery.meta.channel == MODULES_INSTALL_CHANNEL {
                handle_module_install(&bus, &delivery.payload).await
            } else {
                handle_module_rpc(&bus, &delivery.payload).await
            };
            res.map_err(KernelError::Refused)
        })
    }
}

impl ModuleRpcExt for crate::zenoh_net::ZenohRpc {
    async fn call_module_raw(
        &self,
        channel: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, KernelError> {
        self.request(channel, payload, crate::zenoh_net::rpc::RPC_TIMEOUT)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_op_round_trips_through_the_wire_shape() {
        let op = ModuleOp::Enable {
            package_id: "local/hello".into(),
            approve: vec!["host/kernel:fs".into()],
        };
        let text = serde_json::to_string(&op).expect("serializes");
        assert!(text.contains("\"op\":\"enable\""), "{text}");
        let read: ModuleOp = serde_json::from_str(&text).expect("parses");
        assert!(matches!(read, ModuleOp::Enable { .. }));
    }

    #[test]
    fn an_unknown_permission_is_refused_rather_than_ignored() {
        let err = parse_permission_list(&["host_disk".into()]).expect_err("invalid format");
        assert!(err.contains("host_disk"), "{err}");
        let perms = parse_permission_list(&["host/kernel:fs".into(), "host/kernel:fs".into()])
            .expect("perms parse");
        assert_eq!(perms, vec!["host/kernel:fs".to_string()]);
    }

    #[test]
    fn an_install_payload_must_be_an_oci_tar_archive() {
        let frame =
            encode_install_frame(&["host/kernel:fs".into()], b"\x1f\x8brest").expect("encodes");
        let (approve, archive) = decode_install_frame(&frame).expect("decodes");
        assert_eq!(approve, vec!["host/kernel:fs"]);
        assert_eq!(archive, b"\x1f\x8brest");
        assert!(validate_archive_bytes(archive).is_ok());

        assert!(validate_archive_bytes(b"not an archive").is_err());
        assert!(validate_archive_bytes(b"PK\x03\x04rest").is_err());
        assert!(decode_install_frame(&[0, 0]).is_err());
        assert!(decode_install_frame(&[0, 0, 0, 99, b'[']).is_err());
    }

    #[test]
    fn only_a_mutating_op_asks_for_a_broadcast() {
        assert!(!ModuleOp::List.mutates());
        assert!(!ModuleOp::Version.mutates());
        assert!(
            ModuleOp::InstallUrl {
                spec: "owner/repo".into(),
                approve: vec![],
            }
            .mutates()
        );
        assert!(ModuleOp::CandidateUpgrade { refresh: true }.mutates());
        assert!(!ModuleOp::CandidateList.mutates());
        assert!(!ModuleOp::CandidateRefresh { reference: None }.mutates());
        assert!(
            ModuleOp::Remove {
                package_id: "local/x".into(),
                purge: false
            }
            .mutates()
        );
    }
}
