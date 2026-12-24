//! Layer 1 daemon/module background job execution and live TTY event loop.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::stream::StreamExt;
use ratatui::layout::Rect;
use ride_kernel::module::{ModuleReport, ModuleView};
use ride_kernel::{KernelConfig, KernelRuntime, ModuleRpcExt, login, probe};

use crate::runtime::{HostServices, SandboxLimits, TuiRouteRegistry, create_tui_extension};
use crate::screens::{DaemonAction, DaemonProbeStatus, SurfaceTheme};
use crate::terminal::{HostInput, PasteBurst, ShutdownSignal, TerminalSession, crossterm_inputs};

use super::TuiAppHost;

pub(crate) enum DaemonJobResult {
    ModulesListed(Result<Vec<ModuleView>, String>),
    RemoteInspected {
        spec: String,
        preview: ride_kernel::module::RemoteModulePreview,
    },
    ModuleReport(Result<ModuleReport, String>),
    BatchUpgradeReport(Result<ride_kernel::module::BatchInstallReport, String>),
    ModuleRemoved(Result<String, String>),
    DaemonProbed {
        url: String,
        status: DaemonProbeStatus,
    },
    Connected {
        url: String,
        is_local: bool,
        result: Result<Option<(KernelRuntime, Arc<TuiRouteRegistry>)>, String>,
        need_secret: bool,
    },
}

pub(crate) type DaemonJob = BoxFuture<'static, DaemonJobResult>;

impl TuiAppHost {
    pub(crate) fn enqueue_refresh_modules(&self) {
        let client = self.client.clone();
        self.jobs.push(Box::pin(async move {
            let res = match client.module_channel() {
                Ok(ch) => ch.list().await,
                Err(e) => Err(e),
            };
            DaemonJobResult::ModulesListed(res.map_err(|e| e.to_string()))
        }));
    }

    pub(crate) fn enqueue_probe_daemons(&self) {
        for url in self.daemon_screen.probe_targets() {
            let paths = self.paths.clone();
            self.jobs.push(Box::pin(probe_daemon_job(paths, url)));
        }
    }

    pub(crate) fn apply_daemon_action(&mut self, action: DaemonAction) -> bool {
        match action {
            DaemonAction::None => false,
            DaemonAction::EnterWorkspace => {
                if self.client.connection_ready() && self.router.has_modules() {
                    self.enter_workspace();
                }
                false
            }
            DaemonAction::Quit => true,
            DaemonAction::SelectDaemon { url, is_local } => {
                let already_here = (is_local && self.active_is_local)
                    || (!is_local && !self.active_is_local && self.client.url() == url);
                if already_here {
                    if self.client.connection_ready() {
                        self.enqueue_refresh_modules();
                    }
                    return false;
                }
                let paths = self.paths.clone();
                let target = if is_local {
                    KernelRuntime::running_daemon_url(&paths).unwrap_or(url)
                } else {
                    url
                };
                self.daemon_screen.begin_busy(format!("正在连接 {target}…"));
                self.jobs.push(Box::pin(connect_daemon_job(
                    paths, target, None, is_local, false,
                )));
                false
            }
            DaemonAction::AddDaemon { url, secret } => {
                let _ = ride_kernel::auth::remember_daemon(self.paths.root(), &url, None);
                self.daemon_screen
                    .set_saved_daemons(ride_kernel::auth::list_daemons(self.paths.root()));
                let paths = self.paths.clone();
                self.jobs.push(Box::pin(connect_daemon_job(
                    paths, url, secret, false, true,
                )));
                false
            }
            DaemonAction::ForgetDaemon(url) => {
                let _ = ride_kernel::auth::forget_daemon(self.paths.root(), &url);
                self.daemon_screen
                    .set_saved_daemons(ride_kernel::auth::list_daemons(self.paths.root()));
                if !self.active_is_local && self.client.url() == url {
                    let paths = self.paths.clone();
                    let local_url = KernelRuntime::running_daemon_url(&paths)
                        .unwrap_or_else(|| ride_kernel::local_url(ride_kernel::DEFAULT_PORT));
                    self.jobs.push(Box::pin(connect_daemon_job(
                        paths, local_url, None, true, false,
                    )));
                }
                false
            }
            DaemonAction::RefreshModules => {
                self.enqueue_refresh_modules();
                false
            }
            DaemonAction::Connect { url, secret } => {
                let paths = self.paths.clone();
                let is_local = self.active_is_local && url == self.client.url();
                let remember = !is_local;
                self.jobs.push(Box::pin(connect_daemon_job(
                    paths, url, secret, is_local, remember,
                )));
                false
            }
            DaemonAction::ProbeDaemons(urls) => {
                for url in urls {
                    let paths = self.paths.clone();
                    self.jobs.push(Box::pin(probe_daemon_job(paths, url)));
                }
                false
            }
            action => self.enqueue_module_action(action),
        }
    }

