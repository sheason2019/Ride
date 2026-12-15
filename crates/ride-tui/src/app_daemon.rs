//! Layer 1 daemon/bundle background job execution and live TTY event loop.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::stream::StreamExt;
use ratatui::layout::Rect;
use ride_kernel::bundle::{BundleReport, BundleView};
use ride_kernel::http_client::{login, probe};
use ride_kernel::{KernelConfig, KernelRuntime};
use ride_tui_sdk::types::{Size, TuiEvent};

use crate::runtime::{HostServices, SandboxLimits, TuiRouteRegistry, create_tui_extension};
use crate::screens::{DaemonAction, DaemonProbeStatus, SurfaceTheme};
use crate::terminal::{HostInput, PasteBurst, ShutdownSignal, TerminalSession, crossterm_inputs};

use super::TuiAppHost;

pub(crate) enum DaemonJobResult {
    BundlesListed(Result<Vec<BundleView>, String>),
    RemoteInspected {
        spec: String,
        preview: ride_kernel::bundle::RemoteBundlePreview,
    },
    BundleReport(Result<BundleReport, String>),
    BundleRemoved(Result<String, String>),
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
    pub(crate) fn enqueue_refresh_bundles(&self) {
        let client = self.client.clone();
        self.jobs.push(Box::pin(async move {
            let res = match client.bundle_channel() {
                Ok(ch) => ch.list().await,
                Err(e) => Err(e),
            };
            DaemonJobResult::BundlesListed(res.map_err(|e| e.to_string()))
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
            DaemonAction::None => {
                if self.auto_enter_workspace_on_install
                    && self.daemon_screen.is_idle_without_panel()
                {
                    self.auto_enter_workspace_on_install = false;
                }
                false
            }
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
                        self.enqueue_refresh_bundles();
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
                let _ =
                    ride_kernel::auth::remember_daemon(self.paths.root(), &url, secret.as_deref());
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
            DaemonAction::RefreshBundles => {
                self.enqueue_refresh_bundles();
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
            action => self.enqueue_bundle_action(action),
        }
    }

    fn enqueue_bundle_action(&mut self, action: DaemonAction) -> bool {
        let client = self.client.clone();
        match action {
            DaemonAction::Install(spec) => {
                let resolved = if std::path::Path::new(&spec).exists() {
                    spec
                } else {
                    ride_kernel::bundle::resolve_bundle_alias(&spec, &self.bundle_catalog)
                };
                self.jobs
                    .push(Box::pin(install_bundle_job(client, resolved)));
            }
            DaemonAction::InstallApproved { spec, approve } => {
                self.jobs.push(Box::pin(async move {
                    let res = client.bundles_install_url(&spec, &approve).await;
                    DaemonJobResult::BundleReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::Enable { bundle, approve } => {
                self.jobs.push(Box::pin(async move {
                    let res = client.bundles_set_enabled(&bundle, true, &approve).await;
                    DaemonJobResult::BundleReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::SetModuleEnabled {
                bundle,
                module,
                enabled,
                approve,
            } => {
                self.jobs.push(Box::pin(async move {
                    let res = client
                        .bundles_set_module_enabled(&bundle, &module, enabled, &approve)
                        .await;
                    DaemonJobResult::BundleReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::Disable(bundle) => {
                self.jobs.push(Box::pin(async move {
                    let res = client
                        .bundles_set_enabled(&bundle, false, &Default::default())
                        .await;
                    DaemonJobResult::BundleReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::Upgrade(bundle) => {
                self.jobs.push(Box::pin(async move {
                    let res = client.bundles_upgrade(&bundle, &Default::default()).await;
                    DaemonJobResult::BundleReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::Rollback(bundle) => {
                self.jobs.push(Box::pin(async move {
                    let res = client.bundles_rollback(&bundle).await;
                    DaemonJobResult::BundleReport(res.map_err(|e| e.to_string()))
                }));
            }
            DaemonAction::Remove { bundle, purge } => {
                self.jobs.push(Box::pin(async move {
                    let res = client
                        .bundles_remove(&bundle, purge)
                        .await
                        .map(|_| bundle)
                        .map_err(|e| e.to_string());
                    DaemonJobResult::BundleRemoved(res)
                }));
            }
            _ => {}
        }
        false
    }

    pub(crate) fn handle_job_result(&mut self, job: DaemonJobResult) {
        match job {
            DaemonJobResult::BundlesListed(Ok(list)) => {
                self.daemon_screen.set_bundles(list);
                self.daemon_screen.finish_ok("已刷新 Bundle 列表");
            }
            DaemonJobResult::RemoteInspected { spec, preview } => {
                self.daemon_screen.apply_remote_preview(spec, preview);
            }
            DaemonJobResult::BundleReport(Ok(report)) => {
                let enabled = report.enabled;
                self.daemon_screen.apply_report(report);
                self.enqueue_refresh_bundles();
                if !enabled {
                    self.auto_enter_workspace_on_install = false;
                } else if self.auto_enter_workspace_on_install && self.router.has_modules() {
                    self.auto_enter_workspace_on_install = false;
                    self.enter_workspace();
                }
            }
            DaemonJobResult::BundleRemoved(Ok(name)) => {
                self.daemon_screen.finish_ok(format!("已卸载 {name}"));
                self.enqueue_refresh_bundles();
            }
            DaemonJobResult::BundlesListed(Err(e)) | DaemonJobResult::BundleRemoved(Err(e)) => {
                self.daemon_screen.finish_err(e);
            }
            DaemonJobResult::BundleReport(Err(e)) => {
                self.auto_enter_workspace_on_install = false;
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
                self.enqueue_refresh_bundles();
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
        self.client = new_client.clone();
        self.conn_rx = new_client.connection_state();
        self.sync_rx = new_client.sync_state();
        self.modules_rx = new_client.modules();
        self.routes_rx = new_registry.watch();
        self.bundles_rx = new_client.bundle_channel().expect("peer").watch();
        self.modules_updated_rx = new_client.modules_updated();
        self.services = Arc::new(HostServices::new(
            new_client,
            Arc::clone(&self.services.clipboard),
            self.stream_tx.clone(),
        ));
        new_registry.set_call_timeout(self.limits.call_timeout);
        new_registry.attach_services(Arc::clone(&self.services));
        self.registry = new_registry;
        self.sync_tui_routes();
    }
}

pub(crate) async fn install_bundle_job(client: KernelRuntime, spec: String) -> DaemonJobResult {
    let local_path = std::path::Path::new(&spec);
    if local_path.exists() {
        let res = match ride_kernel::bundle::prepare_local_install(
            local_path,
            ride_kernel::is_loopback(client.url()),
            true,
        ) {
            Ok(ride_kernel::bundle::LocalBundlePayload::Path(abs)) => {
                client
                    .bundles_install_path(&abs.to_string_lossy(), &Default::default())
                    .await
            }
            Ok(ride_kernel::bundle::LocalBundlePayload::Archive(bytes)) => {
                client.bundles_install(bytes, &Default::default()).await
            }
            Err(err) => Err(ride_kernel::KernelError::Transport(err)),
        };
        return DaemonJobResult::BundleReport(res.map_err(|e| e.to_string()));
    }
    if ride_kernel::bundle::is_oci_spec(&spec) {
        let inspected = match client.bundle_channel() {
            Ok(ch) => ch.inspect_remote(&spec).await,
            Err(err) => Err(err),
        };
        return match inspected {
            Ok(preview) if !preview.module_permissions.is_empty() => {
                DaemonJobResult::RemoteInspected { spec, preview }
            }
            Ok(_) => {
                let res = client.bundles_install_url(&spec, &Default::default()).await;
                DaemonJobResult::BundleReport(res.map_err(|e| e.to_string()))
            }
            Err(err) => DaemonJobResult::BundleReport(Err(err.to_string())),
        };
    }
    DaemonJobResult::BundleReport(Err(format!("找不到本地 OCI 文件或有效 OCI 引用：{spec}")))
}

async fn probe_daemon_job(paths: ride_kernel::RidePaths, url: String) -> DaemonJobResult {
    let status = match probe(&url, None).await {
        Ok(()) => DaemonProbeStatus::Online,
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
                let (registry, ext) = create_tui_extension();
                match KernelRuntime::start(
                    KernelConfig::peer(url.clone())
                        .with_token(token)
                        .with_extensions(vec![ext]),
                )
                .await
                {
                    Ok(client) => {
                        let _ = client.sync_bundles().await;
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
                let (registry, ext) = create_tui_extension();
                return match KernelRuntime::start(
                    KernelConfig::peer(url.clone())
                        .with_token(tok)
                        .with_extensions(vec![ext]),
                )
                .await
                {
                    Ok(client) => {
                        let _ = client.sync_bundles().await;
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
                };
            }
            DaemonJobResult::Connected {
                url,
                is_local,
                result: Ok(None),
                need_secret: true,
            }
        }
        Ok(()) => {
            if remember_on_success {
                let _ = ride_kernel::auth::remember_daemon(paths.root(), &url, None);
            }
            let (registry, ext) = create_tui_extension();
            match KernelRuntime::start(
                KernelConfig::peer(url.clone())
                    .with_paths(paths)
                    .with_extensions(vec![ext]),
            )
            .await
            {
                Ok(client) => {
                    let _ = client.sync_bundles().await;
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
        host.seed_topic(topic, payload_json);
    }

    let mut inputs = Box::pin(crossterm_inputs());
    let mut burst = PasteBurst::default();
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    let started = Instant::now();

    loop {
        let (w, h) = crossterm::terminal::size().unwrap_or((80, 24));
        let area = Rect::new(0, 0, w, h);
        host.drain_async(area).await;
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
            Ok(()) = host.bundles_rx.changed() => false,
            Some(wake) = host.stream_rx.recv() => {
                host.deliver_stream_wake(wake, area).await;
                false
            }
            _ = tick.tick() => {
                if !host.is_layer1_active() && host.router.has_modules() {
                    let rects = host.shell_rects(area);
                    let content_size = Size {
                        width: rects.content.width.max(1),
                        height: rects.content.height.max(1),
                    };
                    host.router.dispatch_focused_event(
                        &host.registry,
                        &host.services,
                        TuiEvent::Tick(started.elapsed().as_millis() as u64),
                        content_size,
                    ).await;
                    host.drain_host_actions()
                } else {
                    false
                }
            }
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
    if let Some(connections) = host.client.orchestrator().connections() {
        connections.shutdown();
    }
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
