//! Host-owned package management RPC over WebSocket (`host/kernel#bundles`).

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use super::channel_peer::BundleChannel;
pub(crate) use super::channel_peer::BundleChannelState;
use crate::bundle::{BundleView, MAX_BUNDLE_ARTIFACT_BYTES, parse_permission};
use crate::hub::ConnectionHub;
use crate::wasm::{Bus, DangerousPermission};

pub const BUNDLES_CHANNEL: &str = "host/kernel#bundles";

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

pub(crate) async fn handle_ws_frame(bus: &Bus, peer: &str, text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("a bundle chain carries no request".into());
    }
    let BundleRequest { id, op } =
        serde_json::from_str(text).map_err(|err| format!("bundle request: {err}"))?;
    let hub = bus
        .connections()
        .ok_or_else(|| "no socket hub on this host".to_string())?;
    let mutates = op.mutates();
    let id_hint = op.module_id_hint();
    let old_gen = bus.loader().map_or(0, |loader| loader.generation());
    let mut changed_bundles = Vec::new();
    let mut succeeded = false;
    let reply = match answer(bus, op).await {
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
    hub.deliver(Some(peer), BUNDLES_CHANNEL, text)
        .map_err(|err| err.reason())?;
    if succeeded && mutates {
        let new_gen = bus.loader().map_or(0, |loader| loader.generation());
        if new_gen > old_gen {
            broadcast(bus, &hub, new_gen, changed_bundles);
        }
    }
    Ok(())
}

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
        BundleOp::PeerManifest => Ok(json!(loader.peer_manifest()?)),
        BundleOp::Install {
            archive_base64,
            approve,
        } => {
            let perms = parse_permission_list(&approve)?;
            let archive = decode_archive(&archive_base64)?;
            Ok(json!(loader.install(bus, &archive, &perms).await?))
        }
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

    #[test]
    fn a_request_round_trips_through_the_wire_shape() {
        let request = BundleRequest {
            id: "1".into(),
            op: BundleOp::Enable {
                package_id: "local/hello".into(),
                approve: vec!["host_fs".into()],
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
        let err = parse_permission_list(&["host_disk".into()]).expect_err("unknown");
        assert!(err.contains("host_disk"), "{err}");
        let perms =
            parse_permission_list(&["host_fs".into(), "host_fs".into()]).expect("perms parse");
        assert_eq!(perms, vec![DangerousPermission::HostFs]);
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
