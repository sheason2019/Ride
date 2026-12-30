//! Layer 1 central/module background job execution and live TTY event loop.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::stream::StreamExt;
use ratatui::layout::Rect;
use ride_kernel::module::{ModuleReport, ModuleView};
use ride_kernel::{KernelConfig, KernelRuntime, ModuleRpcExt, login, probe};

use crate::runtime::{HostServices, SandboxLimits, TuiRouteRegistry, create_tui_extension};
use crate::screens::{CentralAction, CentralProbeStatus, SurfaceTheme};
use crate::terminal::{HostInput, PasteBurst, ShutdownSignal, TerminalSession, crossterm_inputs};

use super::TuiAppHost;

pub(crate) enum CentralJobResult {
    ModulesListed(Result<Vec<ModuleView>, String>),
    ResourceStatsLoaded(ride_kernel::ClusterResourceSnapshot),
    RemoteInspected {
        spec: String,
        preview: ride_kernel::module::RemoteModulePreview,
    },
    ModuleReport(Result<ModuleReport, String>),
    ModuleRemoved(Result<String, String>),
    CentralProbed {
        url: String,
        status: CentralProbeStatus,
    },
    Connected {
        url: String,
        is_local: bool,
        result: Result<Option<(KernelRuntime, Arc<TuiRouteRegistry>)>, String>,
        need_secret: bool,
    },
    PermissionResolved(
        Result<
            (),
            (
                String,
                ride_kernel::PendingApprovalRequest,
                Option<Vec<ride_kernel::PendingApprovalRequest>>,
            ),
        >,
    ),
}

pub(crate) type CentralJob = BoxFuture<'static, CentralJobResult>;

const RESOURCE_POLL_INTERVAL: Duration = Duration::from_secs(2);

impl TuiAppHost {
    pub(crate) fn enqueue_refresh_modules(&self) {
        let peer = self.peer.clone();
        self.jobs.push(Box::pin(async move {
            let res = match peer.module_channel() {
                Ok(ch) => ch.list().await,
                Err(e) => Err(e),
            };
            CentralJobResult::ModulesListed(res.map_err(|e| e.to_string()))
        }));
    }

    pub(crate) fn enqueue_refresh_resource_stats(&mut self) {
        if self.stats_refresh_in_flight {
            return;
        }
        self.stats_refresh_in_flight = true;
        self.last_stats_refresh = Some(Instant::now());
        let peer = self.peer.clone();
        self.jobs.push(Box::pin(async move {
            CentralJobResult::ResourceStatsLoaded(peer.collect_resource_stats().await)
        }));
    }

    pub(crate) fn maybe_poll_resource_stats(&mut self) {
        if !self.is_layer1_active()
            || !matches!(
                self.central_screen.sub_view(),
                crate::screens::CentralSubView::Detail | crate::screens::CentralSubView::Module
            )
            || !self.central_screen.detail_matches_active()
            || !self.peer.connection_ready()
            || self.stats_refresh_in_flight
        {
            return;
        }
        let due = self
            .last_stats_refresh
            .is_none_or(|prev| prev.elapsed() >= RESOURCE_POLL_INTERVAL);
        if due {
            self.enqueue_refresh_resource_stats();
        }
    }

    pub(crate) fn enqueue_probe_centrals(&self) {
        for url in self.central_screen.probe_targets() {
            let paths = self.paths.clone();
            self.jobs.push(Box::pin(probe_central_job(paths, url)));
        }
    }

