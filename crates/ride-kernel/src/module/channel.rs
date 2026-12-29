//! Host-owned package management RPC over the kernel Zenoh bus
//! (`host/kernel#modules`).

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use zenoh::pubsub::Subscriber;
use zenoh::sample::Locality;

use crate::identity::parse_channel_pattern;
use crate::module::{
    BatchInstallReport, CandidateCatalogSnapshot, CandidateSourceView, GcReport,
    MAX_MODULE_ARTIFACT_BYTES, ModuleReport, ModuleView, PeerModuleManifest, RemoteModulePreview,
};
use crate::wasm::{
    Bus, KernelError, ModuleKey, RequestNode, RequestOptions, ZenohGuard, run_zenoh_sync,
};
use crate::zenoh_proto::{WirePubMeta, bus_pub_key};

pub const MODULES_CHANNEL: &str = "kernel/modules";
pub const MODULES_INSTALL_CHANNEL: &str = "kernel/modules/install";
const PEER_RPC_TIMEOUT: Duration = Duration::from_secs(180);

pub(super) const NO_LOADER: &str =
    "this bus cannot install module packages: it was built without a loader";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ModuleOp {
    List,
    Version,
    PeerManifest,
    ResourceStats,
    ReportResourceSample {
        entry: crate::wasm::ResourceLogEntry,
    },
    InstallPath {
        path: String,
        #[serde(default)]
        approve: Vec<String>,
    },
    InspectRemote {
        spec: String,
    },
    InspectManifest {
        manifest_json: String,
    },
    ReadManifest {
        package_id: String,
        #[serde(default)]
        refresh: bool,
    },
    ReadPackageFiles {
        package_id: String,
    },
    HttpProbe {
        package_id: String,
        #[serde(default)]
        method: Option<String>,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        headers: std::collections::BTreeMap<String, String>,
        #[serde(default)]
        body: Option<String>,
    },
    BusProbe {
        package_id: String,
        channel: String,
        #[serde(default)]
        payload: Option<String>,
    },
    ReadLogs {
        package_id: String,
        #[serde(default)]
        tail_lines: Option<usize>,
        #[serde(default)]
        clear: bool,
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
                | Self::ResourceStats
                | Self::ReportResourceSample { .. }
                | Self::InspectRemote { .. }
                | Self::InspectManifest { .. }
                | Self::ReadManifest { .. }
                | Self::ReadPackageFiles { .. }
                | Self::HttpProbe { .. }
                | Self::BusProbe { .. }
                | Self::ReadLogs { .. }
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

    fn resource_stats(
        &self,
    ) -> impl std::future::Future<Output = Result<crate::wasm::NodeResourceSnapshot, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_module_typed(ModuleOp::ResourceStats)
    }

    fn report_resource_sample(
        &self,
        entry: crate::wasm::ResourceLogEntry,
    ) -> impl std::future::Future<Output = Result<(), KernelError>> + Send
    where
        Self: Sync,
    {
        async move {
            let _ = self
                .call_module_op(ModuleOp::ReportResourceSample { entry })
                .await?;
            Ok(())
        }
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

pub(crate) async fn collect_bus_resource_snapshot(
    bus: &crate::wasm::Bus,
    paths: crate::host::RidePaths,
) -> Result<crate::wasm::NodeResourceSnapshot, String> {
    let mut modules = bus.collect_module_resource_stats();
    let role = bus.role();
    let (modules, process) = tokio::task::spawn_blocking(move || {
        for item in &mut modules {
            let sandbox = paths.module_sandbox(&item.id);
            item.sandbox_disk_bytes = crate::wasm::telemetry::dir_size_bytes(&sandbox);
            let dirs = super::ModuleDirs::new(&paths, &item.id);
            item.code_disk_bytes = crate::wasm::telemetry::dir_size_bytes(&dirs.code());
        }
        (modules, crate::wasm::sample_self_process_stats())
    })
    .await
    .map_err(|err| format!("resource stats worker failed: {err}"))?;
    Ok(crate::wasm::NodeResourceSnapshot {
        role,
        captured_at_ms: crate::wasm::telemetry::now_unix_ms(),
        process: Some(process),
        modules,
    })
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
        ModuleOp::ResourceStats => Ok(json!(
            collect_bus_resource_snapshot(bus, loader.context.paths.clone()).await?
        )),
        ModuleOp::ReportResourceSample { entry } => {
            let log = loader.resource_log();
            tokio::task::spawn_blocking(move || log.append(entry))
                .await
                .map_err(|err| format!("resource log worker failed: {err}"))?
                .map_err(|err| format!("failed to write resource log: {err}"))?;
            Ok(json!({ "ok": true }))
        }
        ModuleOp::InstallPath { path, approve } => {
            let perms = parse_permission_list(&approve)?;
            Ok(json!(
                loader
                    .install_path(bus, std::path::Path::new(&path), &perms)
                    .await?
            ))
        }
        ModuleOp::InspectRemote { spec } => Ok(json!(loader.inspect_remote(&spec).await?)),
        ModuleOp::InspectManifest { manifest_json } => Ok(json!(
            super::install_helpers::inspect_manifest(&loader, &manifest_json)?
        )),
        ModuleOp::ReadManifest {
            package_id,
            refresh,
        } => Ok(json!(
            super::install_helpers::read_manifest(&loader, &package_id, refresh).await?
        )),
        ModuleOp::ReadPackageFiles { package_id } => Ok(json!(
            super::install_helpers::read_package_files(&loader, &package_id)?
        )),
        ModuleOp::HttpProbe {
            package_id,
            method,
            path,
            headers,
            body,
        } => Ok(json!(
            super::install_helpers::probe_module_http(
                bus,
                &loader,
                &package_id,
                method.as_deref(),
                path.as_deref(),
                &headers,
                body.as_deref(),
            )
            .await?
        )),
        ModuleOp::BusProbe {
            package_id,
            channel,
            payload,
        } => Ok(json!(
            super::install_helpers::probe_module_bus(
                bus,
                &loader,
                &package_id,
                &channel,
                payload.as_deref(),
            )
            .await?
        )),
        ModuleOp::ReadLogs {
            package_id,
            tail_lines,
            clear,
        } => Ok(json!(super::install_helpers::read_module_logs(
            bus,
            &loader,
            &package_id,
            tail_lines,
            clear,
        )?)),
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
        let p = parse_channel_pattern(token)?;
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
            let is_host = delivery.meta.caller.is_host();
            let is_install = delivery.meta.channel == MODULES_INSTALL_CHANNEL;
            if !is_host {
                let loader = super::bus_loader(&bus);
                check_guest_module_policy(loader.as_deref(), is_install, &delivery.payload)?;
            }
            let res = if is_install {
                handle_module_install(&bus, &delivery.payload).await
            } else {
                handle_module_rpc(&bus, &delivery.payload).await
            };
            res.map_err(KernelError::Refused)
        })
    }
}

