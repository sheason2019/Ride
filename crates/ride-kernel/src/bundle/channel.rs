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

use std::collections::BTreeMap;

use base64::Engine as _;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) use super::channel_peer::BundleChannelState;
pub use super::channel_peer::{BundleChannel, PeerBundleModule};
use crate::bundle::{
    BundleReport, BundleView, ChannelApprovalMap, MAX_BUNDLE_ARTIFACT_BYTES, ModuleApprovalMap,
    parse_permission,
};
use crate::hub::ConnectionHub;
use crate::wasm::{
    Bus, BusModule, ChannelApproval, DangerousPermission, ListenRole, ListenerInvocation,
    ModuleManifest,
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
    PeerManifest,
    /// Current resolved routing topology and waiting modules.
    Topology,
    /// Set (or clear when `modules` is empty) user override ordering for `(channel, role)`.
    SetBusOrder {
        channel: String,
        role: ListenRole,
        #[serde(default)]
        modules: Vec<String>,
    },
    Install {
        archive_base64: String,
        #[serde(default)]
        approve: BTreeMap<String, Vec<String>>,
        #[serde(default)]
        approve_channels: BTreeMap<String, Vec<String>>,
    },
    InstallPath {
        path: String,
        #[serde(default)]
        approve: BTreeMap<String, Vec<String>>,
        #[serde(default)]
        approve_channels: BTreeMap<String, Vec<String>>,
    },
    InspectRemote {
        spec: String,
    },
    InstallUrl {
        spec: String,
        #[serde(default)]
        approve: BTreeMap<String, Vec<String>>,
        #[serde(default)]
        approve_channels: BTreeMap<String, Vec<String>>,
    },
    Upgrade {
        name: String,
        #[serde(default)]
        approve: BTreeMap<String, Vec<String>>,
        #[serde(default)]
        approve_channels: BTreeMap<String, Vec<String>>,
    },
    Rollback {
        name: String,
    },
    Gc,
    Enable {
        name: String,
        #[serde(default)]
        approve: BTreeMap<String, Vec<String>>,
        #[serde(default)]
        approve_channels: BTreeMap<String, Vec<String>>,
    },
    Disable {
        name: String,
    },
    /// Switch one module of a bundle on or off, optionally granting approvals.
    SetModuleEnabled {
        name: String,
        module: String,
        enabled: bool,
        #[serde(default)]
        approve: Vec<String>,
        #[serde(default)]
        approve_channels: Vec<String>,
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
                | Self::PeerManifest
                | Self::Topology
                | Self::SetBusOrder { .. }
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
                    return Err("a bundle publish carries no request".into());
                }
                let caller = meta.map(|m| m.caller.bundle).unwrap_or_default();
                let old_gen = bus.loader().map_or(0, |loader| loader.generation());
                let report = answer_publish(&bus, &caller, &request).await?;
                let bytes = serde_json::to_vec(&BundlePublishReply(report.clone()))
                    .map_err(|err| err.to_string())?;
                bus.network.set_response(invocation.chain_id, bytes);
                if bus.loader().map_or(0, |loader| loader.generation()) > old_gen {
                    notify_bundles_changed(&bus, vec![report.name]);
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
            let (approve, ch) = parse_mixed_module_approvals(&approve, &approve_channels)?;
            let archive = decode_archive(&archive_base64)?;
            let report = loader
                .install_with_channels(bus, &archive, &approve, &ch)
                .await?;
            Ok(json!(report))
        }
        BundleOp::InstallPath {
            path,
            approve,
            approve_channels,
        } => {
            let (approve, ch) = parse_mixed_module_approvals(&approve, &approve_channels)?;
            let report = loader
                .install_path_with_channels(bus, std::path::Path::new(&path), &approve, &ch)
                .await?;
            Ok(json!(report))
        }
        BundleOp::InspectRemote { spec } => {
            let preview = loader.inspect_remote(&spec).await?;
            Ok(json!(preview))
        }
        BundleOp::InstallUrl {
            spec,
            approve,
            approve_channels,
        } => {
            let (approve, ch) = parse_mixed_module_approvals(&approve, &approve_channels)?;
            let report = loader
                .install_remote_with_channels(bus, &spec, &approve, &ch)
                .await?;
            Ok(json!(report))
        }
        BundleOp::Upgrade {
            name,
            approve,
            approve_channels,
        } => {
            let (approve, ch) = parse_mixed_module_approvals(&approve, &approve_channels)?;
            let report = loader
                .upgrade_with_channels(bus, &name, &approve, &ch)
                .await?;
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
        BundleOp::Enable {
            name,
            approve,
            approve_channels,
        } => {
            let (approve, ch) = parse_mixed_module_approvals(&approve, &approve_channels)?;
            let report = loader
                .set_enabled_with_channels(bus, &name, true, &approve, &ch)
                .await?;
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
            approve_channels,
        } => {
            let (perms, ch) = parse_mixed_list(&approve, &approve_channels)?;
            let report = loader
                .set_module_enabled_with_channels(bus, &name, &module, enabled, &perms, &ch)
                .await?;
            Ok(json!(report))
        }
        BundleOp::Remove { name, purge } => {
            loader.remove(bus, &name, purge).await?;
            Ok(json!({ "removed": name }))
        }
    }
}