    pub(crate) fn apply_central_action(&mut self, action: CentralAction) -> bool {
        match action {
            CentralAction::None => false,
            CentralAction::EnterWorkspace => {
                if self.peer.connection_ready() && self.router.has_modules() {
                    self.enter_workspace();
                }
                false
            }
            CentralAction::Quit => true,
            CentralAction::RefreshResourceStats => {
                self.enqueue_refresh_resource_stats();
                false
            }
            CentralAction::SelectCentral { url, is_local } => {
                let already_here = (is_local && self.active_is_local)
                    || (!is_local && !self.active_is_local && self.peer.url() == url);
                if already_here {
                    if self.peer.connection_ready() {
                        self.enqueue_refresh_modules();
                        self.enqueue_refresh_resource_stats();
                    }
                    return false;
                }
                let paths = self.paths.clone();
                let target = if is_local {
                    KernelRuntime::running_central_url(&paths).unwrap_or(url)
                } else {
                    url
                };
                self.central_screen
                    .begin_busy(format!("正在连接 {target}…"));
                self.jobs.push(Box::pin(connect_central_job(
                    paths, target, None, is_local, false,
                )));
                false
            }
            CentralAction::AddCentral { url, secret } => {
                let _ = ride_kernel::auth::remember_central(self.paths.root(), &url, None);
                self.central_screen
                    .set_saved_centrals(ride_kernel::auth::list_centrals(self.paths.root()));
                let paths = self.paths.clone();
                self.jobs.push(Box::pin(connect_central_job(
                    paths, url, secret, false, true,
                )));
                false
            }
            CentralAction::ForgetCentral(url) => {
                let _ = ride_kernel::auth::forget_central(self.paths.root(), &url);
                self.central_screen
                    .set_saved_centrals(ride_kernel::auth::list_centrals(self.paths.root()));
                if !self.active_is_local && self.peer.url() == url {
                    let paths = self.paths.clone();
                    let local_url = KernelRuntime::running_central_url(&paths)
                        .unwrap_or_else(|| ride_kernel::local_locator(ride_kernel::DEFAULT_PORT));
                    self.jobs.push(Box::pin(connect_central_job(
                        paths, local_url, None, true, false,
                    )));
                }
                false
            }
            CentralAction::Connect { url, secret } => {
                let paths = self.paths.clone();
                let is_local = self.active_is_local && url == self.peer.url();
                let remember = !is_local;
                self.jobs.push(Box::pin(connect_central_job(
                    paths, url, secret, is_local, remember,
                )));
                false
            }
            CentralAction::ProbeCentrals(urls) => {
                for url in urls {
                    let paths = self.paths.clone();
                    self.jobs.push(Box::pin(probe_central_job(paths, url)));
                }
                false
            }
            action => self.enqueue_module_action(action),
        }
    }

    fn enqueue_module_action(&mut self, action: CentralAction) -> bool {
        let peer = self.peer.clone();
        match action {
            CentralAction::Install(spec) => {
                self.jobs
                    .push(Box::pin(install_module_job(peer, spec.trim().to_string())));
            }
            CentralAction::InstallApproved { spec, approve } => {
                self.jobs.push(Box::pin(async move {
                    let res = peer.modules_install_url(&spec, &approve).await;
                    CentralJobResult::ModuleReport(res.map_err(|e| e.to_string()))
                }));
            }
            CentralAction::Enable { module, approve } => {
                self.jobs.push(Box::pin(async move {
                    let res = peer.modules_set_enabled(&module, true, &approve).await;
                    CentralJobResult::ModuleReport(res.map_err(|e| e.to_string()))
                }));
            }
            CentralAction::Disable(module) => {
                self.jobs.push(Box::pin(async move {
                    let res = peer.modules_set_enabled(&module, false, &[]).await;
                    CentralJobResult::ModuleReport(res.map_err(|e| e.to_string()))
                }));
            }
            CentralAction::UpgradeModule { module, source_ref } => {
                self.jobs.push(Box::pin(upgrade_single_module_job(
                    peer, module, source_ref,
                )));
            }
            CentralAction::Rollback(module) => {
                self.jobs.push(Box::pin(async move {
                    let res = peer.modules_rollback(&module).await;
                    CentralJobResult::ModuleReport(res.map_err(|e| e.to_string()))
                }));
            }
            CentralAction::Remove { module, purge } => {
                self.jobs.push(Box::pin(async move {
                    let res = peer
                        .modules_remove(&module, purge)
                        .await
                        .map(|_| module)
                        .map_err(|e| e.to_string());
                    CentralJobResult::ModuleRemoved(res)
                }));
            }
            CentralAction::SetPermissionGrant {
                module,
                permission,
                decision,
            } => {
                self.jobs.push(Box::pin(async move {
                    let res = peer
                        .set_permission_grant(&module, &permission, decision)
                        .await;
                    CentralJobResult::ModuleReport(res.map_err(|e| e.to_string()))
                }));
            }
            _ => {}
        }
        false
    }