fn check_guest_module_policy(
    loader: Option<&super::ModuleLoader>,
    is_install: bool,
    payload: &[u8],
) -> Result<(), KernelError> {
    if is_install {
        let (approve, _) = decode_install_frame(payload).map_err(KernelError::Refused)?;
        if !approve.is_empty() {
            return Err(KernelError::Forbidden(
                "guest callers cannot pre-approve permissions on module install".into(),
            ));
        }
        return Ok(());
    }
    if payload.is_empty() {
        return Ok(());
    }
    let op: ModuleOp =
        serde_json::from_slice(payload).map_err(|err| KernelError::Refused(err.to_string()))?;
    match &op {
        ModuleOp::ReportResourceSample { .. } => Err(KernelError::Forbidden(
            "only host nodes may report resource samples".into(),
        )),
        ModuleOp::InstallPath { .. } => Err(KernelError::Forbidden(
            "guest callers cannot install by host filesystem path; use kernel/modules/install"
                .into(),
        )),
        ModuleOp::InstallUrl { approve, .. } | ModuleOp::Enable { approve, .. }
            if !approve.is_empty() =>
        {
            Err(KernelError::Forbidden(
                "guest callers cannot pre-approve permissions".into(),
            ))
        }
        ModuleOp::Disable { package_id }
        | ModuleOp::Remove { package_id, .. }
        | ModuleOp::BusProbe { package_id, .. }
        | ModuleOp::ReadLogs {
            package_id,
            clear: true,
            ..
        } => {
            if let Some(loader) = loader
                && super::install_helpers::is_installed_essential(loader, package_id)
            {
                return Err(KernelError::Forbidden(format!(
                    "guest callers cannot mutate essential module `{package_id}`"
                )));
            }
            Ok(())
        }
        _ => Ok(()),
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
            approve: vec!["kernel/host/fs".into()],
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
        let perms = parse_permission_list(&["kernel/host/fs".into(), "kernel/host/fs".into()])
            .expect("perms parse");
        assert_eq!(perms, vec!["kernel/host/fs".to_string()]);
    }

    #[test]
    fn an_install_payload_must_be_an_oci_tar_archive() {
        let frame =
            encode_install_frame(&["kernel/host/fs".into()], b"\x1f\x8brest").expect("encodes");
        let (approve, archive) = decode_install_frame(&frame).expect("decodes");
        assert_eq!(approve, vec!["kernel/host/fs"]);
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
        assert!(
            !ModuleOp::InspectManifest {
                manifest_json: "{}".into(),
            }
            .mutates()
        );
    }

    #[test]
    fn module_control_channels_require_approval_and_permissions_stay_host_only() {
        use crate::asyncapi::kernel_spec::lookup_builtin_rule;
        use crate::permissions::DefaultPermission;
        assert_eq!(
            lookup_builtin_rule(MODULES_CHANNEL).map(|r| r.default_permission),
            Some(DefaultPermission::Approve)
        );
        assert_eq!(
            lookup_builtin_rule(MODULES_INSTALL_CHANNEL).map(|r| r.default_permission),
            Some(DefaultPermission::Approve)
        );
        assert_eq!(
            lookup_builtin_rule("kernel/permissions").map(|r| r.default_permission),
            Some(DefaultPermission::Reject)
        );
        assert_eq!(
            lookup_builtin_rule("kernel/permissions/pending").map(|r| r.default_permission),
            Some(DefaultPermission::Reject)
        );
    }

    #[test]
    fn guest_policy_blocks_pre_approval_and_essential_disable_or_remove() {
        let home = tempfile::tempdir().unwrap();
        let paths = crate::host::RidePaths::new(home.path());
        let loader = crate::module::ModuleLoader::new(crate::module::LoaderContext::new(
            crate::WasmRuntime::new().unwrap(),
            paths.clone(),
            crate::NodeRole::Central,
        ));
        let essential_dir = home.path().join("essential-mod");
        std::fs::create_dir_all(&essential_dir).unwrap();
        std::fs::write(essential_dir.join("dummy.wasm"), b"\0asm\x0d\x00\x01\x00").unwrap();
        std::fs::write(
            essential_dir.join("module.json"),
            serde_json::json!({
                "id": "local/essential-mod",
                "version": "0.1.0",
                "protocol": crate::foundation::PROTOCOL_VERSION,
                "wasm": "dummy.wasm",
                "essential": true
            })
            .to_string(),
        )
        .unwrap();
        crate::module::seed_module_from_dir(&paths, &essential_dir).unwrap();

        let install_with_approve =
            encode_install_frame(&["kernel/host/fs".into()], b"\x1f\x8b").unwrap();
        assert!(matches!(
            check_guest_module_policy(Some(&loader), true, &install_with_approve),
            Err(KernelError::Forbidden(_))
        ));
        let install_empty_approve = encode_install_frame(&[], b"\x1f\x8b").unwrap();
        assert!(check_guest_module_policy(Some(&loader), true, &install_empty_approve).is_ok());

        for op in [
            ModuleOp::InstallPath {
                path: "/tmp/x".into(),
                approve: vec![],
            },
            ModuleOp::InstallPath {
                path: "/tmp/x".into(),
                approve: vec!["kernel/host/fs".into()],
            },
            ModuleOp::InstallUrl {
                spec: "owner/repo".into(),
                approve: vec!["kernel/host/fs".into()],
            },
            ModuleOp::Enable {
                package_id: "local/essential-mod".into(),
                approve: vec!["kernel/host/fs".into()],
            },
            ModuleOp::Disable {
                package_id: "local/essential-mod".into(),
            },
            ModuleOp::Remove {
                package_id: "local/essential-mod".into(),
                purge: false,
            },
            ModuleOp::BusProbe {
                package_id: "local/essential-mod".into(),
                channel: "demo/rpc".into(),
                payload: None,
            },
            ModuleOp::ReportResourceSample {
                entry: crate::wasm::ResourceLogEntry {
                    ts: "2026-12-29T00:00:00Z".into(),
                    ts_ms: 1_700_000_000_000,
                    machine: "test-host".into(),
                    hostname: None,
                    role: crate::wasm::NodeRole::Peer,
                    shell: Some("tauri".into()),
                    process: None,
                    modules: Vec::new(),
                },
            },
        ] {
            let bytes = serde_json::to_vec(&op).unwrap();
            assert!(
                matches!(
                    check_guest_module_policy(Some(&loader), false, &bytes),
                    Err(KernelError::Forbidden(_))
                ),
                "expected Forbidden for {op:?}"
            );
        }

        for op in [
            ModuleOp::List,
            ModuleOp::ReadManifest {
                package_id: "local/essential-mod".into(),
                refresh: false,
            },
            ModuleOp::Rollback {
                package_id: "local/essential-mod".into(),
            },
        ] {
            let bytes = serde_json::to_vec(&op).unwrap();
            assert!(
                check_guest_module_policy(Some(&loader), false, &bytes).is_ok(),
                "expected Ok for {op:?}"
            );
        }
    }

    #[test]
    fn inspect_manifest_reports_pending_and_authority_conflicts() {
        let home = tempfile::tempdir().unwrap();
        let paths = crate::host::RidePaths::new(home.path());
        let loader = crate::module::ModuleLoader::new(crate::module::LoaderContext::new(
            crate::WasmRuntime::new().unwrap(),
            paths.clone(),
            crate::NodeRole::Central,
        ));
        let owner_dir = home.path().join("owner-mod");
        std::fs::create_dir_all(&owner_dir).unwrap();
        std::fs::write(owner_dir.join("owner.wasm"), b"\0asm\x0d\x00\x01\x00").unwrap();
        std::fs::write(
            owner_dir.join("module.json"),
            serde_json::json!({
                "id": "local/owner-mod",
                "version": "0.1.0",
                "protocol": crate::foundation::PROTOCOL_VERSION,
                "wasm": "owner.wasm",
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "test", "version": "0.1.0" },
                    "channels": {
                        "demoSvc": { "address": "demo/rpc" }
                    },
                    "operations": {
                        "serveDemo": { "action": "receive", "channel": { "$ref": "#/channels/demoSvc" }, "x-mode": "request" }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        crate::module::seed_module_from_dir(&paths, &owner_dir).unwrap();

        let candidate = serde_json::json!({
            "id": "local/candidate-mod",
            "version": "0.1.0",
            "protocol": crate::foundation::PROTOCOL_VERSION,
            "wasm": "cand.wasm",
            "asyncapi": {
                "asyncapi": "3.0.0",
                "info": { "title": "test", "version": "0.1.0" },
                "channels": {
                    "demoSvc": { "address": "demo/rpc" },
                    "kernelModules": { "address": "kernel/modules" }
                },
                "operations": {
                    "serveDemo": { "action": "receive", "channel": { "$ref": "#/channels/demoSvc" }, "x-mode": "request" },
                    "callModules": { "action": "send", "channel": { "$ref": "#/channels/kernelModules" }, "x-mode": "request" }
                }
            }
        })
        .to_string();
        let info = super::super::install_helpers::inspect_manifest(&loader, &candidate).unwrap();
        assert_eq!(info.id, "local/candidate-mod");
        assert!(
            info.pending_permissions
                .contains(&"kernel/modules".to_string())
        );
        assert!(
            info.authority_conflicts
                .iter()
                .any(|c| c.contains("demo/rpc") && c.contains("local/owner-mod")),
            "unexpected conflicts: {:?}",
            info.authority_conflicts
        );
    }

    #[tokio::test]
    async fn read_package_files_exports_utf8_and_skips_binary() {
        let home = tempfile::tempdir().unwrap();
        let paths = crate::host::RidePaths::new(home.path());
        let loader = crate::module::ModuleLoader::new(crate::module::LoaderContext::new(
            crate::WasmRuntime::new().unwrap(),
            paths.clone(),
            crate::NodeRole::Central,
        ));
        let pkg_dir = home.path().join("js-mod");
        std::fs::create_dir_all(pkg_dir.join("assets/ui")).unwrap();
        std::fs::write(
            pkg_dir.join("ride_js_runtime.wasm"),
            b"\0asm\x0d\x00\x01\x00",
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("assets/main.js"),
            "export async function start(ctx) { ctx.ready(); }",
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("assets/ui/index.html"),
            "<html><body>ok</body></html>",
        )
        .unwrap();
        std::fs::write(pkg_dir.join("assets/ui/icon.bin"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
        std::fs::write(
            pkg_dir.join("module.json"),
            serde_json::json!({
                "id": "local/js-mod",
                "version": "0.1.0",
                "protocol": crate::foundation::PROTOCOL_VERSION,
                "wasm": "ride_js_runtime.wasm",
                "assets": "assets"
            })
            .to_string(),
        )
        .unwrap();
        crate::module::seed_module_from_dir(&paths, &pkg_dir).unwrap();

        assert!(
            !ModuleOp::ReadManifest {
                package_id: "local/js-mod".into(),
                refresh: false,
            }
            .mutates()
        );
        let manifest_only =
            super::super::install_helpers::read_manifest(&loader, "local/js-mod", false)
                .await
                .unwrap();
        assert_eq!(manifest_only.id, "local/js-mod");
        assert_eq!(manifest_only.version, "0.1.0");
        assert!(manifest_only.manifest_json.contains("\"local/js-mod\""));
        assert!(
            super::super::install_helpers::read_manifest(&loader, "local/missing", false)
                .await
                .is_err()
        );

        // Cached remote `oci://` manifest lookup resolves offline without installing.
        let oci_spec = format!(
            "ghcr.io/acme/remote-mod:protocol-{}",
            crate::foundation::PROTOCOL_VERSION
        );
        let cache_dir = paths.asyncapi_oci_cache();
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(
            crate::asyncapi::bundle::oci_cache_file(&cache_dir, &oci_spec),
            serde_json::json!({
                "id": "ghcr.io/acme/remote-mod",
                "version": "1.2.3",
                "protocol": crate::foundation::PROTOCOL_VERSION,
                "wasm": "remote.wasm"
            })
            .to_string(),
        )
        .unwrap();
        let remote = super::super::install_helpers::read_manifest(
            &loader,
            "oci://ghcr.io/acme/remote-mod",
            false,
        )
        .await
        .unwrap();
        assert_eq!(remote.id, "ghcr.io/acme/remote-mod");
        assert_eq!(remote.version, "1.2.3");

        assert!(
            !ModuleOp::ReadPackageFiles {
                package_id: "local/js-mod".into()
            }
            .mutates()
        );
        let exported =
            super::super::install_helpers::read_package_files(&loader, "local/js-mod").unwrap();
        assert_eq!(exported.id, "local/js-mod");
        assert!(exported.files.contains_key("assets/main.js"));
        assert!(exported.files.contains_key("assets/ui/index.html"));
        assert_eq!(exported.skipped_binary_files, vec!["assets/ui/icon.bin"]);
    }

    #[test]
    fn read_logs_returns_tail_and_clear_honors_essential_guard() {
        let home = tempfile::tempdir().unwrap();
        let paths = crate::host::RidePaths::new(home.path());
        let rt = crate::WasmRuntime::new().unwrap();
        let loader = crate::module::ModuleLoader::new(crate::module::LoaderContext::new(
            rt.clone(),
            paths.clone(),
            crate::NodeRole::Central,
        ));
        let orch = crate::wasm::Orchestrator::new();
        let pkg_dir = home.path().join("log-mod");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::write(pkg_dir.join("dummy.wasm"), b"\0asm\x0d\x00\x01\x00").unwrap();
        std::fs::write(
            pkg_dir.join("module.json"),
            serde_json::json!({
                "id": "local/log-mod",
                "version": "0.1.0",
                "protocol": crate::foundation::PROTOCOL_VERSION,
                "wasm": "dummy.wasm",
                "essential": true
            })
            .to_string(),
        )
        .unwrap();
        crate::module::seed_module_from_dir(&paths, &pkg_dir).unwrap();

        let sandbox = paths.module_sandbox("local/log-mod");
        std::fs::create_dir_all(&sandbox).unwrap();
        std::fs::write(sandbox.join(".ride-js.log"), "l1\nl2\nl3\n").unwrap();

        assert!(
            !ModuleOp::ReadLogs {
                package_id: "local/log-mod".into(),
                tail_lines: Some(2),
                clear: false,
            }
            .mutates()
        );
        let report = super::super::install_helpers::read_module_logs(
            &orch.bus(),
            &loader,
            "local/log-mod",
            Some(2),
            false,
        )
        .unwrap();
        assert_eq!(report.lines, vec!["l2", "l3"]);
        assert!(!report.mounted_on_central);
        assert!(!report.active_http_on_central);

        let clear_bytes = serde_json::to_vec(&ModuleOp::ReadLogs {
            package_id: "local/log-mod".into(),
            tail_lines: None,
            clear: true,
        })
        .unwrap();
        assert!(matches!(
            check_guest_module_policy(Some(&loader), false, &clear_bytes),
            Err(KernelError::Forbidden(_))
        ));

        let cleared = super::super::install_helpers::read_module_logs(
            &orch.bus(),
            &loader,
            "local/log-mod",
            None,
            true,
        )
        .unwrap();
        assert_eq!(cleared.lines.len(), 3);
        assert!(!sandbox.join(".ride-js.log").exists());
    }

    #[tokio::test]
    async fn http_probe_reports_clear_diagnostics_when_missing_or_unmounted() {
        let home = tempfile::tempdir().unwrap();
        let paths = crate::host::RidePaths::new(home.path());
        let rt = crate::WasmRuntime::new().unwrap();
        let loader = crate::module::ModuleLoader::new(crate::module::LoaderContext::new(
            rt.clone(),
            paths,
            crate::NodeRole::Central,
        ));
        let orch = crate::wasm::Orchestrator::new();
        let err = super::super::install_helpers::probe_module_http(
            &orch.bus(),
            &loader,
            "local/missing",
            Some("GET"),
            Some("/api/ping"),
            &std::collections::BTreeMap::new(),
            None,
        )
        .await
        .expect_err("missing module should error");
        assert!(err.contains("not installed"), "{err}");
    }

    struct MockBusMod {
        manifest: crate::wasm::ModuleManifest,
        sub: String,
        reply: Vec<u8>,
    }

    impl crate::wasm::BusModule for MockBusMod {
        fn manifest(&self) -> crate::wasm::ModuleManifest {
            self.manifest.clone()
        }
        fn subscriptions(&self) -> Vec<String> {
            vec![self.sub.clone()]
        }
        fn deliver(
            &self,
            _bus: &crate::wasm::Bus,
            _d: crate::wasm::Delivery,
        ) -> futures::future::BoxFuture<'_, Result<Vec<u8>, String>> {
            let out = self.reply.clone();
            Box::pin(async move { Ok(out) })
        }
    }

    #[tokio::test]
    async fn bus_probe_delivers_to_target_module_and_validates_reply_schema() {
        let home = tempfile::tempdir().unwrap();
        let paths = crate::host::RidePaths::new(home.path());
        let rt = crate::WasmRuntime::new().unwrap();
        let loader = crate::module::ModuleLoader::new(crate::module::LoaderContext::new(
            rt,
            paths,
            crate::NodeRole::Central,
        ));
        let orch = crate::wasm::Orchestrator::new();

        let owner_manifest = crate::wasm::ModuleManifest::parse(
            &serde_json::json!({
                "id": "local/owner",
                "version": "0.1.0",
                "protocol": crate::foundation::PROTOCOL_VERSION,
                "wasm": "owner.wasm",
                "asyncapi": {
                    "asyncapi": "3.0.0",
                    "info": { "title": "owner", "version": "0.1.0" },
                    "channels": {
                        "ext": {
                            "address": "owner/ext/items",
                            "messages": {
                                "reply": {
                                    "payload": {
                                        "type": "object",
                                        "required": ["items"],
                                        "properties": { "items": { "type": "array" } }
                                    }
                                }
                            }
                        }
                    },
                    "operations": {
                        "gatherExt": {
                            "action": "send",
                            "channel": { "$ref": "#/channels/ext" },
                            "x-mode": "gather",
                            "reply": {
                                "channel": { "$ref": "#/channels/ext" },
                                "messages": [{ "$ref": "#/channels/ext/messages/reply" }]
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let contrib_manifest = |id: &str, essential: bool| {
            crate::wasm::ModuleManifest::parse(
                &serde_json::json!({
                    "id": id,
                    "version": "0.1.0",
                    "protocol": crate::foundation::PROTOCOL_VERSION,
                    "wasm": "contrib.wasm",
                    "essential": essential,
                    "asyncapi": {
                        "asyncapi": "3.0.0",
                        "info": { "title": id, "version": "0.1.0" },
                        "channels": { "ext": { "address": "owner/ext/items" } },
                        "operations": {
                            "onExt": { "action": "receive", "channel": { "$ref": "#/channels/ext" }, "x-mode": "gather", "x-locality": "any" }
                        }
                    }
                })
                .to_string(),
            )
            .unwrap()
        };

        orch.mount_local(Arc::new(MockBusMod {
            manifest: owner_manifest,
            sub: "owner/unused".into(),
            reply: b"{}".to_vec(),
        }))
        .unwrap();
        orch.mount_local(Arc::new(MockBusMod {
            manifest: contrib_manifest("local/good", false),
            sub: "owner/ext/items".into(),
            reply: br#"{"items":[{"id":"a"}]}"#.to_vec(),
        }))
        .unwrap();
        orch.mount_local(Arc::new(MockBusMod {
            manifest: contrib_manifest("local/bad", false),
            sub: "owner/ext/items".into(),
            reply: br#"{"wrong":1}"#.to_vec(),
        }))
        .unwrap();
        orch.mount_local(Arc::new(MockBusMod {
            manifest: contrib_manifest("local/essential-live", true),
            sub: "owner/ext/items".into(),
            reply: br#"{"items":[]}"#.to_vec(),
        }))
        .unwrap();

        let ok = super::super::install_helpers::probe_module_bus(
            &orch.bus(),
            &loader,
            "local/good",
            "owner/ext/items",
            None,
        )
        .await
        .expect("valid reply passes");
        assert_eq!(ok.id, "local/good");
        assert_eq!(ok.subscription, "owner/ext/items");
        assert!(ok.payload.contains("\"items\""));

        let err = super::super::install_helpers::probe_module_bus(
            &orch.bus(),
            &loader,
            "local/bad",
            "owner/ext/items",
            None,
        )
        .await
        .expect_err("invalid reply fails schema validation");
        assert!(err.contains("schema validation"), "{err}");
        assert!(err.contains("wrong"), "{err}");

        let essential_err = super::super::install_helpers::probe_module_bus(
            &orch.bus(),
            &loader,
            "local/essential-live",
            "owner/ext/items",
            None,
        )
        .await
        .expect_err("essential live module must be rejected by bus_probe");
        assert!(
            essential_err.contains("essential module"),
            "{essential_err}"
        );
        assert!(
            !ModuleOp::BusProbe {
                package_id: "local/good".into(),
                channel: "owner/ext/items".into(),
                payload: None,
            }
            .mutates()
        );
    }

    #[test]
    fn report_resource_sample_is_host_only_and_non_mutating() {
        let entry = crate::wasm::ResourceLogEntry {
            ts: "2026-12-29T00:00:00Z".into(),
            ts_ms: 1_700_000_000_000,
            machine: "test-host".into(),
            hostname: None,
            role: crate::wasm::NodeRole::Peer,
            shell: Some("tauri".into()),
            process: None,
            modules: Vec::new(),
        };
        let op = ModuleOp::ReportResourceSample { entry };
        assert!(!op.mutates());
        let bytes = serde_json::to_vec(&op).unwrap();
        let err = check_guest_module_policy(None, false, &bytes)
            .expect_err("guest caller must not be allowed to report resource samples");
        assert!(matches!(err, KernelError::Forbidden(_)), "{err:?}");
    }
}
