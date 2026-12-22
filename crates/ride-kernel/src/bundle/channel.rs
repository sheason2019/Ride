//! Host-owned package management RPC over the kernel Zenoh bus
//! (`host/kernel#bundles`).

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use zenoh::pubsub::Subscriber;
use zenoh::sample::Locality;

use crate::bundle::{
    BundleReport, BundleView, GcReport, MAX_BUNDLE_ARTIFACT_BYTES, PeerBundleManifest,
    RemoteBundlePreview, parse_permission,
};
use crate::wasm::{
    Bus, DangerousPermission, KernelError, ModuleKey, RequestNode, RequestOptions, ZenohGuard,
    run_zenoh_sync,
};
use crate::zenoh_proto::bus_pub_key;

pub const BUNDLES_CHANNEL: &str = "host/kernel#bundles";
pub const BUNDLES_INSTALL_CHANNEL: &str = "host/kernel#bundles/install";
const PEER_RPC_TIMEOUT: Duration = Duration::from_secs(180);

pub(super) const NO_LOADER: &str =
    "this bus cannot install module packages: it was built without a loader";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BundleOp {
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
    Upgrade {
        package_id: String,
        #[serde(default)]
        approve: Vec<String>,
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
}

impl BundleOp {
    fn mutates(&self) -> bool {
        !matches!(
            self,
            Self::List | Self::Version | Self::PeerManifest | Self::InspectRemote { .. } | Self::Gc
        )
    }

    fn module_id_hint(&self) -> Option<String> {
        match self {
            Self::Upgrade { package_id, .. }
            | Self::Rollback { package_id }
            | Self::Enable { package_id, .. }
            | Self::Disable { package_id }
            | Self::Remove { package_id, .. } => Some(package_id.clone()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleChangeNotice {
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub changed_bundles: Vec<String>,
    pub bundles: Vec<BundleView>,
}

pub(crate) struct BundleChannelState {
    bundles: watch::Sender<Option<Vec<BundleView>>>,
    changes: broadcast::Sender<BundleChangeNotice>,
    _sub: Option<ZenohGuard<Subscriber<()>>>,
}

impl BundleChannelState {
    pub(crate) fn new(bus: &Bus) -> Self {
        let (bundles, _) = watch::channel(None);
        let (changes, _) = broadcast::channel(64);
        let sub = bus_pub_key(BUNDLES_CHANNEL).ok().and_then(|key| {
            let session = bus.session().clone();
            let bundles_tx = bundles.clone();
            let changes_tx = changes.clone();
            run_zenoh_sync(async move {
                session
                    .declare_subscriber(&key)
                    .allowed_origin(Locality::Any)
                    .callback(move |sample| {
                        let Ok(notice) = serde_json::from_slice::<BundleChangeNotice>(
                            &sample.payload().to_bytes(),
                        ) else {
                            return;
                        };
                        let next_bundles = notice.bundles.clone();
                        let _ = changes_tx.send(notice);
                        bundles_tx.send_replace(Some(next_bundles));
                    })
                    .await
                    .ok()
                    .map(ZenohGuard::new)
            })
        });
        Self {
            bundles,
            changes,
            _sub: sub,
        }
    }
}

#[derive(Clone)]
pub struct BundleChannel {
    bus: Bus,
    state: Arc<BundleChannelState>,
}

impl BundleRpcExt for BundleChannel {
    async fn call_bundle_raw(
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
                },
                false,
            )
            .await
    }
}

impl BundleChannel {
    pub(crate) fn new(bus: Bus, state: Arc<BundleChannelState>) -> Self {
        Self { bus, state }
    }

    pub fn watch(&self) -> watch::Receiver<Option<Vec<BundleView>>> {
        self.state.bundles.subscribe()
    }

    pub fn changes(&self) -> broadcast::Receiver<BundleChangeNotice> {
        self.state.changes.subscribe()
    }

    pub async fn list(&self) -> Result<Vec<BundleView>, KernelError> {
        let bundles = BundleRpcExt::list(self).await?;
        self.state.bundles.send_replace(Some(bundles.clone()));
        Ok(bundles)
    }
}

/// Shared typed RPC facade for `host/kernel#bundles`, reused by both
/// `BundleChannel` (peer bus) and `ZenohRpcClient` (CLI one-shot client).
pub trait BundleRpcExt {
    fn call_bundle_raw(
        &self,
        channel: &str,
        payload: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, KernelError>> + Send;

    fn call_bundle_op(
        &self,
        op: BundleOp,
    ) -> impl std::future::Future<Output = Result<Value, KernelError>> + Send
    where
        Self: Sync,
    {
        async move {
            let payload =
                serde_json::to_vec(&op).map_err(|err| KernelError::internal(err.to_string()))?;
            let raw = self.call_bundle_raw(BUNDLES_CHANNEL, payload).await?;
            if raw.is_empty() {
                return Ok(Value::Null);
            }
            serde_json::from_slice(&raw).map_err(|err| KernelError::internal(err.to_string()))
        }
    }

    fn call_bundle_typed<T: serde::de::DeserializeOwned>(
        &self,
        op: BundleOp,
    ) -> impl std::future::Future<Output = Result<T, KernelError>> + Send
    where
        Self: Sync,
    {
        async move {
            let value = self.call_bundle_op(op).await?;
            serde_json::from_value(value).map_err(|err| KernelError::internal(err.to_string()))
        }
    }

    fn peer_manifest(
        &self,
    ) -> impl std::future::Future<Output = Result<PeerBundleManifest, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_bundle_typed(BundleOp::PeerManifest)
    }

    fn list(&self) -> impl std::future::Future<Output = Result<Vec<BundleView>, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_bundle_typed(BundleOp::List)
    }

    fn version(&self) -> impl std::future::Future<Output = Result<Value, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_bundle_op(BundleOp::Version)
    }

    fn install(
        &self,
        archive: Vec<u8>,
        approve: &[String],
    ) -> impl std::future::Future<Output = Result<BundleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let approve = approve.to_vec();
        async move {
            let frame = encode_install_frame(&approve, &archive).map_err(KernelError::internal)?;
            let raw = self.call_bundle_raw(BUNDLES_INSTALL_CHANNEL, frame).await?;
            serde_json::from_slice(&raw).map_err(|err| KernelError::internal(err.to_string()))
        }
    }

    fn inspect_remote(
        &self,
        spec: &str,
    ) -> impl std::future::Future<Output = Result<RemoteBundlePreview, KernelError>> + Send
    where
        Self: Sync,
    {
        let spec = spec.to_string();
        self.call_bundle_typed(BundleOp::InspectRemote { spec })
    }

    fn install_url(
        &self,
        spec: &str,
        approve: &[String],
    ) -> impl std::future::Future<Output = Result<BundleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let spec = spec.to_string();
        let approve = approve.to_vec();
        self.call_bundle_typed(BundleOp::InstallUrl { spec, approve })
    }

    fn install_path(
        &self,
        path: &str,
        approve: &[String],
    ) -> impl std::future::Future<Output = Result<BundleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let path = path.to_string();
        let approve = approve.to_vec();
        self.call_bundle_typed(BundleOp::InstallPath { path, approve })
    }

    fn upgrade(
        &self,
        id: &str,
        approve: &[String],
    ) -> impl std::future::Future<Output = Result<BundleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let id = id.to_string();
        let approve = approve.to_vec();
        async move {
            let package_id = crate::bundle::CanonicalId::parse(&id)
                .map_err(KernelError::invalid)?
                .into_string();
            self.call_bundle_typed(BundleOp::Upgrade {
                package_id,
                approve,
            })
            .await
        }
    }

    fn rollback(
        &self,
        id: &str,
    ) -> impl std::future::Future<Output = Result<BundleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let id = id.to_string();
        async move {
            let package_id = crate::bundle::CanonicalId::parse(&id)
                .map_err(KernelError::invalid)?
                .into_string();
            self.call_bundle_typed(BundleOp::Rollback { package_id })
                .await
        }
    }

    fn gc(&self) -> impl std::future::Future<Output = Result<GcReport, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_bundle_typed(BundleOp::Gc)
    }

    fn set_enabled(
        &self,
        id: &str,
        enabled: bool,
        approve: &[String],
    ) -> impl std::future::Future<Output = Result<BundleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let id = id.to_string();
        let approve = approve.to_vec();
        async move {
            let package_id = crate::bundle::CanonicalId::parse(&id)
                .map_err(KernelError::invalid)?
                .into_string();
            let op = if enabled {
                BundleOp::Enable {
                    package_id,
                    approve,
                }
            } else {
                BundleOp::Disable { package_id }
            };
            self.call_bundle_typed(op).await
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
            let package_id = crate::bundle::CanonicalId::parse(&id)
                .map_err(KernelError::invalid)?
                .into_string();
            self.call_bundle_op(BundleOp::Remove { package_id, purge })
                .await
        }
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
        let mut changed_bundles = Vec::new();
        if let Some(mod_id) =
            id_hint.or_else(|| data.get("id").and_then(Value::as_str).map(str::to_string))
        {
            changed_bundles.push(mod_id);
        }
        broadcast_changed(bus, new_gen, changed_bundles).await;
    }
}