    pub(crate) fn handle_job_result(&mut self, job: CentralJobResult) {
        match job {
            CentralJobResult::ModulesListed(Ok(list)) => {
                self.central_screen.set_modules(list);
                self.central_screen.finish_ok("已刷新模块列表");
            }
            CentralJobResult::ResourceStatsLoaded(snapshot) => {
                self.stats_refresh_in_flight = false;
                self.last_stats_refresh = Some(Instant::now());
                if snapshot.central_url == self.peer.url() {
                    self.central_screen.set_resource_stats(snapshot);
                }
            }
            CentralJobResult::RemoteInspected { spec, preview } => {
                self.central_screen.apply_remote_preview(spec, preview);
            }
            CentralJobResult::ModuleReport(Ok(report)) => {
                self.central_screen.apply_report(report);
                self.enqueue_refresh_modules();
            }
            CentralJobResult::ModuleRemoved(Ok(name)) => {
                self.central_screen.finish_ok(format!("已卸载 {name}"));
                self.enqueue_refresh_modules();
            }
            CentralJobResult::ModulesListed(Err(e))
            | CentralJobResult::ModuleRemoved(Err(e))
            | CentralJobResult::ModuleReport(Err(e)) => {
                self.central_screen.finish_err(e);
            }
            CentralJobResult::CentralProbed { url, status } => {
                self.central_screen.set_probe_status(&url, status);
            }
            CentralJobResult::Connected {
                url,
                is_local,
                result: Ok(Some((new_peer, new_registry))),
                ..
            } => {
                self.active_is_local = is_local;
                self.replace_peer(new_peer, new_registry);
                self.central_screen
                    .set_saved_centrals(ride_kernel::auth::list_centrals(self.paths.root()));
                self.central_screen
                    .set_probe_status(&url, CentralProbeStatus::Online);
                self.central_screen.finish_ok(format!("已连接到 {url}"));
                self.enqueue_refresh_modules();
                self.enqueue_refresh_resource_stats();
            }
            CentralJobResult::Connected {
                url,
                is_local: _,
                result: Ok(None),
                need_secret: true,
            } => {
                self.central_screen.prompt_secret(url, None);
            }
            CentralJobResult::Connected {
                is_local: _,
                result: Ok(None),
                need_secret: false,
                ..
            } => {
                self.peer.reconnect();
                self.central_screen.finish_ok("正在重连…");
            }
            CentralJobResult::Connected {
                url,
                is_local: _,
                result: Err(err),
                need_secret,
            } => {
                if need_secret {
                    self.central_screen.prompt_secret(url, Some(err));
                } else {
                    self.central_screen.finish_err(err);
                }
            }
            CentralJobResult::PermissionResolved(Ok(())) => {}
            CentralJobResult::PermissionResolved(Err((err, req, refreshed))) => {
                self.toast.push(
                    crate::types::LogLevel::Error,
                    format!("权限审批提交失败：{err}"),
                    Instant::now(),
                );
                if let Some(list) = refreshed {
                    self.pending_permissions = list;
                } else if !self
                    .pending_permissions
                    .iter()
                    .any(|r| r.request_id == req.request_id)
                {
                    self.pending_permissions.insert(0, req);
                }
            }
        }
    }

    fn replace_peer(&mut self, new_peer: KernelRuntime, new_registry: Arc<TuiRouteRegistry>) {
        self.peer.shutdown();
        self.peer = new_peer.clone();
        self.conn_rx = new_peer.connection_state();
        self.sync_rx = new_peer.sync_state();
        self.modules_rx = new_peer.modules();
        self.routes_rx = new_registry.watch();
        self.module_views_rx = new_peer.module_channel().expect("peer").watch();
        self.pending_permissions_rx = new_peer.permission_channel().expect("peer").watch_pending();
        self.pending_permissions = self.pending_permissions_rx.borrow().clone();
        self.modules_updated_rx = new_peer.modules_updated();
        self.surface_retained_sync_warning(new_peer.last_sync_warning());
        self.stats_refresh_in_flight = false;
        self.last_stats_refresh = None;
        self.central_screen.clear_resource_stats();
        self.services = Arc::new(HostServices::new(Arc::clone(&self.services.clipboard)));
        new_registry.set_call_timeout(self.limits.call_timeout);
        new_registry.attach_services(Arc::clone(&self.services));
        self.registry = new_registry;
        self.router.clear_all_tabs();
        self.sync_tui_routes();
    }
}

