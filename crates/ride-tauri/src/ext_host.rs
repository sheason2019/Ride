//! `ride:tauri@0.1.2` Tauri UI module projection combining Peer-enabled and
//! Central-enabled web modules into a flat origin-isolated list.

pub use ride_kernel::{TauriHostExtension, TauriWebRegistry};

use ride_kernel::{NodeRole, SyncedModule};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TauriUiModuleDto {
    pub id: String,
    pub storage_key: String,
    pub version: String,
    #[serde(default)]
    pub provides: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_sha256: Option<String>,
    pub origin_url: String,
    pub host_role: NodeRole,
}

/// Projects live `enable_tauri_web_access()` registrations from both Peer and
/// Central into a deterministic list of origin-isolated web modules.
///
/// Precedence when a module calls `enable_tauri_web_access()` on both roles:
/// Peer local origin wins over Central origin.
pub fn collect_tauri_ui_modules(
    peer_registry: &TauriWebRegistry,
    synced: &[SyncedModule],
) -> Vec<TauriUiModuleDto> {
    let mut out = Vec::new();
    for meta in synced {
        let resolved = if peer_registry.is_enabled(&meta.id)
            && let Some(origin) = &meta.peer_origin_url
        {
            Some((origin.clone(), NodeRole::Peer))
        } else if meta.central_web_enabled
            && let Some(origin) = &meta.central_origin_url
        {
            Some((origin.clone(), NodeRole::Central))
        } else {
            None
        };
        let Some((origin_url, host_role)) = resolved else {
            continue;
        };
        out.push(TauriUiModuleDto {
            id: meta.id.clone(),
            storage_key: meta.storage_key.clone(),
            version: meta.version.clone(),
            provides: meta.provides.clone(),
            ui_sha256: meta.assets_sha256.clone(),
            origin_url,
            host_role,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn synced_mod(
        id: &str,
        peer_origin: Option<&str>,
        central_origin: Option<&str>,
        central_web_enabled: bool,
    ) -> SyncedModule {
        SyncedModule {
            id: id.into(),
            storage_key: ride_kernel::storage_key(id),
            version: "0.2.0".into(),
            provides: vec![],
            wasm_sha256: "a".repeat(64),
            assets_sha256: Some("b".repeat(64)),
            peer_origin_url: peer_origin.map(str::to_string),
            central_origin_url: central_origin.map(str::to_string),
            central_web_enabled,
            capabilities: vec![],
            sandbox_dir: PathBuf::from("/tmp/sandbox"),
        }
    }

    #[test]
    fn collects_peer_and_central_web_modules_with_peer_precedence() {
        let peer_reg = TauriWebRegistry::new();
        let peer_inst = peer_reg.alloc_instance("local/chat".into());
        peer_reg.enable_instance(peer_inst).unwrap();
        let both_inst = peer_reg.alloc_instance("local/dual".into());
        peer_reg.enable_instance(both_inst).unwrap();

        let synced = vec![
            synced_mod(
                "local/chat",
                Some("http://local-chat.localhost:41000"),
                Some("http://local-chat.localhost:17433"),
                false,
            ),
            synced_mod(
                "local/central-dashboard",
                None,
                Some("http://local-central-dashboard.localhost:17433"),
                true,
            ),
            synced_mod(
                "local/dual",
                Some("http://local-dual.localhost:41000"),
                Some("http://local-dual.localhost:17433"),
                true,
            ),
            synced_mod(
                "local/headless",
                Some("http://local-headless.localhost:41000"),
                Some("http://local-headless.localhost:17433"),
                false,
            ),
        ];

        let collected = collect_tauri_ui_modules(&peer_reg, &synced);
        let ids: Vec<&str> = collected.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["local/central-dashboard", "local/chat", "local/dual"]
        );

        assert_eq!(collected[0].host_role, NodeRole::Central);
        assert_eq!(
            collected[0].origin_url,
            "http://local-central-dashboard.localhost:17433"
        );
        assert_eq!(collected[1].host_role, NodeRole::Peer);
        assert_eq!(collected[1].origin_url, "http://local-chat.localhost:41000");
        assert_eq!(collected[2].host_role, NodeRole::Peer);
        assert_eq!(collected[2].origin_url, "http://local-dual.localhost:41000");
    }
}