pub(crate) async fn handle_bundle_rpc(
    bus: &crate::wasm::Bus,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    if payload.is_empty() {
        return Err("a bundle request carries no payload".into());
    }
    let op: BundleOp =
        serde_json::from_slice(payload).map_err(|err| format!("bundle request: {err}"))?;
    let mutates = op.mutates();
    let id_hint = op.module_id_hint();
    let old_gen = super::bus_loader(bus).map_or(0, |loader| loader.generation());
    let data = answer(bus, op).await?;
    if mutates {
        notify_if_advanced(bus, old_gen, id_hint, &data).await;
    }
    serde_json::to_vec(&data).map_err(|err| err.to_string())
}

pub(crate) async fn handle_bundle_install(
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

async fn answer(bus: &crate::wasm::Bus, op: BundleOp) -> Result<Value, String> {
    let Some(loader) = super::bus_loader(bus) else {
        return Err(NO_LOADER.to_string());
    };
    match op {
        BundleOp::List => Ok(json!(loader.list_views()?)),
        BundleOp::Version => Ok(json!({
            "version": crate::build_info::BUILD_INFO.version,
            "git_sha": crate::build_info::BUILD_INFO.git_sha,
            "build_time": crate::build_info::BUILD_INFO.build_time,
            "protocol": crate::foundation::PROTOCOL_VERSION,
            "mounted": bus.mounted_modules(),
            "bundles": loader.list_views()?,
        })),
        BundleOp::PeerManifest => Ok(json!(loader.peer_manifest()?)),
        BundleOp::InstallPath { path, approve } => {
            let perms = parse_permission_list(&approve)?;
            Ok(json!(
                loader
                    .install_path(bus, std::path::Path::new(&path), &perms)
                    .await?
            ))
        }
        BundleOp::InspectRemote { spec } => Ok(json!(loader.inspect_remote(&spec).await?)),
        BundleOp::InstallUrl { spec, approve } => {
            let perms = parse_permission_list(&approve)?;
            Ok(json!(loader.install_remote(bus, &spec, &perms).await?))
        }
        BundleOp::Upgrade {
            package_id,
            approve,
        } => {
            let perms = parse_permission_list(&approve)?;
            Ok(json!(loader.upgrade(bus, &package_id, &perms).await?))
        }
        BundleOp::Rollback { package_id } => Ok(json!(loader.rollback(bus, &package_id).await?)),
        BundleOp::Gc => Ok(json!(loader.gc_blobs().await?)),
        BundleOp::Enable {
            package_id,
            approve,
        } => {
            let perms = parse_permission_list(&approve)?;
            Ok(json!(
                loader.set_enabled(bus, &package_id, true, &perms).await?
            ))
        }
        BundleOp::Disable { package_id } => Ok(json!(
            loader.set_enabled(bus, &package_id, false, &[]).await?
        )),
        BundleOp::Remove { package_id, purge } => {
            loader.remove(bus, &package_id, purge).await?;
            Ok(json!({ "removed": package_id }))
        }
    }
}

fn parse_permission_list(raw: &[String]) -> Result<Vec<DangerousPermission>, String> {
    let mut perms = Vec::new();
    for token in raw {
        let p = parse_permission(token)?;
        if !perms.contains(&p) {
            perms.push(p);
        }
    }
    Ok(perms)
}

async fn broadcast_changed(bus: &crate::wasm::Bus, generation: u64, changed_bundles: Vec<String>) {
    let Some(loader) = super::bus_loader(bus) else {
        return;
    };
    let Ok(bundles) = loader.list_views() else {
        return;
    };
    let Ok(bytes) = serde_json::to_vec(&BundleChangeNotice {
        generation,
        changed_bundles,
        bundles,
    }) else {
        return;
    };
    let _ = bus
        .publish_from(
            crate::wasm::ModuleKey::host("kernel"),
            None,
            BUNDLES_CHANNEL,
            bytes,
            crate::wasm::PublishOptions {
                congestion: crate::wasm::BusCongestion::Block,
                priority: crate::wasm::BusPriority::InteractiveHigh,
                ..Default::default()
            },
        )
        .await;
}

pub fn notify_bundles_changed(bus: &crate::wasm::Bus, changed_bundles: Vec<String>) {
    let Some(loader) = super::bus_loader(bus) else {
        return;
    };
    let generation = loader.generation();
    let bus = bus.clone();
    crate::wasm::wasm_executor().spawn(async move {
        broadcast_changed(&bus, generation, changed_bundles).await;
    });
}

fn is_oci_archive_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b]) || bytes.get(257..262) == Some(b"ustar")
}

