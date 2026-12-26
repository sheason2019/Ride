use ride_kernel::module::{
    BatchInstallReport, CandidateCatalogSnapshot, CandidateSourceView, ModuleReport, ModuleView,
    RemoteModulePreview,
};
use ride_kernel::{ModuleRpcExt, ModuleSyncState};
use serde_json::{Value, json};
use tauri::State;

use crate::error::Failure;
use crate::ext_host::{TauriUiModuleDto, gather_tauri_ui_modules, resolve_tauri_web_module};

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
        ride_kernel::locator_is_loopback(peer.url()),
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

pub async fn module_version_json(state: &HostState) -> Value {
    let central = match state.optional_peer() {
        Some(peer) => match peer.module_channel() {
            Ok(ch) => ch.version().await.ok(),
            Err(_) => None,
        },
        None => None,
    };
    json!({
        "peer": ride_kernel::BUILD_INFO,
        "central": central,
    })
}

#[tauri::command]
pub async fn module_version(state: State<'_, HostState>) -> Result<Value, Failure> {
    Ok(module_version_json(&state).await)
}

pub async fn ui_modules_list_inner(state: &HostState) -> Vec<TauriUiModuleDto> {
    let Some(peer) = state.optional_peer() else {
        return Vec::new();
    };
    gather_tauri_ui_modules(&peer, &peer.current_modules()).await
}

#[tauri::command]
pub async fn ui_modules_list(
    state: State<'_, HostState>,
) -> Result<Vec<TauriUiModuleDto>, Failure> {
    Ok(ui_modules_list_inner(&state).await)
}

pub fn module_web_target_inner(state: &HostState, id: &str) -> Option<TauriUiModuleDto> {
    let peer = state.optional_peer()?;
    let synced = peer.current_modules();
    resolve_tauri_web_module(&synced, id)
}

#[tauri::command]
pub async fn module_web_target(
    state: State<'_, HostState>,
    id: String,
) -> Result<Option<TauriUiModuleDto>, Failure> {
    Ok(module_web_target_inner(&state, &id))
}

#[tauri::command]
pub async fn permissions_pending(
    state: State<'_, HostState>,
) -> Result<Vec<ride_kernel::PendingApprovalRequest>, Failure> {
    state
        .peer()?
        .permissions_pending()
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn permission_resolve(
    state: State<'_, HostState>,
    request_id: String,
    decision: ride_kernel::RuntimeApprovalDecision,
) -> Result<bool, Failure> {
    state
        .peer()?
        .resolve_permission(&request_id, decision)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn permission_set_grant(
    state: State<'_, HostState>,
    package_id: String,
    permission: String,
    decision: ride_kernel::PermissionDecision,
) -> Result<ModuleReport, Failure> {
    state
        .peer()?
        .set_permission_grant(&package_id, &permission, decision)
        .await
        .map_err(Failure::from)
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
    async fn gather_tauri_ui_modules_never_falls_back_to_stale_disk_modules() {
        let home =
            std::env::temp_dir().join(format!("ride-tauri-collect-ui-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let paths = ride_kernel::RidePaths::new(&home);
        // Plant an unmanaged UI folder under <home>/modules to confirm gather_tauri_ui_modules ignores it.
        let disk_ui = home.join("modules/stale-mod--000000000000/code/ui");
        std::fs::create_dir_all(&disk_ui).unwrap();
        std::fs::write(disk_ui.join("entry.js"), "export function mount() {}").unwrap();

        let peer = ride_kernel::KernelRuntime::start(
            ride_kernel::KernelConfig::peer("http://127.0.0.1:1").with_paths(paths),
        )
        .await
        .unwrap();
        assert!(
            gather_tauri_ui_modules(&peer, &peer.current_modules())
                .await
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
