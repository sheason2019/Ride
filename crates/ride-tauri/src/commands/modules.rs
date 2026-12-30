use ride_kernel::auth::{PeerCredential, stored_token};
use ride_kernel::module::{
    BatchInstallReport, CandidateCatalogSnapshot, CandidateSourceView, ModuleReport, ModuleView,
    RemoteModulePreview,
};
use ride_kernel::{
    ClusterResourceSnapshot, KernelRuntime, ModuleRpcExt, ModuleSyncState, NodeResourceSnapshot,
    NodeRole, ZenohRpc,
};
use serde_json::{Value, json};
use tauri::State;
use tauri::ipc::Channel;

use crate::error::Failure;
use crate::ext_host::{TauriUiModuleDto, gather_tauri_ui_modules, resolve_tauri_web_module};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HOST_TAURI_LICENSES: &[u8] = include_bytes!("../../license.json");
const ABOUT_VERSION_TIMEOUT: Duration = Duration::from_secs(2);
const RESOURCE_PUSH_INTERVAL: Duration = Duration::from_millis(500);
const RESOURCE_QUERY_TIMEOUT: Duration = Duration::from_secs(3);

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

pub async fn about_info_inner(state: &HostState) -> ride_kernel::AboutReport {
    let Some(peer) = state.optional_peer() else {
        return ride_kernel::about::build_about_report(
            ride_kernel::BUILD_INFO,
            None,
            (
                "host/tauri",
                ride_kernel::BUILD_INFO.version,
                HOST_TAURI_LICENSES,
            ),
            &[],
            Vec::new(),
        );
    };

    let mut warnings = Vec::new();
    let is_remote = match state.active_central_key() {
        Ok(k) => !k.is_empty(),
        Err(err) => {
            eprintln!(
                "tauri: failed to read active central prefs: {}",
                err.message
            );
            warnings.push(ride_kernel::AboutGatherWarning {
                source: "centrals.json".to_string(),
                message: err.message,
            });
            false
        }
    };
    let version_fut = async {
        if !peer.connection_ready() {
            return Ok(None);
        }
        let ch = peer.module_channel().map_err(|err| err.to_string())?;
        let ver = tokio::time::timeout(ABOUT_VERSION_TIMEOUT, ch.version())
            .await
            .map_err(|_| "central version query timed out".to_string())?
            .map_err(|err| err.to_string())?;
        Ok::<Option<serde_json::Value>, String>(Some(ver))
    };
    let licenses_fut = async {
        if !peer.connection_ready() {
            return Ok(Vec::new());
        }
        let ch = peer.module_channel().map_err(|err| err.to_string())?;
        tokio::time::timeout(ABOUT_VERSION_TIMEOUT, ch.licenses())
            .await
            .map_err(|_| "central license query timed out".to_string())?
            .map_err(|err| err.to_string())
    };
    let (central_ver_res, licenses_res) = tokio::join!(version_fut, licenses_fut);

    let central_ver = match central_ver_res {
        Ok(ver) => ver,
        Err(msg) => {
            eprintln!("tauri: central version query failed: {msg}");
            warnings.push(ride_kernel::AboutGatherWarning {
                source: "central".to_string(),
                message: msg,
            });
            None
        }
    };

    let central = central_ver.map(|ver| ride_kernel::CentralAboutInfo {
        url: peer.url().to_string(),
        is_remote,
        version: ver["version"].as_str().map(str::to_string),
        protocol: ver["protocol"].as_str().map(str::to_string),
        git_sha: ver["git_sha"].as_str().map(str::to_string),
        build_time: ver["build_time"].as_str().map(str::to_string),
    });

    let module_licenses = match licenses_res {
        Ok(items) => items,
        Err(err) => {
            eprintln!("tauri: module license query failed: {err}");
            warnings.push(ride_kernel::AboutGatherWarning {
                source: "central".to_string(),
                message: err,
            });
            Vec::new()
        }
    };

    ride_kernel::about::build_about_report(
        ride_kernel::BUILD_INFO,
        central,
        (
            "host/tauri",
            ride_kernel::BUILD_INFO.version,
            HOST_TAURI_LICENSES,
        ),
        &module_licenses,
        warnings,
    )
}