fn encode_install_frame(approve: &[String], archive: &[u8]) -> Result<Vec<u8>, String> {
    let header = serde_json::to_vec(approve).map_err(|err| err.to_string())?;
    let len = u32::try_from(header.len())
        .map_err(|_| "bundle install approval header exceeds u32::MAX".to_string())?;
    let mut frame = Vec::with_capacity(4 + header.len() + archive.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(archive);
    Ok(frame)
}

fn decode_install_frame(payload: &[u8]) -> Result<(Vec<String>, &[u8]), String> {
    if payload.len() < 4 {
        return Err("bundle install frame missing header length".into());
    }
    let hdr_len = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
    let body_start = 4usize
        .checked_add(hdr_len)
        .filter(|&end| end <= payload.len())
        .ok_or_else(|| "bundle install frame header length out of bounds".to_string())?;
    let approve: Vec<String> = serde_json::from_slice(&payload[4..body_start])
        .map_err(|err| format!("invalid bundle install header: {err}"))?;
    Ok((approve, &payload[body_start..]))
}

fn validate_archive_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_BUNDLE_ARTIFACT_BYTES {
        return Err(format!(
            "a package artifact may be at most {MAX_BUNDLE_ARTIFACT_BYTES} bytes"
        ));
    }
    if !is_oci_archive_bytes(bytes) {
        return Err("an install payload is an OCI tar archive (.oci.tar / .oci.tar.gz); zip archives are not accepted".into());
    }
    Ok(())
}