    fn enqueue_module_action(&mut self, action: DaemonAction) -> bool {
        let client = self.client.clone();
        match action {
            DaemonAction::Install(spec) => {
                self.jobs.push(Box::pin(install_module_job(
                    client,
                    spec.trim().to_string(),
                )));
            }
            DaemonAction::InstallApproved { spec, approve } => {
                self.jobs.push(Box::pin(async move {
                    let res = client.modules_install_url(&spec, &approve).await;
                    DaemonJobResult::ModuleReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::Enable { module, approve } => {
                self.jobs.push(Box::pin(async move {
                    let res = client.modules_set_enabled(&module, true, &approve).await;
                    DaemonJobResult::ModuleReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::Disable(module) => {
                self.jobs.push(Box::pin(async move {
                    let res = client.modules_set_enabled(&module, false, &[]).await;
                    DaemonJobResult::ModuleReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::UpgradeFromCatalog => {
                self.jobs.push(Box::pin(async move {
                    let res = client.candidate_upgrade(true).await;
                    DaemonJobResult::BatchUpgradeReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::Rollback(module) => {
                self.jobs.push(Box::pin(async move {
                    let res = client.modules_rollback(&module).await;
                    DaemonJobResult::ModuleReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::Remove { module, purge } => {
                self.jobs.push(Box::pin(async move {
                    let res = client
                        .modules_remove(&module, purge)
                        .await
                        .map(|_| module)
                        .map_err(|e| e.to_string());
                    DaemonJobResult::ModuleRemoved(res)
                }));
            }
            _ => {}
        }
        false
    }

    pub(crate) fn handle_job_result(&mut self, job: DaemonJobResult) {
        match job {
            DaemonJobResult::ModulesListed(Ok(list)) => {
                self.daemon_screen.set_modules(list);
                self.daemon_screen.finish_ok("已刷新模块列表");
            }
            DaemonJobResult::RemoteInspected { spec, preview } => {
                self.daemon_screen.apply_remote_preview(spec, preview);
            }
            DaemonJobResult::ModuleReport(Ok(report)) => {
                self.daemon_screen.apply_report(report);
                self.enqueue_refresh_modules();
            }
            DaemonJobResult::BatchUpgradeReport(Ok(report)) => {
                if report.results.is_empty() {
                    self.daemon_screen.finish_ok("所有订阅模块均为最新");
                } else if report.failed > 0 {
                    self.daemon_screen.finish_err(format!(
                        "目录升级完成：{} 个成功，{} 个失败",
                        report.succeeded, report.failed
                    ));
                } else {
                    self.daemon_screen
                        .finish_ok(format!("已从目录升级 {} 个模块", report.succeeded));
                }
                if report.succeeded > 0 {
                    self.enqueue_refresh_modules();
                }
            }
            DaemonJobResult::ModuleRemoved(Ok(name)) => {
                self.daemon_screen.finish_ok(format!("已卸载 {name}"));
                self.enqueue_refresh_modules();
            }
            DaemonJobResult::ModulesListed(Err(e))
            | DaemonJobResult::ModuleRemoved(Err(e))
            | DaemonJobResult::ModuleReport(Err(e))
            | DaemonJobResult::BatchUpgradeReport(Err(e)) => {
                self.daemon_screen.finish_err(e);
            }
            DaemonJobResult::DaemonProbed { url, status } => {
                self.daemon_screen.set_probe_status(&url, status);
            }
            DaemonJobResult::Connected {
                url,
                is_local,
                result: Ok(Some((new_client, new_registry))),
                ..
            } => {
                self.active_is_local = is_local;
                self.replace_client(new_client, new_registry);
                self.daemon_screen
                    .set_saved_daemons(ride_kernel::auth::list_daemons(self.paths.root()));
                self.daemon_screen.finish_ok(format!("已连接到 {url}"));
                self.enqueue_refresh_modules();
            }
            DaemonJobResult::Connected {
                url,
                is_local: _,
                result: Ok(None),
                need_secret: true,
            } => {
                self.daemon_screen.prompt_secret(url, None);
            }
            DaemonJobResult::Connected {
                is_local: _,
                result: Ok(None),
                need_secret: false,
                ..
            } => {
                self.client.reconnect();
                self.daemon_screen.finish_ok("正在重连…");
            }
            DaemonJobResult::Connected {
                url,
                is_local: _,
                result: Err(err),
                need_secret,
            } => {
                if need_secret {
                    self.daemon_screen.prompt_secret(url, Some(err));
                } else {
                    self.daemon_screen.finish_err(err);
                }
            }
        }
    }

    fn replace_client(&mut self, new_client: KernelRuntime, new_registry: Arc<TuiRouteRegistry>) {
        self.client.shutdown();
        self.client = new_client.clone();
        self.conn_rx = new_client.connection_state();
        self.sync_rx = new_client.sync_state();
        self.modules_rx = new_client.modules();
        self.routes_rx = new_registry.watch();
        self.module_views_rx = new_client.module_channel().expect("peer").watch();
        self.modules_updated_rx = new_client.modules_updated();
        self.services = Arc::new(HostServices::new(Arc::clone(&self.services.clipboard)));
        new_registry.set_call_timeout(self.limits.call_timeout);
        new_registry.attach_services(Arc::clone(&self.services));
        self.registry = new_registry;
        self.sync_tui_routes();
    }
}

pub(crate) async fn install_module_job(client: KernelRuntime, spec: String) -> DaemonJobResult {
    let local_path = std::path::Path::new(&spec);
    if local_path.exists() {
        let res = match ride_kernel::module::prepare_local_install(
            local_path,
            ride_kernel::is_loopback(client.url()),
            true,
        ) {
            Ok(ride_kernel::module::LocalModulePayload::Path(abs)) => {
                client
                    .modules_install_path(&abs.to_string_lossy(), &[])
                    .await
            }
            Ok(ride_kernel::module::LocalModulePayload::Archive(bytes)) => {
                client.modules_install(bytes, &[]).await
            }
            Err(err) => Err(ride_kernel::KernelError::Transport(err)),
        };
        return DaemonJobResult::ModuleReport(res.map_err(|e| e.to_string()));
    }
    if ride_kernel::module::is_oci_spec(&spec) {
        let inspected = match client.module_channel() {
            Ok(ch) => ch.inspect_remote(&spec).await,
            Err(err) => Err(err),
        };
        return match inspected {
            Ok(preview) if !preview.permissions.is_empty() => {
                DaemonJobResult::RemoteInspected { spec, preview }
            }
            Ok(_) => {
                let res = client.modules_install_url(&spec, &[]).await;
                DaemonJobResult::ModuleReport(res.map_err(|e| e.to_string()))
            }
            Err(err) => DaemonJobResult::ModuleReport(Err(err.to_string())),
        };
    }
    DaemonJobResult::ModuleReport(Err(format!("找不到本地 OCI 文件或有效 OCI 引用：{spec}")))
}

async fn probe_daemon_job(paths: ride_kernel::RidePaths, url: String) -> DaemonJobResult {
    let status = match probe(&url, None).await {
        Ok(_) => DaemonProbeStatus::Online,
        Err(err) if err.is_unauthorized() => {
            if let Some(tok) = ride_kernel::auth::stored_token(paths.root(), &url)
                && probe(&url, Some(&tok)).await.is_ok()
            {
                DaemonProbeStatus::Online
            } else {
                DaemonProbeStatus::AuthRequired
            }
        }
        Err(_) => DaemonProbeStatus::Offline,
    };
    DaemonJobResult::DaemonProbed { url, status }
}

async fn connect_runtime(
    base_config: KernelConfig,
    url: String,
    is_local: bool,
) -> DaemonJobResult {
    let (registry, ext) = create_tui_extension();
    match KernelRuntime::start(base_config.with_extensions(vec![ext])).await {
        Ok(client) => {
            let _ = client.sync_modules().await;
            DaemonJobResult::Connected {
                url,
                is_local,
                result: Ok(Some((client, registry))),
                need_secret: false,
            }
        }
        Err(err) => DaemonJobResult::Connected {
            url,
            is_local,
            result: Err(err.to_string()),
            need_secret: false,
        },
    }
}

async fn connect_daemon_job(
    paths: ride_kernel::RidePaths,
    url: String,
    secret: Option<String>,
    is_local: bool,
    remember_on_success: bool,
) -> DaemonJobResult {
    let secret = secret.or_else(|| std::env::var("RIDE_SECRET").ok().filter(|s| !s.is_empty()));
    if let Some(sec) = secret {
        return match login(&url, &sec).await {
            Ok(token) => {
                let _ = ride_kernel::auth::remember_token(paths.root(), &url, &token);
                let _ = ride_kernel::auth::set_current_daemon(paths.root(), &url);
                let connect_id = ride_kernel::auth::client_connect_id(paths.root());
                let cfg = KernelConfig::peer(url.clone())
                    .with_paths(paths)
                    .with_connect_id(connect_id)
                    .with_token(token);
                connect_runtime(cfg, url, is_local).await
            }
            Err(err) => DaemonJobResult::Connected {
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
                let _ = ride_kernel::auth::set_current_daemon(paths.root(), &url);
                let connect_id = ride_kernel::auth::client_connect_id(paths.root());
                let cfg = KernelConfig::peer(url.clone())
                    .with_paths(paths)
                    .with_connect_id(connect_id)
                    .with_token(tok);
                return connect_runtime(cfg, url, is_local).await;
            }
            DaemonJobResult::Connected {
                url,
                is_local,
                result: Ok(None),
                need_secret: true,
            }
        }
        Ok(_) => {
            if remember_on_success {
                let _ = ride_kernel::auth::remember_daemon(paths.root(), &url, None);
            }
            if !is_local {
                let _ = ride_kernel::auth::set_current_daemon(paths.root(), &url);
            }
            let connect_id = ride_kernel::auth::client_connect_id(paths.root());
            let cfg = KernelConfig::peer(url.clone())
                .with_paths(paths)
                .with_connect_id(connect_id);
            connect_runtime(cfg, url, is_local).await
        }
        Err(err) => DaemonJobResult::Connected {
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
            KernelConfig::peer(ride_kernel::local_url(ride_kernel::DEFAULT_PORT)).with_token(t)
        }
        (u, None) => KernelConfig::peer_local(ride_kernel::RidePaths::default(), u),
    }
    .with_extensions(vec![ext]);
    let client = KernelRuntime::start(cfg).await?;
    let mut host = TuiAppHost::new(
        client,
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
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) =
                host.modules_updated_rx.recv() => false,
            Ok(()) = host.modules_rx.changed() => false,
            Ok(()) = host.routes_rx.changed() => false,
            Ok(()) = host.conn_rx.changed() => false,
            Ok(()) = host.module_views_rx.changed() => false,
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
    host.client.shutdown();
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