#[tauri::command]
pub async fn about_info(state: State<'_, HostState>) -> Result<ride_kernel::AboutReport, Failure> {
    Ok(about_info_inner(&state).await)
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

async fn collect_local_peer_stats(peer: Option<KernelRuntime>) -> NodeResourceSnapshot {
    let Some(peer) = peer else {
        return NodeResourceSnapshot {
            role: NodeRole::Peer,
            captured_at_ms: unix_now_ms(),
            process: Some(ride_kernel::sample_self_process_stats()),
            modules: Vec::new(),
        };
    };
    tokio::task::spawn_blocking(move || peer.local_resource_stats())
        .await
        .unwrap_or_else(|_| NodeResourceSnapshot {
            role: NodeRole::Peer,
            captured_at_ms: unix_now_ms(),
            process: Some(ride_kernel::sample_self_process_stats()),
            modules: Vec::new(),
        })
}

async fn fetch_central_via_rpc(rpc: &ZenohRpc) -> (Option<NodeResourceSnapshot>, Option<String>) {
    match tokio::time::timeout(RESOURCE_QUERY_TIMEOUT, rpc.resource_stats()).await {
        Ok(Ok(snap)) => (Some(snap), None),
        Ok(Err(err)) => (None, Some(err.reason())),
        Err(_) => (
            None,
            Some("timed out waiting for central resource stats".to_string()),
        ),
    }
}

fn build_target_rpc(paths: &ride_kernel::RidePaths, target_url: &str) -> Result<ZenohRpc, String> {
    let cred = if let Some(tok) = stored_token(paths.root(), target_url) {
        PeerCredential::Token(Arc::from(tok))
    } else {
        PeerCredential::key(paths).map_err(|err| err.to_string())?
    };
    Ok(ZenohRpc::new(target_url.to_string(), cred))
}

pub(crate) async fn collect_resource_stats_for_target(
    state: &HostState,
    target_url: Option<&str>,
    cached_rpc: &mut Option<(String, ZenohRpc)>,
) -> ClusterResourceSnapshot {
    let peer = state.optional_peer();
    let trimmed = target_url.map(str::trim).filter(|s| !s.is_empty());

    // Local machine mode (default): always includes this device's Peer runtime
    // plus local Central (via active peer when connected locally, or cached local ZenohRpc).
    let Some(raw_remote) = trimmed else {
        let peer_is_local = peer
            .as_ref()
            .is_some_and(|p| ride_kernel::locator_is_loopback(p.url()));
        if peer_is_local && let Some(p) = peer {
            return p.collect_resource_stats().await;
        }
        let local = collect_local_peer_stats(peer).await;
        let running_local = KernelRuntime::running_central_url(state.paths());
        let central_url = running_local
            .clone()
            .unwrap_or_else(|| ride_kernel::local_locator(ride_kernel::DEFAULT_PORT));
        let (central, central_error) = if let Some(url) = running_local {
            let mut rpc_err = None;
            if cached_rpc.as_ref().is_none_or(|(u, _)| u != &url) {
                match build_target_rpc(state.paths(), &url) {
                    Ok(rpc) => *cached_rpc = Some((url.clone(), rpc)),
                    Err(err) => {
                        *cached_rpc = None;
                        rpc_err = Some(err);
                    }
                }
            }
            if let Some(err) = rpc_err {
                (None, Some(err))
            } else if let Some((_, rpc)) = cached_rpc.as_ref() {
                fetch_central_via_rpc(rpc).await
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        return ClusterResourceSnapshot {
            is_remote: false,
            central_url,
            captured_at_ms: unix_now_ms(),
            central,
            central_error,
            local,
        };
    };

    let normalized = match ride_kernel::normalize_locator(raw_remote) {
        Ok(u) => u,
        Err(err) => {
            return ClusterResourceSnapshot {
                is_remote: true,
                central_url: raw_remote.to_string(),
                captured_at_ms: unix_now_ms(),
                central: None,
                central_error: Some(err),
                local: NodeResourceSnapshot {
                    role: NodeRole::Peer,
                    captured_at_ms: unix_now_ms(),
                    process: None,
                    modules: Vec::new(),
                },
            };
        }
    };

    let matches_active_peer = peer.as_ref().is_some_and(|p| p.url() == normalized);
    if matches_active_peer && let Some(p) = peer {
        return p.collect_resource_stats().await;
    }

    let is_remote = !ride_kernel::locator_is_loopback(&normalized);
    let (central, central_error) = {
        if cached_rpc.as_ref().is_none_or(|(u, _)| u != &normalized) {
            match build_target_rpc(state.paths(), &normalized) {
                Ok(rpc) => *cached_rpc = Some((normalized.clone(), rpc)),
                Err(err) => {
                    return ClusterResourceSnapshot {
                        is_remote,
                        central_url: normalized,
                        captured_at_ms: unix_now_ms(),
                        central: None,
                        central_error: Some(err),
                        local: NodeResourceSnapshot {
                            role: NodeRole::Peer,
                            captured_at_ms: unix_now_ms(),
                            process: None,
                            modules: Vec::new(),
                        },
                    };
                }
            }
        }
        match cached_rpc.as_ref() {
            Some((_, rpc)) => fetch_central_via_rpc(rpc).await,
            None => (None, Some("failed to initialize target rpc".to_string())),
        }
    };
    let local = if !is_remote {
        collect_local_peer_stats(peer).await
    } else {
        NodeResourceSnapshot {
            role: NodeRole::Peer,
            captured_at_ms: unix_now_ms(),
            process: None,
            modules: Vec::new(),
        }
    };
    ClusterResourceSnapshot {
        is_remote,
        central_url: normalized,
        captured_at_ms: unix_now_ms(),
        central,
        central_error,
        local,
    }
}

#[tauri::command]
pub async fn subscribe_resource_stats(
    app: tauri::AppHandle,
    state: State<'_, HostState>,
    target_url: Option<String>,
    on_event: Channel<ClusterResourceSnapshot>,
) -> Result<u64, Failure> {
    let host_state = state.inner().clone();
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    let stream_id = host_state.set_resource_stream(stop_tx);
    tauri::async_runtime::spawn(async move {
        let mut cached_rpc: Option<(String, ZenohRpc)> = None;
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + RESOURCE_PUSH_INTERVAL,
            RESOURCE_PUSH_INTERVAL,
        );
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if *stop_rx.borrow() {
                break;
            }
            let mut snapshot = tokio::select! {
                _ = stop_rx.changed() => break,
                snap = collect_resource_stats_for_target(&host_state, target_url.as_deref(), &mut cached_rpc) => snap,
            };
            if !snapshot.is_remote {
                let shell = tokio::select! {
                    _ = stop_rx.changed() => break,
                    s = crate::shell_stats::collect_webview_shell_stats(&app) => s,
                };
                let proc_stats = snapshot
                    .local
                    .process
                    .get_or_insert_with(ride_kernel::sample_self_process_stats);
                proc_stats.shell_memory_bytes = shell.memory_bytes;
                proc_stats.shell_cpu_time_us = shell.cpu_time_us;
                proc_stats.shell_process_count = shell.process_count;
            }
            if *stop_rx.borrow() || on_event.send(snapshot).is_err() {
                break;
            }
            tokio::select! {
                _ = stop_rx.changed() => break,
                _ = tick.tick() => {}
            }
        }
    });
    Ok(stream_id)
}

#[tauri::command]
pub fn unsubscribe_resource_stats(
    state: State<'_, HostState>,
    stream_id: Option<u64>,
) -> Result<(), Failure> {
    state.stop_resource_stream(stream_id);
    Ok(())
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

#[tauri::command]
pub async fn permission_ensure(
    state: State<'_, HostState>,
    package_id: String,
    permission: String,
    mode: Option<ride_kernel::EnsureMode>,
    detail: Option<String>,
    guide: Option<bool>,
) -> Result<ride_kernel::PermissionEnsureResponse, Failure> {
    state
        .peer()?
        .ensure_permission(
            &package_id,
            ride_kernel::PermissionEnsureRequest {
                permission,
                mode: mode.unwrap_or_default(),
                detail,
                guide: guide.unwrap_or(false),
            },
        )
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn about_info_aggregates_host_and_installed_module_license_files() {
        let tmp =
            std::env::temp_dir().join(format!("ride-tauri-about-test-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::remove_dir_all(&tmp);
        let paths = ride_kernel::RidePaths::new(&tmp);

        let src_with_lic = tmp.join("src-with-lic");
        std::fs::create_dir_all(&src_with_lic).unwrap();
        std::fs::write(src_with_lic.join("stub.wasm"), b"\0asm\x01\0\0\0").unwrap();
        std::fs::write(
            src_with_lic.join("module.json"),
            serde_json::json!({
                "id": "local/demo-license-mod",
                "version": "0.2.0",
                "protocol": ride_kernel::PROTOCOL_VERSION,
                "wasm": "stub.wasm"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            src_with_lic.join("license.json"),
            br#"{"license":"BSD-3-Clause","dependencies":[{"name":"demo-static-dep","version":"9.9.9","license":"ISC","ecosystem":"npm","repository":"https://example.com/demo"}]}"#,
        )
        .unwrap();
        ride_kernel::module::seed_module_from_dir(&paths, &src_with_lic).unwrap();

        let src_no_lic = tmp.join("src-no-lic");
        std::fs::create_dir_all(&src_no_lic).unwrap();
        std::fs::write(src_no_lic.join("stub.wasm"), b"\0asm\x01\0\0\0").unwrap();
        std::fs::write(
            src_no_lic.join("module.json"),
            serde_json::json!({
                "id": "local/scratch-mod",
                "version": "0.1.0",
                "protocol": ride_kernel::PROTOCOL_VERSION,
                "wasm": "stub.wasm"
            })
            .to_string(),
        )
        .unwrap();
        ride_kernel::module::seed_module_from_dir(&paths, &src_no_lic).unwrap();

        let central = ride_kernel::KernelRuntime::start(
            ride_kernel::KernelConfig::central(&tmp).with_bind("127.0.0.1:0".parse().unwrap()),
        )
        .await
        .expect("central starts");
        let peer = ride_kernel::KernelRuntime::start(
            ride_kernel::KernelConfig::peer(central.url()).with_paths(paths.clone()),
        )
        .await
        .expect("peer starts");
        for _ in 0..100 {
            if peer.connection_ready() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(peer.connection_ready(), "peer did not connect to central");

        let state = HostState::new(paths);
        state.replace_peer(peer);

        let report = about_info_inner(&state).await;
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.sources.iter().any(|s| s.id == "host/tauri"));
        assert!(report.sources.iter().any(|s| {
            s.id == "local/demo-license-mod"
                && s.license.as_deref() == Some("BSD-3-Clause")
                && s.dependency_count == 1
        }));
        assert!(!report.sources.iter().any(|s| s.id == "local/scratch-mod"));
        let isc = report
            .license_groups
            .iter()
            .find(|g| g.license == "ISC")
            .expect("ISC group");
        assert!(
            isc.dependencies
                .iter()
                .any(|d| d.name == "demo-static-dep" && d.used_by == ["local/demo-license-mod"])
        );
        assert!(report.license_texts.contains_key("BSD-3-Clause"));
        assert!(report.license_texts.contains_key("ISC"));

        state.shutdown_peer();
        central.shutdown();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn collect_resource_stats_for_target_handles_local_and_invalid_remote() {
        let tmp = std::env::temp_dir().join(format!(
            "ride-tauri-resource-target-test-{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let state = HostState::new(ride_kernel::RidePaths::new(&tmp));
        let mut cached = None;

        let local_snap = collect_resource_stats_for_target(&state, None, &mut cached).await;
        assert!(!local_snap.is_remote);
        assert!(local_snap.local.modules.is_empty());

        let bad_snap =
            collect_resource_stats_for_target(&state, Some("ftp://bad-scheme"), &mut cached).await;
        assert!(bad_snap.is_remote);
        assert!(bad_snap.central.is_none());
        assert!(bad_snap.central_error.is_some());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn collect_resource_stats_local_surfaces_build_target_rpc_error() {
        let tmp = std::env::temp_dir().join(format!(
            "ride-tauri-resource-rpc-err-test-{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let paths = ride_kernel::RidePaths::new(&tmp);

        // Simulate a running local Central via central.lock + central.holder.json.
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(paths.central_lock())
            .unwrap();
        lock_file
            .try_lock()
            .expect("acquire exclusive central lock");
        std::fs::write(
            paths.central_holder(),
            r#"{"pid":1,"url":"http://127.0.0.1:17433"}"#,
        )
        .unwrap();
        // Force PeerCredential::key(&paths) to fail deterministically across OSes.
        std::fs::create_dir_all(paths.auth_secret()).unwrap();

        let state = HostState::new(paths);
        let mut cached = None;
        let snap = collect_resource_stats_for_target(&state, None, &mut cached).await;
        assert!(!snap.is_remote);
        assert!(snap.central.is_none());
        assert!(
            snap.central_error.is_some(),
            "local build_target_rpc failure must surface as central_error"
        );
        assert!(cached.is_none());

        drop(lock_file);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
