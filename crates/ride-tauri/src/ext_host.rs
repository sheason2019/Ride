//! Tauri shell entry discovery over `host/tauri#ext/entries` (`bus::gather`)
//! and unified isolated web origin resolution from `SyncedModule`.

use std::collections::{BTreeMap, HashMap};

use ride_kernel::wasm::ContributionData;
use ride_kernel::zenoh_proto::{GatherOptions, GatherScope};
use ride_kernel::{KernelRuntime, NodeRole, SyncedModule};
use serde::{Deserialize, Serialize};

pub const TAURI_EXT_ENTRIES: &str = "host/tauri#ext/entries";
const ENTRY_GATHER_TIMEOUT_MS: u64 = 1_500;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct TauriEntryMeta {
    title: Option<String>,
    title_i18n: BTreeMap<String, String>,
    order: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TauriUiModuleDto {
    pub id: String,
    pub storage_key: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_sha256: Option<String>,
    pub origin_url: String,
    pub host_role: NodeRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub title_i18n: BTreeMap<String, String>,
    #[serde(default)]
    pub order: i32,
}

fn parse_entry_contributions(
    contributions: &[ContributionData],
) -> HashMap<String, TauriEntryMeta> {
    let mut out = HashMap::new();
    for contrib in contributions {
        let raw = match &contrib.outcome {
            Ok(raw) => raw,
            Err(err) => {
                eprintln!(
                    "tauri: entry contributor `{}` failed: {err}",
                    contrib.source
                );
                continue;
            }
        };
        let mut meta = if raw.is_empty() {
            TauriEntryMeta::default()
        } else {
            match serde_json::from_slice::<TauriEntryMeta>(raw) {
                Ok(parsed) => parsed,
                Err(err) => {
                    eprintln!(
                        "tauri: invalid entry contribution from `{}`: {err}",
                        contrib.source
                    );
                    continue;
                }
            }
        };
        meta.title = meta
            .title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        out.insert(contrib.source.as_str().to_string(), meta);
    }
    out
}

/// Projects gathered `host/tauri#ext/entries` contributions from Peer and
/// Central onto synced modules. When a module replies on both roles, Peer
/// local origin wins over Central origin.
pub fn project_tauri_ui_modules(
    synced: &[SyncedModule],
    peer_contributions: &[ContributionData],
    central_contributions: &[ContributionData],
) -> Vec<TauriUiModuleDto> {
    let peer_entries = parse_entry_contributions(peer_contributions);
    let central_entries = parse_entry_contributions(central_contributions);
    let mut out = Vec::new();
    for meta in synced {
        let resolved = if let Some(entry) = peer_entries.get(&meta.id)
            && let Some(origin) = &meta.peer_origin_url
        {
            Some((origin.clone(), NodeRole::Peer, entry))
        } else if let Some(entry) = central_entries.get(&meta.id)
            && let Some(origin) = &meta.central_origin_url
        {
            Some((origin.clone(), NodeRole::Central, entry))
        } else {
            None
        };
        let Some((origin_url, host_role, entry)) = resolved else {
            continue;
        };
        out.push(TauriUiModuleDto {
            id: meta.id.clone(),
            storage_key: meta.storage_key.clone(),
            version: meta.version.clone(),
            ui_sha256: meta.assets_sha256.clone(),
            origin_url,
            host_role,
            title: entry.title.clone(),
            title_i18n: entry.title_i18n.clone(),
            order: entry.order,
        });
    }
    out.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
    out
}

/// Discovers top-level Tauri shell entries by gathering `host/tauri#ext/entries`
/// across local Peer modules and remote Central modules in parallel.
pub async fn gather_tauri_ui_modules(
    peer: &KernelRuntime,
    synced: &[SyncedModule],
) -> Vec<TauriUiModuleDto> {
    if synced.is_empty() {
        return Vec::new();
    }
    let bus = peer.bus();
    let (peer_res, central_res) = tokio::join!(
        bus.gather(
            TAURI_EXT_ENTRIES,
            b"{}".to_vec(),
            GatherOptions {
                scope: GatherScope::Local,
                timeout_ms: Some(ENTRY_GATHER_TIMEOUT_MS),
                trace_id: None,
            },
        ),
        bus.gather(
            TAURI_EXT_ENTRIES,
            b"{}".to_vec(),
            GatherOptions {
                scope: GatherScope::Central,
                timeout_ms: Some(ENTRY_GATHER_TIMEOUT_MS),
                trace_id: None,
            },
        ),
    );
    let peer_contribs = match peer_res {
        Ok(items) => items,
        Err(err) => {
            eprintln!("tauri: peer entry gather failed: {err}");
            Vec::new()
        }
    };
    let central_contribs = match central_res {
        Ok(items) => items,
        Err(err) => {
            if peer.connection_ready() {
                eprintln!("tauri: central entry gather failed: {err}");
            }
            Vec::new()
        }
    };
    project_tauri_ui_modules(synced, &peer_contribs, &central_contribs)
}

/// Resolves any synced module's isolated web origin for stacked/miniapp routing
/// without requiring it to register as a top-level shell entry.
pub fn resolve_tauri_web_module(
    synced: &[SyncedModule],
    module_id: &str,
) -> Option<TauriUiModuleDto> {
    let target = module_id.trim();
    if target.is_empty() {
        return None;
    }
    let meta = synced.iter().find(|m| m.id == target)?;
    let (origin_url, host_role) = if let Some(origin) = &meta.peer_origin_url {
        (origin.clone(), NodeRole::Peer)
    } else if let Some(origin) = &meta.central_origin_url {
        (origin.clone(), NodeRole::Central)
    } else {
        return None;
    };
    Some(TauriUiModuleDto {
        id: meta.id.clone(),
        storage_key: meta.storage_key.clone(),
        version: meta.version.clone(),
        ui_sha256: meta.assets_sha256.clone(),
        origin_url,
        host_role,
        title: None,
        title_i18n: BTreeMap::new(),
        order: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn synced_mod(
        id: &str,
        peer_origin: Option<&str>,
        central_origin: Option<&str>,
    ) -> SyncedModule {
        SyncedModule {
            id: id.into(),
            storage_key: ride_kernel::storage_key(id),
            version: "0.3.0".into(),
            wasm_sha256: "abc".into(),
            assets_sha256: Some("def".into()),
            peer_origin_url: peer_origin.map(str::to_string),
            central_origin_url: central_origin.map(str::to_string),
            sandbox_dir: PathBuf::from("/tmp/sandbox"),
        }
    }

    fn contrib(source: &str, body: &[u8]) -> ContributionData {
        ContributionData {
            source: ride_kernel::ModuleKey::new(source),
            outcome: Ok(body.to_vec()),
        }
    }

    #[test]
    fn projects_peer_and_central_entries_with_peer_precedence_and_order() {
        let synced = vec![
            synced_mod(
                "local/peer-only",
                Some("http://local-peer.localhost:41000"),
                Some("http://local-peer.localhost:17433"),
            ),
            synced_mod(
                "local/central-only",
                None,
                Some("http://local-central.localhost:17433"),
            ),
            synced_mod(
                "local/dual",
                Some("http://local-dual.localhost:41000"),
                Some("http://local-dual.localhost:17433"),
            ),
            synced_mod(
                "local/no-entry",
                Some("http://local-no.localhost:41000"),
                Some("http://local-no.localhost:17433"),
            ),
        ];

        let peer_contribs = vec![
            contrib(
                "local/peer-only",
                r#"{"title":"Chat","title_i18n":{"zh":"对话"},"order":10}"#.as_bytes(),
            ),
            contrib("local/dual", br#"{"title":"Dual Peer","order":5}"#),
        ];
        let central_contribs = vec![
            contrib("local/central-only", b"{}"),
            contrib("local/dual", br#"{"title":"Dual Central","order":20}"#),
            ContributionData {
                source: ride_kernel::ModuleKey::new("local/broken"),
                outcome: Err("boom".into()),
            },
        ];

        let collected = project_tauri_ui_modules(&synced, &peer_contribs, &central_contribs);
        assert_eq!(collected.len(), 3);
        assert_eq!(collected[0].id, "local/central-only");
        assert_eq!(collected[0].host_role, NodeRole::Central);
        assert_eq!(collected[0].order, 0);
        assert_eq!(collected[0].title, None);

        assert_eq!(collected[1].id, "local/dual");
        assert_eq!(collected[1].host_role, NodeRole::Peer);
        assert_eq!(collected[1].origin_url, "http://local-dual.localhost:41000");
        assert_eq!(collected[1].title.as_deref(), Some("Dual Peer"));

        assert_eq!(collected[2].id, "local/peer-only");
        assert_eq!(collected[2].host_role, NodeRole::Peer);
        assert_eq!(collected[2].title.as_deref(), Some("Chat"));
        assert_eq!(
            collected[2].title_i18n.get("zh").map(String::as_str),
            Some("对话")
        );
    }

    #[test]
    fn resolves_non_entry_peer_and_dormant_central_miniapp_origins() {
        let synced = vec![
            synced_mod(
                "local/mini-peer",
                Some("http://local-mini-peer.localhost:41000"),
                Some("http://local-mini-peer.localhost:17433"),
            ),
            synced_mod(
                "local/mini-dormant",
                None,
                Some("http://local-mini-dormant.localhost:17433"),
            ),
            synced_mod("local/no-origin", None, None),
        ];

        let peer_target =
            resolve_tauri_web_module(&synced, "local/mini-peer").expect("peer miniapp resolves");
        assert_eq!(peer_target.host_role, NodeRole::Peer);
        assert_eq!(
            peer_target.origin_url,
            "http://local-mini-peer.localhost:41000"
        );

        let dormant_target = resolve_tauri_web_module(&synced, "local/mini-dormant")
            .expect("dormant-on-peer miniapp resolves to central");
        assert_eq!(dormant_target.host_role, NodeRole::Central);
        assert_eq!(
            dormant_target.origin_url,
            "http://local-mini-dormant.localhost:17433"
        );

        assert!(resolve_tauri_web_module(&synced, "local/no-origin").is_none());
        assert!(resolve_tauri_web_module(&synced, "local/unknown").is_none());
    }

    struct EntryResponder {
        id: &'static str,
        payload: &'static [u8],
    }

    impl ride_kernel::wasm::BusModule for EntryResponder {
        fn manifest(&self) -> ride_kernel::wasm::ModuleManifest {
            ride_kernel::wasm::ModuleManifest::new(self.id)
        }

        fn subscriptions(&self) -> Vec<String> {
            vec![TAURI_EXT_ENTRIES.to_string()]
        }

        fn deliver(
            &self,
            _bus: &ride_kernel::wasm::Bus,
            _delivery: ride_kernel::wasm::Delivery,
        ) -> futures::future::BoxFuture<'_, Result<Vec<u8>, String>> {
            let bytes = self.payload.to_vec();
            Box::pin(async move { Ok(bytes) })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gathers_live_entries_over_peer_bus_channel() {
        let tmp = std::env::temp_dir().join(format!(
            "ride-tauri-gather-entries-{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let peer = KernelRuntime::start(
            ride_kernel::KernelConfig::peer("http://127.0.0.1:1")
                .with_paths(ride_kernel::RidePaths::new(&tmp)),
        )
        .await
        .expect("peer starts");

        peer.bus()
            .mount_local(std::sync::Arc::new(EntryResponder {
                id: "local/chat",
                payload: r#"{"title":"Chat","title_i18n":{"zh":"对话"},"order":10}"#.as_bytes(),
            }))
            .expect("mount entry responder");

        let synced = vec![
            synced_mod(
                "local/chat",
                Some("http://local-chat.localhost:41000"),
                Some("http://local-chat.localhost:17433"),
            ),
            synced_mod(
                "local/non-entry",
                Some("http://local-non-entry.localhost:41000"),
                Some("http://local-non-entry.localhost:17433"),
            ),
        ];

        let gathered = gather_tauri_ui_modules(&peer, &synced).await;
        assert_eq!(gathered.len(), 1);
        assert_eq!(gathered[0].id, "local/chat");
        assert_eq!(gathered[0].host_role, NodeRole::Peer);
        assert_eq!(gathered[0].origin_url, "http://local-chat.localhost:41000");
        assert_eq!(gathered[0].title.as_deref(), Some("Chat"));
        assert_eq!(
            gathered[0].title_i18n.get("zh").map(String::as_str),
            Some("对话")
        );
        assert_eq!(gathered[0].order, 10);

        peer.shutdown();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
