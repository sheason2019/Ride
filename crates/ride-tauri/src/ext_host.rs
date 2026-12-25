//! `ride:tauri@0.1.2` Tauri UI module projection combining Peer-enabled and
//! Central-enabled web modules into a flat origin-isolated list.

pub use ride_kernel::{TauriHostExtension, TauriWebRegistry};

use ride_kernel::module::ModuleView;
use ride_kernel::{NodeRole, SyncedModule};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TauriUiModuleDto {
    pub id: String,
    pub storage_key: String,
    pub version: String,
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
            ui_sha256: meta.assets_sha256.clone(),
            origin_url,
            host_role,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Resolves any enabled module's isolated web origin for stacked/miniapp routing
/// without requiring it to register as a top-level Central entry via
/// `enable_tauri_web_access()`.
pub fn resolve_tauri_web_module(
    peer_registry: Option<&TauriWebRegistry>,
    synced: &[SyncedModule],
    installed: &[ModuleView],
    central_url: &str,
    module_id: &str,
) -> Option<TauriUiModuleDto> {
    let target = module_id.trim();
    if target.is_empty() {
        return None;
    }
    if let Some(meta) = synced.iter().find(|m| m.id == target) {
        let peer_enabled = peer_registry.is_some_and(|reg| reg.is_enabled(&meta.id));
        let resolved = if peer_enabled && let Some(origin) = &meta.peer_origin_url {
            Some((origin.clone(), NodeRole::Peer))
        } else if meta.central_web_enabled
            && let Some(origin) = &meta.central_origin_url
        {
            Some((origin.clone(), NodeRole::Central))
        } else if let Some(origin) = &meta.peer_origin_url {
            Some((origin.clone(), NodeRole::Peer))
        } else {
            meta.central_origin_url
                .as_ref()
                .map(|origin| (origin.clone(), NodeRole::Central))
        };
        let (origin_url, host_role) = resolved?;
        return Some(TauriUiModuleDto {
            id: meta.id.clone(),
            storage_key: meta.storage_key.clone(),
            version: meta.version.clone(),
            ui_sha256: meta.assets_sha256.clone(),
            origin_url,
            host_role,
        });
    }

    let view = installed
        .iter()
        .find(|m| m.id == target && m.enabled && !m.is_meta)?;
    let origin_url = ride_kernel::locator::module_origin_url(central_url, &view.storage_key)?;
    Some(TauriUiModuleDto {
        id: view.id.clone(),
        storage_key: view.storage_key.clone(),
        version: view.version.clone(),
        ui_sha256: None,
        origin_url,
        host_role: NodeRole::Central,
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
        central_web_enabled: bool,
    ) -> SyncedModule {
        SyncedModule {
            id: id.into(),
            storage_key: ride_kernel::storage_key(id),
            version: "0.2.0".into(),
            wasm_sha256: "a".repeat(64),
            assets_sha256: Some("b".repeat(64)),
            peer_origin_url: peer_origin.map(str::to_string),
            central_origin_url: central_origin.map(str::to_string),
            central_web_enabled,
            capabilities: vec![],
            sandbox_dir: PathBuf::from("/tmp/sandbox"),
        }
    }

    fn installed_view(id: &str, enabled: bool, is_meta: bool) -> ModuleView {
        ModuleView {
            id: id.into(),
            storage_key: ride_kernel::storage_key(id),
            version: "0.3.0".into(),
            enabled,
            disabled: !enabled,
            explicit: true,
            is_meta,
            dependencies: vec![],
            declared_permissions: vec![],
            approved_permissions: vec![],
            pending_permissions: vec![],
            has_wasm: !is_meta,
            has_assets: false,
            essential: false,
            order: 0,
            source: ride_kernel::module::ModuleSource::Binary,
            installed_at: String::new(),
            last_error: None,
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

    #[test]
    fn resolves_non_entry_peer_and_central_miniapp_origins() {
        let peer_reg = TauriWebRegistry::new();
        let synced = vec![
            synced_mod(
                "local/mini-peer",
                Some("http://local-mini-peer.localhost:41000"),
                Some("http://local-mini-peer.localhost:17433"),
                false,
            ),
            synced_mod(
                "local/mini-dormant",
                None,
                Some("http://local-mini-dormant.localhost:17433"),
                false,
            ),
        ];
        let installed = vec![
            installed_view("local/mini-central", true, false),
            installed_view("local/disabled-mini", false, false),
            installed_view("local/meta-pkg", true, true),
        ];

        let peer_target = resolve_tauri_web_module(
            Some(&peer_reg),
            &synced,
            &installed,
            "http://127.0.0.1:17433",
            "local/mini-peer",
        )
        .expect("peer miniapp resolves");
        assert_eq!(peer_target.host_role, NodeRole::Peer);
        assert_eq!(
            peer_target.origin_url,
            "http://local-mini-peer.localhost:41000"
        );

        let dormant_target = resolve_tauri_web_module(
            Some(&peer_reg),
            &synced,
            &installed,
            "http://127.0.0.1:17433",
            "local/mini-dormant",
        )
        .expect("dormant-on-peer miniapp resolves to central");
        assert_eq!(dormant_target.host_role, NodeRole::Central);
        assert_eq!(
            dormant_target.origin_url,
            "http://local-mini-dormant.localhost:17433"
        );

        let central_target = resolve_tauri_web_module(
            Some(&peer_reg),
            &synced,
            &installed,
            "http://127.0.0.1:17433",
            "local/mini-central",
        )
        .expect("central-only miniapp resolves");
        assert_eq!(central_target.host_role, NodeRole::Central);
        assert_eq!(
            central_target.origin_url,
            format!(
                "http://{}.localhost:17433",
                ride_kernel::storage_key("local/mini-central")
            )
        );

        assert!(
            resolve_tauri_web_module(
                Some(&peer_reg),
                &synced,
                &installed,
                "http://127.0.0.1:17433",
                "local/disabled-mini",
            )
            .is_none()
        );
        assert!(
            resolve_tauri_web_module(
                Some(&peer_reg),
                &synced,
                &installed,
                "http://127.0.0.1:17433",
                "local/meta-pkg",
            )
            .is_none()
        );
    }
}