pub(crate) async fn install_module_job(peer: KernelRuntime, spec: String) -> CentralJobResult {
    let local_path = std::path::Path::new(&spec);
    if local_path.exists() {
        let res = match ride_kernel::module::prepare_local_install(
            local_path,
            ride_kernel::locator_is_loopback(peer.url()),
            true,
        ) {
            Ok(ride_kernel::module::LocalModulePayload::Path(abs)) => {
                peer.modules_install_path(&abs.to_string_lossy(), &[]).await
            }
            Ok(ride_kernel::module::LocalModulePayload::Archive(bytes)) => {
                peer.modules_install(bytes, &[]).await
            }
            Err(err) => Err(ride_kernel::KernelError::Transport(err)),
        };
        return CentralJobResult::ModuleReport(res.map_err(|e| e.to_string()));
    }
    if ride_kernel::module::is_oci_spec(&spec) {
        let inspected = match peer.module_channel() {
            Ok(ch) => ch.inspect_remote(&spec).await,
            Err(err) => Err(err),
        };
        return match inspected {
            Ok(preview) if !preview.permissions.is_empty() => {
                CentralJobResult::RemoteInspected { spec, preview }
            }
            Ok(_) => {
                let res = peer.modules_install_url(&spec, &[]).await;
                CentralJobResult::ModuleReport(res.map_err(|e| e.to_string()))
            }
            Err(err) => CentralJobResult::ModuleReport(Err(err.to_string())),
        };
    }
    CentralJobResult::ModuleReport(Err(format!("找不到本地 OCI 文件或有效 OCI 引用：{spec}")))
}

fn resolve_upgrade_from_catalog(
    module_id: &str,
    refresh_err: Option<String>,
    snapshot: Result<ride_kernel::module::CandidateCatalogSnapshot, String>,
) -> Result<Option<String>, String> {
    match snapshot {
        Ok(snap) => {
            if let Some(entry) = snap.modules.into_iter().find(|m| m.entry.id == module_id) {
                return Ok(Some(entry.entry.reference));
            }
            match refresh_err {
                Some(err) => Err(err),
                None => Ok(None),
            }
        }
        Err(list_err) => Err(refresh_err.unwrap_or(list_err)),
    }
}

async fn upgrade_single_module_job(
    peer: KernelRuntime,
    module_id: String,
    source_ref: Option<String>,
) -> CentralJobResult {
    if let Some(spec) = source_ref {
        return install_module_job(peer, spec).await;
    }
    let catalog_res = match peer.module_channel() {
        Ok(ch) => {
            let (snapshot, refresh_err) = match ch.candidate_refresh(None).await {
                Ok(snap) => (Ok(snap), None),
                Err(err) => (
                    ch.candidate_list().await.map_err(|e| e.to_string()),
                    Some(err.to_string()),
                ),
            };
            resolve_upgrade_from_catalog(&module_id, refresh_err, snapshot)
        }
        Err(err) => Err(err.to_string()),
    };
    match catalog_res {
        Ok(Some(reference)) => install_module_job(peer, reference).await,
        _ if ride_kernel::module::is_oci_spec(&module_id) => {
            install_module_job(peer, module_id).await
        }
        Err(err) => {
            CentralJobResult::ModuleReport(Err(format!("检查 {module_id} 远端更新失败：{err}")))
        }
        Ok(None) => CentralJobResult::ModuleReport(Err(format!(
            "{module_id} 为本地归档安装且无远端 OCI 来源，请通过安装模块导入新包"
        ))),
    }
}

async fn probe_central_job(paths: ride_kernel::RidePaths, url: String) -> CentralJobResult {
    let status = match probe(&url, None).await {
        Ok(_) => CentralProbeStatus::Online,
        Err(err) if err.is_unauthorized() => {
            if let Some(tok) = ride_kernel::auth::stored_token(paths.root(), &url)
                && probe(&url, Some(&tok)).await.is_ok()
            {
                CentralProbeStatus::Online
            } else {
                CentralProbeStatus::AuthRequired
            }
        }
        Err(_) => CentralProbeStatus::Offline,
    };
    CentralJobResult::CentralProbed { url, status }
}

