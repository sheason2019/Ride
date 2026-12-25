use ride_kernel::module::{
    BatchInstallReport, CandidateCatalogSnapshot, CandidateSourceView, ModuleReport, ModuleView,
    RemoteModulePreview,
};
use ride_kernel::{ModuleRpcExt, ModuleSyncState};
use serde_json::{Value, json};
use tauri::State;

use crate::error::Failure;
use crate::ext_host::{
    TauriUiModuleDto, TauriWebRegistry, collect_tauri_ui_modules, resolve_tauri_web_module,
};

use super::HostState;

#[tauri::command]
pub async fn sync_modules(state: State<'_, HostState>) -> Result<ModuleSyncState, Failure> {
    state.peer()?.sync_modules().await.map_err(Failure::from)
}

#[tauri::command]
pub async fn modules_list(state: State<'_, HostState>) -> Result<Vec<ModuleView>, Failure> {
    state
        .peer()?
        .module_channel()?
        .list()
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn module_install_bytes(
    state: State<'_, HostState>,
    bytes: Vec<u8>,
    approve: Option<Vec<String>>,
) -> Result<ModuleReport, Failure> {
    let approve = approve.unwrap_or_default();
    state
        .peer()?
        .modules_install(bytes, &approve)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn module_install_path(
    state: State<'_, HostState>,
    path: String,
    approve: Option<Vec<String>>,
) -> Result<ModuleReport, Failure> {
    let approve = approve.unwrap_or_default();
    let peer = state.peer()?;
    let payload = ride_kernel::module::prepare_local_install(
        std::path::Path::new(&path),
        ride_kernel::is_loopback(peer.url()),
        false,
    )
    .map_err(Failure::invalid)?;
    match payload {
        ride_kernel::module::LocalModulePayload::Path(abs) => peer
            .modules_install_path(&abs.to_string_lossy(), &approve)
            .await
            .map_err(Failure::from),
        ride_kernel::module::LocalModulePayload::Archive(bytes) => peer
            .modules_install(bytes, &approve)
            .await
            .map_err(Failure::from),
    }
}

#[tauri::command]
pub async fn module_inspect_remote(
    state: State<'_, HostState>,
    spec: String,
) -> Result<RemoteModulePreview, Failure> {
    state
        .peer()?
        .module_channel()?
        .inspect_remote(&spec)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn module_install_url(
    state: State<'_, HostState>,
    spec: String,
    approve: Option<Vec<String>>,
) -> Result<ModuleReport, Failure> {
    let approve = approve.unwrap_or_default();
    state
        .peer()?
        .modules_install_url(&spec, &approve)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn module_install_batch(
    state: State<'_, HostState>,
    specs: Vec<String>,
) -> Result<BatchInstallReport, Failure> {
    state
        .peer()?
        .modules_install_batch(&specs)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn candidate_list(
    state: State<'_, HostState>,
) -> Result<CandidateCatalogSnapshot, Failure> {
    state
        .peer()?
        .module_channel()?
        .candidate_list()
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn candidate_subscribe(
    state: State<'_, HostState>,
    reference: String,
) -> Result<CandidateSourceView, Failure> {
    state
        .peer()?
        .module_channel()?
        .candidate_subscribe(&reference)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn candidate_unsubscribe(
    state: State<'_, HostState>,
    reference: String,
) -> Result<Value, Failure> {
    state
        .peer()?
        .module_channel()?
        .candidate_unsubscribe(&reference)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn candidate_set_enabled(
    state: State<'_, HostState>,
    reference: String,
    enabled: bool,
) -> Result<CandidateSourceView, Failure> {
    state
        .peer()?
        .module_channel()?
        .candidate_set_enabled(&reference, enabled)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn candidate_refresh(
    state: State<'_, HostState>,
    reference: Option<String>,
) -> Result<CandidateCatalogSnapshot, Failure> {
    state
        .peer()?
        .module_channel()?
        .candidate_refresh(reference.as_deref())
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn candidate_upgrade(
    state: State<'_, HostState>,
    refresh: Option<bool>,
) -> Result<BatchInstallReport, Failure> {
    state
        .peer()?
        .candidate_upgrade(refresh.unwrap_or(true))
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn module_rollback(
    state: State<'_, HostState>,
    id: String,
) -> Result<ModuleReport, Failure> {
    state
        .peer()?
        .modules_rollback(&id)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn module_set_enabled(
    state: State<'_, HostState>,
    id: String,
    enabled: bool,
    approve: Option<Vec<String>>,
) -> Result<ModuleReport, Failure> {
    let approve = approve.unwrap_or_default();
    state
        .peer()?
        .modules_set_enabled(&id, enabled, &approve)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn module_remove(
    state: State<'_, HostState>,
    id: String,
    purge: bool,
) -> Result<Value, Failure> {
    state
        .peer()?
        .modules_remove(&id, purge)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn module_version(state: State<'_, HostState>) -> Result<Value, Failure> {
    let central = match state.optional_peer() {
        Some(peer) => match peer.module_channel() {
            Ok(ch) => ch.version().await.ok(),
            Err(_) => None,
        },
        None => None,
    };
    Ok(json!({
        "peer": ride_kernel::BUILD_INFO,
        "central": central,
    }))
}

pub(crate) fn collect_ui_modules(
    peer: &ride_kernel::KernelRuntime,
    registry: Option<&TauriWebRegistry>,
) -> Vec<TauriUiModuleDto> {
    let Some(reg) = registry else {
        return Vec::new();
    };
    collect_tauri_ui_modules(reg, &peer.current_modules())
}

#[tauri::command]
pub async fn ui_modules_list(
    state: State<'_, HostState>,
) -> Result<Vec<TauriUiModuleDto>, Failure> {
    let Some(peer) = state.optional_peer() else {
        return Ok(Vec::new());
    };
    let registry = state.tauri_registry();
    Ok(collect_ui_modules(&peer, registry.as_deref()))
}

#[tauri::command]
pub async fn module_web_target(
    state: State<'_, HostState>,
    id: String,
) -> Result<Option<TauriUiModuleDto>, Failure> {
    let Some(peer) = state.optional_peer() else {
        return Ok(None);
    };
    let registry = state.tauri_registry();
    let synced = peer.current_modules();
    if let Some(found) =
        resolve_tauri_web_module(registry.as_deref(), &synced, &[], peer.url(), &id)
    {
        return Ok(Some(found));
    }
    let ch = peer.module_channel().map_err(Failure::from)?;
    let cached = ch.watch().borrow().clone();
    let installed = match cached {
        Some(list) => list,
        None => ch.list().await.map_err(Failure::from)?,
    };
    Ok(resolve_tauri_web_module(
        registry.as_deref(),
        &synced,
        &installed,
        peer.url(),
        &id,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn module_commands_handle_uninitialized_peer_without_panic() {
        let state = HostState::default();
        assert!(state.optional_peer().is_none());

        let central = state.optional_peer().map(|c| c.url().to_string());
        assert!(central.is_none());
        assert_eq!(
            state.peer().err().map(|e| e.code),
            Some("peer_uninitialized".to_string())
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_ui_modules_never_falls_back_to_stale_disk_modules() {
        let home =
            std::env::temp_dir().join(format!("ride-tauri-collect-ui-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let paths = ride_kernel::RidePaths::new(&home);
        // Plant an unmanaged UI folder under <home>/modules to confirm collect_ui_modules ignores it.
        let disk_ui = home.join("modules/stale-mod--000000000000/code/ui");
        std::fs::create_dir_all(&disk_ui).unwrap();
        std::fs::write(disk_ui.join("entry.js"), "export function mount() {}").unwrap();

        let peer = ride_kernel::KernelRuntime::start(
            ride_kernel::KernelConfig::peer("http://127.0.0.1:1").with_paths(paths),
        )
        .await
        .unwrap();
        let reg = TauriWebRegistry::new();
        assert!(collect_ui_modules(&peer, Some(&reg)).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
