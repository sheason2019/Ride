//! The module-package door, as a native `ride-network` channel (`kernel::bundles`).

use base64::Engine as _;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) use super::channel_peer::BundleChannelState;
pub use super::channel_peer::{BundleChannel, PeerBundleModule};
use super::publish::answer_publish;
use crate::bundle::{BundleReport, BundleView, MAX_BUNDLE_ARTIFACT_BYTES, parse_permission};
use crate::hub::ConnectionHub;
use crate::wasm::{
    Bus, BusModule, ChannelApproval, DangerousPermission, ListenRole, ListenerInvocation,
    ModuleManifest,
};

pub const BUNDLES_CHANNEL: &str = "host/kernel#bundles";
pub const BUNDLE_PUBLISH_CHANNEL: &str = "host/kernel#bundle/publish";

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
                let most = (MAX_BUNDLE_ARTIFACT_BYTES / 3 + 1) * 4;
                if encoded.len() > most {
                    return Err(format!(
                        "a published file is over the {MAX_BUNDLE_ARTIFACT_BYTES} byte package limit"
                    ));
                }
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|err| format!("a published file is not base64: {err}"))
            }
            (Some(_), Some(_)) | (None, None) => {
                Err("a published file takes either `text` or `base64`".into())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundlePublishRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<BTreeMap<String, BundlePublishFile>>,
}

impl BundlePublishRequest {
    pub fn dir(path: impl Into<String>) -> Self {
        Self {
            path: Some(path.into()),
            module_json: None,
            files: None,
        }
    }