/// Broadcasts `Changed` and returns `(permissions, channel_approvals)` parsing helpers.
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

fn parse_mixed_module_approvals(
    raw: &BTreeMap<String, Vec<String>>,
    raw_channels: &BTreeMap<String, Vec<String>>,
) -> Result<(ModuleApprovalMap, ChannelApprovalMap), String> {
    let mut perms = BTreeMap::new();
    let mut channels = BTreeMap::new();
    for (module, tokens) in raw {
        let (p, ch) = parse_mixed_list(tokens, &[])?;
        if !p.is_empty() {
            perms.insert(module.clone(), p);
        }
        if !ch.is_empty() {
            channels.insert(module.clone(), ch);
        }
    }
    for (module, tokens) in raw_channels {
        let (_, ch) = parse_mixed_list(&[], tokens)?;
        if !ch.is_empty() {
            let entry = channels.entry(module.clone()).or_default();
            for item in ch {
                if !entry.contains(&item) {
                    entry.push(item);
                }
            }
        }
    }
    Ok((perms, channels))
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
                name: "hello".into(),
                approve: BTreeMap::from([("hello-mod".into(), vec!["host_fs".into()])]),
                approve_channels: BTreeMap::new(),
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
                approve_channels: BTreeMap::new(),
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
        let err = parse_mixed_list(&["host_disk".into()], &[]).expect_err("unknown");
        assert!(err.contains("host_disk"), "{err}");
        assert_eq!(
            parse_mixed_list(&["host_fs".into(), "host_fs".into()], &[])
                .expect("known")
                .0,
            vec![DangerousPermission::HostFs],
            "a repeated approval is one approval"
        );
        let (parsed, ch) = parse_mixed_module_approvals(
            &BTreeMap::from([(
                "mod-a".into(),
                vec![
                    "host_fs".into(),
                    "host_fs".into(),
                    "override:ride-std::provider::stream".into(),
                ],
            )]),
            &BTreeMap::new(),
        )
        .expect("module approvals parse");
        assert_eq!(
            parsed,
            BTreeMap::from([("mod-a".into(), vec![DangerousPermission::HostFs])])
        );
        assert_eq!(
            ch,
            BTreeMap::from([(
                "mod-a".into(),
                vec![ChannelApproval::new(
                    "ride-std::provider::stream",
                    ListenRole::Override,
                )]
            )])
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
        assert!(!BundleOp::Topology.mutates());
        assert!(
            BundleOp::InstallUrl {
                spec: "owner/repo".into(),
                approve: BTreeMap::new(),
                approve_channels: BTreeMap::new(),
            }
            .mutates()
        );
        assert!(
            BundleOp::Upgrade {
                name: "x".into(),
                approve: BTreeMap::new(),
                approve_channels: BTreeMap::new(),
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
                approve_channels: vec![],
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
            "version": "0.3.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "essential": essential,
            "modules": [{
                "name": module,
                "version": "0.3.0",
                "wasm": "mod.wasm",
                "assets": "assets",
                "permissions": { "dangerous": dangerous },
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
        std::fs::create_dir_all(dir.join("assets")).expect("assets dir");
        std::fs::write(dir.join("bundle.json"), manifest.to_string()).expect("manifest");
        std::fs::write(
            dir.join("mod.wasm"),
            crate::bundle::test_network_listener_wasm(),
        )
        .expect("wasm");
        std::fs::write(dir.join("assets/entry.js"), entry).expect("entry");
        dir
    }

    struct FakeModule(&'static str, String);

    impl BusModule for FakeModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new(self.1.clone())
        }

        fn bundle_name(&self) -> Option<&str> {
            Some(self.0)
        }
    }

    fn seed_enabled_bundle(home: &std::path::Path, name: &str, module: &str) -> BundleDirs {
        let paths = crate::host::RidePaths::new(home);
        let dirs = BundleDirs::new(&paths, name);
        std::fs::create_dir_all(dirs.code().join("assets")).expect("seed code dir");
        let manifest = publish_manifest(name, module, &["host_fs"], false);
        std::fs::write(dirs.code().join("bundle.json"), manifest.to_string())
            .expect("seed manifest");
        std::fs::write(
            dirs.code().join("mod.wasm"),
            crate::bundle::test_network_listener_wasm(),
        )
        .expect("seed wasm");
        std::fs::write(dirs.code().join("assets/entry.js"), "export const v = 1;")
            .expect("seed entry");
        let mut state = crate::bundle::BundleState::new(name, "0.2.0");
        state
            .module_approvals
            .insert(module.into(), vec![DangerousPermission::HostFs]);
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
        let dirs = BundleDirs::new(&paths, "ride-std");
        std::fs::create_dir_all(dirs.code().join("assets")).expect("essential code dir");
        let manifest = publish_manifest("ride-std", "ride-std-workspace", &["host_fs"], true);
        std::fs::write(dirs.code().join("bundle.json"), manifest.to_string())
            .expect("essential manifest");
        std::fs::write(
            dirs.code().join("mod.wasm"),
            crate::bundle::test_network_listener_wasm(),
        )
        .expect("essential wasm");
        std::fs::write(dirs.code().join("assets/entry.js"), "export {}").expect("essential asset");
        let state = crate::bundle::BundleState::new("ride-std", "0.2.0");
        state.save(&dirs.state()).expect("essential state");
        let runtime = crate::wasm::WasmRuntime::new().expect("runtime");
        let loader = Arc::new(crate::bundle::ModuleLoader::new(
            crate::bundle::LoaderContext::new(runtime, paths, crate::wasm::NodeRole::Center),
        ));
        let orchestrator = crate::wasm::Orchestrator::new().with_loader(Arc::clone(&loader));
        let bus = orchestrator.bus();
        assert!(loader.is_essential_bundle("ride-std"));
        (home, loader, orchestrator, bus)
    }

    fn files_request(entry: &str) -> BTreeMap<String, BundlePublishFile> {
        use base64::Engine as _;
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

    fn wasm_publish_request(name: &str, module: &str) -> BundlePublishRequest {
        let manifest = serde_json::json!({
            "name": name,
            "version": "0.3.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "modules": [{
                "name": module,
                "version": "0.3.0",
                "wasm": "mod.wasm",
                "assets": "assets",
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
        orchestrator.mount_module(Arc::new(FakeModule("foo", "foo-mod".into())));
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
                .peer_manifest()
                .expect("peer manifest")
                .modules
                .iter()
                .all(|entry| entry.manifest.name != "foo-mod"),
            "the disabled module is not handed to peers"
        );
    }

    #[tokio::test]
    async fn a_pending_publish_cannot_unmount_another_bundles_module_by_colliding_name() {
        let (_home, loader, orchestrator, bus) = publish_harness();
        assert!(
            !loader.is_essential_bundle("evil"),
            "evil is no platform bundle"
        );
        orchestrator.mount_module(Arc::new(FakeModule(
            "ride-std",
            "ride-std-workspace".into(),
        )));
        assert!(
            bus.mounted_modules()
                .contains(&"ride-std-workspace".to_string())
        );

        // A fresh dangerous bundle whose only module reuses the mounted
        // module's name: publishing it must be refused before mounting or
        // unmounting another bundle's module.
        let evil = publish_manifest("evil", "ride-std-workspace", &["host_fs"], false);
        let err = bus
            .publish_bundle_as(
                "ride-std",
                &BundlePublishRequest::files(evil.to_string(), files_request("export {}")),
            )
            .await
            .expect_err("colliding module name must be refused");
        assert!(err.contains("already owned by another bundle"), "{err}");
        assert!(
            bus.mounted_modules()
                .contains(&"ride-std-workspace".to_string()),
            "another bundle's module must survive a colliding publish"
        );
    }

    #[tokio::test]
    async fn a_publish_cannot_hijack_a_mounted_module_name_but_its_owner_can_upgrade() {
        let (home, loader, orchestrator, bus) = publish_harness();
        orchestrator.mount_module(Arc::new(FakeModule(
            "ride-std",
            "ride-std-workspace".into(),
        )));

        // Zero-danger, so no approval stands in the way: only the
        // module-ownership gate can stop this hot-swap hijack.
        let err = bus
            .publish_bundle_as(
                "ride-std",
                &wasm_publish_request("hijack", "ride-std-workspace"),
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
        orchestrator.mount_module(Arc::new(FakeModule("foo", "foo-mod".into())));
        let err = bus
            .publish_bundle_as("ride-std", &wasm_publish_request("foo", "foo-mod"))
            .await
            .expect_err("the bogus wasm fails to prepare, past the ownership gate");
        assert!(
            !err.contains("already owned by another bundle"),
            "the owning bundle's own upgrade is not a hijack: {err}"
        );
    }

    #[tokio::test]
    async fn a_publish_cannot_hijack_a_peer_distributed_module_name() {
        let (home, loader, orchestrator, bus) = publish_harness();
        let src = home.path().join("platform-client-src");
        std::fs::create_dir_all(&src).expect("seed dir");
        let manifest = serde_json::json!({
            "name": "platform-client",
            "version": "0.3.0",
            "protocol": crate::wasm::PROTOCOL_VERSION,
            "modules": [{
                "name": "ride-std-client",
                "version": "0.3.0",
                "wasm": "c.wasm",
            }],
        });
        std::fs::write(src.join("bundle.json"), manifest.to_string()).expect("seed manifest");
        let wasm_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "tests/fixtures/network-listener/target/wasm32-wasip2/release/network_listener.wasm",
        );
        let wasm_bytes = std::fs::read(&wasm_path).expect("network_listener.wasm exists");
        std::fs::write(src.join("c.wasm"), wasm_bytes).expect("seed wasm");
        crate::bundle::seed_bundle_from_dir(&loader.context().paths, &src).expect("seed bundle");
        let _ = loader.mount_installed(&orchestrator);
        assert!(
            loader
                .peer_manifest()
                .expect("peer manifest")
                .modules
                .iter()
                .any(|entry| entry.bundle == "platform-client"
                    && entry.manifest.name == "ride-std-client"),
            "the installed bundle module is distributed"
        );

        let err = bus
            .publish_bundle_as(
                "ride-std",
                &wasm_publish_request("hijack-client", "ride-std-client"),
            )
            .await
            .expect_err("a distributed module name collision is refused");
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