async fn connect_runtime(
    base_config: KernelConfig,
    url: String,
    is_local: bool,
) -> CentralJobResult {
    let (registry, ext) = create_tui_extension();
    match KernelRuntime::start(
        base_config
            .with_extensions(vec![ext])
            .with_shell_name("ratatui"),
    )
    .await
    {
        Ok(peer) => {
            let _ = peer.sync_modules().await;
            CentralJobResult::Connected {
                url,
                is_local,
                result: Ok(Some((peer, registry))),
                need_secret: false,
            }
        }
        Err(err) => CentralJobResult::Connected {
            url,
            is_local,
            result: Err(err.to_string()),
            need_secret: false,
        },
    }
}

async fn connect_central_job(
    paths: ride_kernel::RidePaths,
    url: String,
    secret: Option<String>,
    is_local: bool,
    remember_on_success: bool,
) -> CentralJobResult {
    let secret = secret.or_else(|| std::env::var("RIDE_SECRET").ok().filter(|s| !s.is_empty()));
    if let Some(sec) = secret {
        return match login(&url, &sec).await {
            Ok(token) => {
                let _ = ride_kernel::auth::remember_token(paths.root(), &url, &token);
                let _ = ride_kernel::auth::set_current_central(paths.root(), &url);
                let connect_id = ride_kernel::auth::peer_connect_id(paths.root());
                let cfg = KernelConfig::peer(url.clone())
                    .with_paths(paths)
                    .with_connect_id(connect_id)
                    .with_token(token);
                connect_runtime(cfg, url, is_local).await
            }
            Err(err) => CentralJobResult::Connected {
                url,
                is_local,
                result: Err(err.to_string()),
                need_secret: true,
            },
        };
    }

    match probe(&url, None).await {
        Err(err) if err.is_unauthorized() => {
            if let Some(tok) = ride_kernel::auth::stored_token(paths.root(), &url)
                && probe(&url, Some(&tok)).await.is_ok()
            {
                let _ = ride_kernel::auth::set_current_central(paths.root(), &url);
                let connect_id = ride_kernel::auth::peer_connect_id(paths.root());
                let cfg = KernelConfig::peer(url.clone())
                    .with_paths(paths)
                    .with_connect_id(connect_id)
                    .with_token(tok);
                return connect_runtime(cfg, url, is_local).await;
            }
            CentralJobResult::Connected {
                url,
                is_local,
                result: Ok(None),
                need_secret: true,
            }
        }
        Ok(_) => {
            if remember_on_success {
                let _ = ride_kernel::auth::remember_central(paths.root(), &url, None);
            }
            if !is_local {
                let _ = ride_kernel::auth::set_current_central(paths.root(), &url);
            }
            let connect_id = ride_kernel::auth::peer_connect_id(paths.root());
            let cfg = KernelConfig::peer(url.clone())
                .with_paths(paths)
                .with_connect_id(connect_id);
            connect_runtime(cfg, url, is_local).await
        }
        Err(err) => CentralJobResult::Connected {
            url,
            is_local,
            result: Err(err.to_string()),
            need_secret: false,
        },
    }
}