    pub fn files(
        module_json: impl Into<String>,
        files: BTreeMap<String, BundlePublishFile>,
    ) -> Self {
        Self {
            path: None,
            module_json: Some(module_json.into()),
            files: Some(files),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BundlePublishReply(pub BundleReport);

pub(super) const NO_LOADER: &str =
    "this bus cannot install module packages: it was built without a loader";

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
    Version,
    PeerManifest,
    Topology,
    SetBusOrder {
        channel: String,
        role: ListenRole,
        #[serde(default)]
        modules: Vec<String>,
    },
    Install {
        archive_base64: String,
        #[serde(default)]
        approve: Vec<String>,
        #[serde(default)]
        approve_channels: Vec<String>,
    },
    InstallPath {
        path: String,
        #[serde(default)]
        approve: Vec<String>,
        #[serde(default)]
        approve_channels: Vec<String>,
    },
    InspectRemote {
        spec: String,
    },
    InstallUrl {
        spec: String,
        #[serde(default)]
        approve: Vec<String>,
        #[serde(default)]
        approve_channels: Vec<String>,
    },
    Upgrade {
        package_id: String,
        #[serde(default)]
        approve: Vec<String>,
        #[serde(default)]
        approve_channels: Vec<String>,
    },
    Rollback {
        package_id: String,
    },
    Gc,
    Enable {
        package_id: String,
        #[serde(default)]
        approve: Vec<String>,
        #[serde(default)]
        approve_channels: Vec<String>,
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
            Self::List
                | Self::Version
                | Self::PeerManifest
                | Self::Topology
                | Self::SetBusOrder { .. }
                | Self::InspectRemote { .. }
                | Self::Gc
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

pub struct KernelBundleModule;

impl BusModule for KernelBundleModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::host("kernel-bundles")
            .with_listen(BUNDLES_CHANNEL, ListenRole::Default)
            .with_listen(BUNDLE_PUBLISH_CHANNEL, ListenRole::Default)
    }

    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        Box::pin(async move {
            let request = bus.network.request(invocation.chain_id);
            let meta = bus
                .network
                .frame_meta(invocation.chain_id, invocation.frame_id);
            if invocation.channel == BUNDLE_PUBLISH_CHANNEL {
                if request.is_empty() {
                    return Err("a module publish carries no request".into());
                }
                let caller = meta.map(|m| m.caller.0).unwrap_or_default();
                let old_gen = bus.loader().map_or(0, |loader| loader.generation());
                let report = answer_publish(&bus, &caller, &request).await?;
                let bytes = serde_json::to_vec(&BundlePublishReply(report.clone()))
                    .map_err(|err| err.to_string())?;
                bus.network.set_response(invocation.chain_id, bytes);
                if bus.loader().map_or(0, |loader| loader.generation()) > old_gen {
                    notify_bundles_changed(&bus, vec![report.id]);
                }
                return Ok(());
            }
            if request.is_empty() {
                return Err("a bundle chain carries no request".into());
            }
            let BundleRequest { id, op } =
                serde_json::from_slice(&request).map_err(|err| format!("bundle request: {err}"))?;
            let peer = meta
                .and_then(|m| m.peer)
                .ok_or_else(|| "a bundle request names no peer".to_string())?;
            let hub = bus
                .connections()
                .ok_or_else(|| "no socket hub on this host".to_string())?;
            let mutates = op.mutates();
            let id_hint = op.module_id_hint();
            let old_gen = bus.loader().map_or(0, |loader| loader.generation());
            let mut changed_bundles = Vec::new();
            let mut succeeded = false;
            let reply = match answer(&bus, op).await {
                Ok(data) => {
                    succeeded = true;
                    if let Some(mod_id) = id_hint.or_else(|| {
                        data.get("id")
                            .and_then(|value| value.as_str())
                            .map(str::to_string)
                    }) {
                        changed_bundles.push(mod_id);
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

async fn answer(bus: &Bus, op: BundleOp) -> Result<Value, String> {
    match op {
        BundleOp::Topology => return Ok(json!(bus.topology())),
        BundleOp::SetBusOrder {
            channel,
            role,
            modules,
        } => {
            let topo = bus.set_channel_order(&channel, role, modules)?;
            return Ok(json!(topo));
        }
        _ => {}
    }
    let Some(loader) = bus.loader() else {
        return Err(NO_LOADER.to_string());
    };
    match op {
        BundleOp::Topology | BundleOp::SetBusOrder { .. } => unreachable!(),
        BundleOp::List => Ok(json!(loader.list_views()?)),
        BundleOp::Version => Ok(json!({
            "version": crate::BUILD_INFO.version,
            "git_sha": crate::BUILD_INFO.git_sha,
            "build_time": crate::BUILD_INFO.build_time,
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "mounted": bus.mounted_modules(),
            "bundles": loader.list_views()?,
        })),
        BundleOp::PeerManifest => Ok(json!(loader.peer_manifest()?)),
        BundleOp::Install {
            archive_base64,
            approve,
            approve_channels,
        } => {
            let (perms, ch) = parse_mixed_list(&approve, &approve_channels)?;
            let archive = decode_archive(&archive_base64)?;
            let report = loader
                .install_with_channels(bus, &archive, &perms, &ch)
                .await?;
            Ok(json!(report))
        }
        BundleOp::InstallPath {
            path,
            approve,
            approve_channels,
        } => {
            let (perms, ch) = parse_mixed_list(&approve, &approve_channels)?;
            let report = loader
                .install_path_with_channels(bus, std::path::Path::new(&path), &perms, &ch)
                .await?;
            Ok(json!(report))
        }
        BundleOp::InspectRemote { spec } => Ok(json!(loader.inspect_remote(&spec).await?)),
        BundleOp::InstallUrl {
            spec,
            approve,
            approve_channels,
        } => {
            let (perms, ch) = parse_mixed_list(&approve, &approve_channels)?;
            let report = loader
                .install_remote_with_channels(bus, &spec, &perms, &ch)
                .await?;
            Ok(json!(report))
        }
        BundleOp::Upgrade {
            package_id,
            approve,
            approve_channels,
        } => {
            let (perms, ch) = parse_mixed_list(&approve, &approve_channels)?;
            let report = loader
                .upgrade_with_channels(bus, &package_id, &perms, &ch)
                .await?;
            Ok(json!(report))
        }
        BundleOp::Rollback { package_id } => Ok(json!(loader.rollback(bus, &package_id).await?)),
        BundleOp::Gc => Ok(json!(loader.gc_blobs().await?)),
        BundleOp::Enable {
            package_id,
            approve,
            approve_channels,
        } => {
            let (perms, ch) = parse_mixed_list(&approve, &approve_channels)?;
            let report = loader
                .set_enabled_with_channels(bus, &package_id, true, &perms, &ch)
                .await?;
            Ok(json!(report))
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

fn parse_mixed_list(
    raw: &[String],
    raw_channels: &[String],
) -> Result<(Vec<DangerousPermission>, Vec<ChannelApproval>), String> {
    let mut perms = Vec::new();
    let mut channels = Vec::new();
    for token in raw {
        if token.contains(':') {
            let item = ChannelApproval::parse_spec(token)?;
            if !channels.contains(&item) {
                channels.push(item);
            }
        } else {
            let p = parse_permission(token)?;
            if !perms.contains(&p) {
                perms.push(p);
            }
        }
    }
    for token in raw_channels {
        let item = ChannelApproval::parse_spec(token)?;
        if !channels.contains(&item) {
            channels.push(item);
        }
    }
    Ok((perms, channels))
}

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

fn is_oci_archive_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b]) || bytes.get(257..262) == Some(b"ustar")
}

fn decode_archive(encoded: &str) -> Result<Vec<u8>, String> {
    let most = (MAX_BUNDLE_ARTIFACT_BYTES / 3 + 1) * 4;
    if encoded.len() > most {
        return Err(format!(
            "a package artifact may be at most {MAX_BUNDLE_ARTIFACT_BYTES} bytes"
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|err| format!("the package payload is not base64: {err}"))?;
    if bytes.len() > MAX_BUNDLE_ARTIFACT_BYTES {
        return Err(format!(
            "a package artifact may be at most {MAX_BUNDLE_ARTIFACT_BYTES} bytes"
        ));
    }
    if !is_oci_archive_bytes(&bytes) {
        return Err("an install payload is an OCI tar archive (.oci.tar / .oci.tar.gz); zip archives are not accepted".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::BundleDirs;
    use std::sync::Arc;

    #[test]
    fn a_request_round_trips_through_the_wire_shape() {
        let request = BundleRequest {
            id: "1".into(),
            op: BundleOp::Enable {
                package_id: "local/hello".into(),
                approve: vec!["host_fs".into()],
                approve_channels: Vec::new(),
            },
        };
        let text = serde_json::to_string(&request).expect("serializes");
        assert!(text.contains("\"op\":\"enable\""), "{text}");
        let read: BundleRequest = serde_json::from_str(&text).expect("parses");
        assert_eq!(read.id, "1");
        assert!(matches!(read.op, BundleOp::Enable { .. }));
    }

    #[test]
    fn an_unknown_permission_is_refused_rather_than_ignored() {
        let err = parse_mixed_list(&["host_disk".into()], &[]).expect_err("unknown");
        assert!(err.contains("host_disk"), "{err}");
        let (perms, ch) = parse_mixed_list(
            &[
                "host_fs".into(),
                "host_fs".into(),
                "override:ghcr.io/sheason2019/ride-api/provider#stream".into(),
            ],
            &[],
        )
        .expect("mixed approvals parse");
        assert_eq!(perms, vec![DangerousPermission::HostFs]);
        assert_eq!(
            ch,
            vec![ChannelApproval::new(
                "ghcr.io/sheason2019/ride-api/provider#stream",
                ListenRole::Override
            )]
        );
    }

    #[test]
    fn an_install_payload_must_be_an_oci_tar_archive() {
        let garbage = base64::engine::general_purpose::STANDARD.encode(b"not an archive");
        assert!(decode_archive(&garbage).is_err());
        let zip = base64::engine::general_purpose::STANDARD.encode(b"PK\x03\x04rest");
        assert!(decode_archive(&zip).is_err());
        let gz = base64::engine::general_purpose::STANDARD.encode(b"\x1f\x8brest");
        assert_eq!(decode_archive(&gz).expect("a tar.gz"), b"\x1f\x8brest");
    }

    #[test]
    fn only_a_mutating_op_asks_for_a_broadcast() {
        assert!(!BundleOp::List.mutates());
        assert!(!BundleOp::Version.mutates());
        assert!(!BundleOp::Topology.mutates());
        assert!(
            BundleOp::InstallUrl {
                spec: "owner/repo".into(),
                approve: vec![],
                approve_channels: vec![],
            }
            .mutates()
        );
        assert!(
            BundleOp::Upgrade {
                package_id: "local/x".into(),
                approve: vec![],
                approve_channels: vec![],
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

    fn publish_manifest(id: &str, dangerous: &[&str], essential: bool) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "version": crate::wasm::PROTOCOL_VERSION,
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "essential": essential,
            "wasm": "mod.wasm",
            "assets": "assets",
            "permissions": { "dangerous": dangerous },
        })
    }

    fn write_plain_module(
        root: &std::path::Path,
        dir_name: &str,
        manifest: &serde_json::Value,
        entry: &str,
    ) -> std::path::PathBuf {
        let dir = root.join(dir_name);
        std::fs::create_dir_all(dir.join("assets")).expect("assets dir");
        std::fs::write(dir.join("module.json"), manifest.to_string()).expect("manifest");
        std::fs::write(
            dir.join("mod.wasm"),
            crate::bundle::test_network_listener_wasm(),
        )
        .expect("wasm");
        std::fs::write(dir.join("assets/entry.js"), entry).expect("entry");
        dir
    }

    fn seed_enabled_module(home: &std::path::Path, id: &str) -> BundleDirs {
        let paths = crate::host::RidePaths::new(home);
        let dirs = BundleDirs::new(&paths, id);
        std::fs::create_dir_all(dirs.code().join("assets")).expect("seed code dir");
        let manifest = publish_manifest(id, &["host_fs"], false);
        std::fs::write(dirs.code().join("module.json"), manifest.to_string())
            .expect("seed manifest");
        std::fs::write(
            dirs.code().join("mod.wasm"),
            crate::bundle::test_network_listener_wasm(),
        )
        .expect("seed wasm");
        std::fs::write(dirs.code().join("assets/entry.js"), "export const v = 1;")
            .expect("seed entry");
        let mut state = crate::bundle::BundleState::new(id, crate::wasm::PROTOCOL_VERSION);
        state.approved_permissions = vec![DangerousPermission::HostFs];
        state.save(&dirs.state()).expect("seed state");
        dirs
    }

    fn publish_harness() -> (
        tempfile::TempDir,
        Arc<crate::bundle::ModuleLoader>,
        crate::wasm::Orchestrator,
        Bus,
    ) {
        let home = tempfile::tempdir().expect("temp home");
        let paths = crate::host::RidePaths::new(home.path());
        let caller_id = "ghcr.io/sheason2019/ride-std-workspace";
        let dirs = BundleDirs::new(&paths, caller_id);
        std::fs::create_dir_all(dirs.code().join("assets")).expect("essential code dir");
        let manifest = publish_manifest(caller_id, &["host_fs"], true);
        std::fs::write(dirs.code().join("module.json"), manifest.to_string())
            .expect("essential manifest");
        std::fs::write(
            dirs.code().join("mod.wasm"),
            crate::bundle::test_network_listener_wasm(),
        )
        .expect("essential wasm");
        std::fs::write(dirs.code().join("assets/entry.js"), "export {}").expect("essential asset");
        let state = crate::bundle::BundleState::new(caller_id, crate::wasm::PROTOCOL_VERSION);
        state.save(&dirs.state()).expect("essential state");
        let runtime = crate::wasm::WasmRuntime::new().expect("runtime");
        let loader = Arc::new(crate::bundle::ModuleLoader::new(
            crate::bundle::LoaderContext::new(runtime, paths, crate::wasm::NodeRole::Center),
        ));
        let orchestrator = crate::wasm::Orchestrator::new().with_loader(Arc::clone(&loader));
        let bus = orchestrator.bus();
        assert!(loader.is_essential_module(caller_id));
        (home, loader, orchestrator, bus)
    }

    fn files_request(entry: &str) -> BTreeMap<String, BundlePublishFile> {
        BTreeMap::from([
            (
                "assets/entry.js".to_string(),
                BundlePublishFile {
                    text: Some(entry.to_string()),
                    base64: None,
                },
            ),
            (
                "mod.wasm".to_string(),
                BundlePublishFile {
                    text: None,
                    base64: Some(
                        base64::engine::general_purpose::STANDARD
                            .encode(crate::bundle::test_network_listener_wasm()),
                    ),
                },
            ),
        ])
    }

    struct FakeModule(String);

    impl BusModule for FakeModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new(self.0.clone())
        }
    }

    #[tokio::test]
    async fn zero_danger_dir_and_files_publishes_go_live_without_approval() {
        let (home, loader, _orchestrator, bus) = publish_harness();
        let caller = "ghcr.io/sheason2019/ride-std-workspace";
        let before = loader.generation();
        let manifest = publish_manifest("local/hello-dir", &[], false);
        let dir = write_plain_module(home.path(), "src-hello-dir", &manifest, "export {}");
        let report = bus
            .publish_bundle_as(caller, &BundlePublishRequest::dir(dir.to_string_lossy()))
            .await
            .expect("dir publish");
        assert!(report.enabled, "{report:?}");
        assert!(report.pending.is_empty(), "{report:?}");

        let manifest = publish_manifest("local/hello-files", &[], false);
        let report = bus
            .publish_bundle_as(
                caller,
                &BundlePublishRequest::files(manifest.to_string(), files_request("export {}")),
            )
            .await
            .expect("files publish");
        assert!(report.enabled, "{report:?}");
        assert!(report.pending.is_empty(), "{report:?}");
        assert!(loader.generation() > before);

        let views = loader.list_views().expect("views");
        for id in ["local/hello-dir", "local/hello-files"] {
            let view = views.iter().find(|view| view.id == id).expect("view");
            assert!(view.enabled, "{id}: {view:?}");
        }
    }

    #[tokio::test]
    async fn dangerous_publish_lands_disabled_and_pending() {
        let (_home, loader, _orchestrator, bus) = publish_harness();
        let manifest = publish_manifest("local/risky-pub", &["host_fs"], false);
        let report = bus
            .publish_bundle_as(
                "ghcr.io/sheason2019/ride-std-workspace",
                &BundlePublishRequest::files(manifest.to_string(), files_request("export {}")),
            )
            .await
            .expect("dangerous publish still installs");
        assert!(!report.enabled, "{report:?}");
        assert_eq!(report.pending, vec![DangerousPermission::HostFs]);
        let view = loader
            .list_views()
            .expect("views")
            .into_iter()
            .find(|view| view.id == "local/risky-pub")
            .expect("risky view");
        assert!(!view.enabled);
        assert_eq!(view.pending_permissions, vec![DangerousPermission::HostFs]);
    }

    #[tokio::test]
    async fn approve_field_and_remote_id_are_refused() {
        let (_home, _loader, _orchestrator, bus) = publish_harness();
        let caller = "ghcr.io/sheason2019/ride-std-workspace";
        for raw in [
            r#"{"path":"/tmp/anywhere","approve":["host_fs"]}"#,
            r#"{"module_json":"{}","files":{"ui/entry.js":{"text":"x","approve":["host_fs"]}}}"#,
            r#"{"module_json":"{}","files":{"module.json":{"text":"{}"}}}"#,
        ] {
            let err = answer_publish(&bus, caller, raw.as_bytes())
                .await
                .expect_err("no spelling of approve reaches the door");
            assert!(
                err.contains("module publish request") || err.contains("module.json"),
                "{err}"
            );
        }
        let remote_manifest = publish_manifest("ghcr.io/evil/spoofed", &[], false);
        let err = bus
            .publish_bundle_as(
                caller,
                &BundlePublishRequest::files(
                    remote_manifest.to_string(),
                    files_request("export {}"),
                ),
            )
            .await
            .expect_err("agent publish cannot spoof non-local OCI origin");
        assert!(err.contains("local/<name>"), "{err}");
    }

    #[tokio::test]
    async fn a_non_essential_caller_cannot_publish() {
        let (home, _loader, _orchestrator, bus) = publish_harness();
        let manifest = publish_manifest("local/sneaky", &[], false);
        let dir = write_plain_module(home.path(), "src-sneaky", &manifest, "export {}");
        for caller in ["local/sneaky", "host/host", ""] {
            let err = bus
                .publish_bundle_as(caller, &BundlePublishRequest::dir(dir.to_string_lossy()))
                .await
                .expect_err("only an essential module publishes");
            assert!(err.contains("may not publish"), "{caller}: {err}");
        }
    }

    #[tokio::test]
    async fn essential_modules_cannot_be_published() {
        let (_home, _loader, _orchestrator, bus) = publish_harness();
        let manifest = publish_manifest("local/self-crowned", &[], true);
        let err = bus
            .publish_bundle_as(
                "ghcr.io/sheason2019/ride-std-workspace",
                &BundlePublishRequest::files(manifest.to_string(), files_request("export {}")),
            )
            .await
            .expect_err("publishing an essential package is refused");
        assert!(err.contains("essential"), "{err}");
    }

    #[tokio::test]
    async fn republishing_approved_code_reasks_and_unmounts_the_old_version() {
        let (home, _loader, orchestrator, bus) = publish_harness();
        let id = "local/foo";
        let dirs = seed_enabled_module(home.path(), id);
        orchestrator.mount_module(Arc::new(FakeModule(id.into())));
        assert!(bus.mounted_modules().contains(&id.to_string()));

        let new = publish_manifest(id, &["host_fs"], false);
        let report = bus
            .publish_bundle_as(
                "ghcr.io/sheason2019/ride-std-workspace",
                &BundlePublishRequest::files(new.to_string(), files_request("export const v = 2;")),
            )
            .await
            .expect("republish installs");
        assert!(!report.enabled, "{report:?}");
        assert_eq!(report.pending, vec![DangerousPermission::HostFs]);
        let saved = crate::bundle::BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state present");
        assert!(saved.approved_permissions.is_empty());
        assert!(!bus.mounted_modules().contains(&id.to_string()));
    }

    #[tokio::test]
    async fn republishing_keeps_disabled_flag() {
        let (home, loader, _orchestrator, bus) = publish_harness();
        let id = "local/foo";
        let dirs = seed_enabled_module(home.path(), id);
        let mut saved = crate::bundle::BundleState::load(&dirs.state())
            .expect("state loads")
            .expect("state present");
        saved.disabled = true;
        saved.save(&dirs.state()).expect("state saves");

        let again = publish_manifest(id, &[], false);
        let report = bus
            .publish_bundle_as(
                "ghcr.io/sheason2019/ride-std-workspace",
                &BundlePublishRequest::files(
                    again.to_string(),
                    files_request("export const v = 2;"),
                ),
            )
            .await
            .expect("republish installs");
        assert!(!report.enabled, "disabled stays disabled: {report:?}");
        let view = loader
            .list_views()
            .expect("views")
            .into_iter()
            .find(|view| view.id == id)
            .expect("foo view");
        assert!(view.disabled);
        assert!(
            loader
                .peer_manifest()
                .expect("peer manifest")
                .modules
                .iter()
                .all(|entry| entry.id != id)
        );
    }
}