pub(crate) struct BundleControlModule;

impl crate::wasm::BusModule for BundleControlModule {
    fn manifest(&self) -> crate::wasm::ModuleManifest {
        crate::wasm::ModuleManifest::new("host/bundles")
    }

    fn subscriptions(&self) -> Vec<String> {
        vec![
            BUNDLES_CHANNEL.to_string(),
            BUNDLES_INSTALL_CHANNEL.to_string(),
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
                    "bundle control plane requires host caller".into(),
                ));
            }
            let res = if delivery.meta.channel == BUNDLES_INSTALL_CHANNEL {
                handle_bundle_install(&bus, &delivery.payload).await
            } else {
                handle_bundle_rpc(&bus, &delivery.payload).await
            };
            res.map_err(KernelError::Refused)
        })
    }
}

impl BundleRpcExt for crate::zenoh_net::ZenohRpcClient {
    async fn call_bundle_raw(
        &self,
        channel: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, KernelError> {
        self.request(channel, payload, crate::zenoh_net::client::RPC_TIMEOUT)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_op_round_trips_through_the_wire_shape() {
        let op = BundleOp::Enable {
            package_id: "local/hello".into(),
            approve: vec!["host_fs".into()],
        };
        let text = serde_json::to_string(&op).expect("serializes");
        assert!(text.contains("\"op\":\"enable\""), "{text}");
        let read: BundleOp = serde_json::from_str(&text).expect("parses");
        assert!(matches!(read, BundleOp::Enable { .. }));
    }

    #[test]
    fn an_unknown_permission_is_refused_rather_than_ignored() {
        let err = parse_permission_list(&["host_disk".into()]).expect_err("unknown");
        assert!(err.contains("host_disk"), "{err}");
        let perms =
            parse_permission_list(&["host_fs".into(), "host_fs".into()]).expect("perms parse");
        assert_eq!(perms, vec![DangerousPermission::HostFs]);
    }

    #[test]
    fn an_install_payload_must_be_an_oci_tar_archive() {
        let frame = encode_install_frame(&["host_fs".into()], b"\x1f\x8brest").expect("encodes");
        let (approve, archive) = decode_install_frame(&frame).expect("decodes");
        assert_eq!(approve, vec!["host_fs"]);
        assert_eq!(archive, b"\x1f\x8brest");
        assert!(validate_archive_bytes(archive).is_ok());

        assert!(validate_archive_bytes(b"not an archive").is_err());
        assert!(validate_archive_bytes(b"PK\x03\x04rest").is_err());
        assert!(decode_install_frame(&[0, 0]).is_err());
        assert!(decode_install_frame(&[0, 0, 0, 99, b'[']).is_err());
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
                package_id: "local/x".into(),
                approve: vec![],
            }
            .mutates()
        );
        assert!(
            BundleOp::Remove {
                package_id: "local/x".into(),
                purge: false
            }
            .mutates()
        );
    }
}