pub async fn run_connect(
    url: Option<String>,
    token: Option<String>,
    initial_topics: &[(String, String)],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut shutdown = ShutdownSignal::new()?;
    let detected_theme = SurfaceTheme::detect();
    let mut session = TerminalSession::enter()?;

    let (registry, ext) = create_tui_extension();
    let cfg = match (url, token) {
        (Some(u), Some(t)) => KernelConfig::peer(u).with_token(t),
        (None, Some(t)) => {
            KernelConfig::peer(ride_kernel::local_locator(ride_kernel::DEFAULT_PORT)).with_token(t)
        }
        (u, None) => KernelConfig::peer_local(ride_kernel::RidePaths::default(), u),
    }
    .with_extensions(vec![ext])
    .with_shell_name("ratatui");
    let peer = KernelRuntime::start(cfg).await?;
    let mut host = TuiAppHost::new(
        peer,
        registry,
        Arc::new(crate::platform::SystemClipboard),
        SandboxLimits::default(),
    )
    .map_err(std::io::Error::other)?;
    host.set_theme(detected_theme);

    for (topic, payload_json) in initial_topics {
        host.seed_topic(topic, payload_json).await;
    }

    let mut inputs = Box::pin(crossterm_inputs());
    let mut burst = PasteBurst::default();
    let mut tick = tokio::time::interval(Duration::from_millis(50));

    loop {
        let (w, h) = crossterm::terminal::size().unwrap_or((80, 24));
        let area = Rect::new(0, 0, w, h);
        host.drain_async().await;
        host.prepare_frame(area).await;
        if host.quit_requested {
            break;
        }
        session.draw(|frame| host.draw(frame))?;

        let deadline = burst.next_deadline();
        let quit = tokio::select! {
            _ = shutdown.wait() => true,
            _ = host.wait_background() => false,
            _ = tick.tick() => false,
            _ = async {
                match deadline {
                    Some(dl) => tokio::time::sleep_until(tokio::time::Instant::from_std(dl)).await,
                    None => std::future::pending::<()>().await,
                }
            } => process_batch(&mut host, burst.flush_due(Instant::now()), area).await,
            maybe_in = inputs.next() => {
                let Some(ev) = maybe_in else { break };
                match ev {
                    HostInput::Key(key) => {
                        process_batch(&mut host, burst.push_key(key, Instant::now()), area).await
                    }
                    other => {
                        let mut batch = burst.flush_all();
                        batch.push(other);
                        process_batch(&mut host, batch, area).await
                    }
                }
            }
        };
        if quit {
            break;
        }
    }

    session.leave()?;
    host.peer.shutdown();
    drop(host);
    Ok(())
}

async fn process_batch(host: &mut TuiAppHost, batch: Vec<HostInput>, area: Rect) -> bool {
    for ev in batch {
        if host.handle_input(ev, area).await {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::resolve_upgrade_from_catalog;
    use ride_kernel::module::{
        CandidateCatalogSnapshot, CandidateInstallStatus, CandidateModuleEntry, CandidateModuleView,
    };

    fn empty_snap() -> CandidateCatalogSnapshot {
        CandidateCatalogSnapshot::default()
    }

    fn snap_with(id: &str, reference: &str) -> CandidateCatalogSnapshot {
        CandidateCatalogSnapshot {
            sources: Vec::new(),
            modules: vec![CandidateModuleView {
                entry: CandidateModuleEntry {
                    id: id.into(),
                    reference: reference.into(),
                    name: String::new(),
                    summary: String::new(),
                    version: "1.0.0".into(),
                    protocol: "0.1.2".into(),
                    shells: Default::default(),
                    category: None,
                    tags: Vec::new(),
                    permissions: Vec::new(),
                    provides_channels: Vec::new(),
                    is_meta: false,
                },
                source_reference: "ghcr.io/org/catalog".into(),
                source_name: "catalog".into(),
                status: CandidateInstallStatus::UpdateAvailable,
                installed_version: Some("0.9.0".into()),
            }],
        }
    }

    #[test]
    fn upgrade_lookup_preserves_refresh_and_list_errors_instead_of_claiming_local_archive() {
        assert_eq!(
            resolve_upgrade_from_catalog(
                "local/mod",
                Some("dns lookup failed".into()),
                Ok(empty_snap()),
            ),
            Err("dns lookup failed".into())
        );
        assert_eq!(
            resolve_upgrade_from_catalog(
                "local/mod",
                Some("401 unauthorized".into()),
                Err("cache unavailable".into()),
            ),
            Err("401 unauthorized".into())
        );
        assert_eq!(
            resolve_upgrade_from_catalog("local/mod", None, Ok(empty_snap())),
            Ok(None)
        );
        assert_eq!(
            resolve_upgrade_from_catalog(
                "local/mod",
                Some("offline".into()),
                Ok(snap_with("local/mod", "ghcr.io/org/mod:1.0.0")),
            ),
            Ok(Some("ghcr.io/org/mod:1.0.0".into()))
        );
    }
}
