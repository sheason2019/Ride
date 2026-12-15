//! Two-tier thin router host shell coordinator (`TuiAppHost`).

#[path = "app_daemon.rs"]
mod daemon;
#[path = "app_input.rs"]
mod input;
#[path = "app_render.rs"]
mod render;

use std::sync::Arc;
use std::time::Instant;

use futures::stream::{FuturesUnordered, StreamExt};
use ratatui::layout::Rect;
use ride_kernel::bundle::{BundleCatalogConfig, BundleView, load_catalog};
use ride_kernel::{
    BundleModulesUpdated, BundleSyncState, ConnectionState, KernelRuntime, SyncReason, SyncedModule,
};
use ride_tui_sdk::types::{HostAction, LogLevel, Size, TuiEvent};
use tokio::sync::{broadcast, mpsc, watch};

use crate::platform::ClipboardProvider;
use crate::runtime::{HostServices, SandboxLimits, StreamWake, TuiRouteRegistry};
use crate::screens::{DaemonScreen, EmptyWorkspaceScreen, SurfaceTheme};
use crate::shell::{CommandPalette, ConfirmDialog, Router, ShellRects, ToastState};
use crate::terminal::HostInput;

use daemon::DaemonJob;
pub use daemon::run_connect;

pub struct TuiAppHost {
    pub client: KernelRuntime,
    pub services: Arc<HostServices>,
    pub registry: Arc<TuiRouteRegistry>,
    pub router: Router,
    pub daemon_screen: DaemonScreen,
    pub empty_screen: EmptyWorkspaceScreen,
    pub palette: CommandPalette,
    pub confirm: Option<ConfirmDialog>,
    pub toast: ToastState,
    pub theme: SurfaceTheme,
    pub daemon_page_open: bool,
    pub(crate) limits: SandboxLimits,
    pub(crate) auto_enter_workspace_on_install: bool,
    pub(crate) bundle_catalog: BundleCatalogConfig,
    pub(crate) quit_requested: bool,
    pub(crate) active_is_local: bool,
    pub(crate) paths: ride_kernel::RidePaths,
    pub(crate) stream_tx: mpsc::UnboundedSender<StreamWake>,
    pub(crate) stream_rx: mpsc::UnboundedReceiver<StreamWake>,
    pub(crate) conn_rx: watch::Receiver<ConnectionState>,
    pub(crate) sync_rx: watch::Receiver<BundleSyncState>,
    pub(crate) modules_rx: watch::Receiver<Vec<SyncedModule>>,
    pub(crate) routes_rx: watch::Receiver<u64>,
    pub(crate) bundles_rx: watch::Receiver<Option<Vec<BundleView>>>,
    pub(crate) modules_updated_rx: broadcast::Receiver<BundleModulesUpdated>,
    pub(crate) jobs: FuturesUnordered<DaemonJob>,
}

impl TuiAppHost {
    pub fn new(
        client: KernelRuntime,
        registry: Arc<TuiRouteRegistry>,
        clipboard: Arc<dyn ClipboardProvider>,
        limits: SandboxLimits,
    ) -> Result<Self, String> {
        let (stream_tx, stream_rx) = mpsc::unbounded_channel();
        let services = Arc::new(HostServices::new(
            client.clone(),
            clipboard,
            stream_tx.clone(),
        ));
        registry.set_call_timeout(limits.call_timeout);
        registry.attach_services(Arc::clone(&services));
        let conn_rx = client.connection_state();
        let sync_rx = client.sync_state();
        let modules_rx = client.modules();
        let routes_rx = registry.watch();
        let bundles_rx = client.bundle_channel().expect("peer").watch();
        let modules_updated_rx = client.modules_updated();

        let active_is_local = ride_kernel::is_loopback(client.url());
        let paths = client.paths().clone();
        let bundle_catalog = load_catalog(
            &paths,
            Some(include_str!("../../../config/bundle-catalog.default.json")),
        );
        let theme = SurfaceTheme::from_env();
        let router = Router {
            theme: theme.to_wit_palette(),
            ..Router::default()
        };
        let mut host = Self {
            client,
            services,
            registry,
            router,
            daemon_screen: DaemonScreen::default(),
            empty_screen: EmptyWorkspaceScreen,
            palette: CommandPalette::default(),
            confirm: None,
            toast: ToastState::default(),
            theme,
            daemon_page_open: true,
            limits,
            auto_enter_workspace_on_install: false,
            bundle_catalog,
            quit_requested: false,
            active_is_local,
            paths,
            stream_tx,
            stream_rx,
            conn_rx,
            sync_rx,
            modules_rx,
            routes_rx,
            bundles_rx,
            modules_updated_rx,
            jobs: FuturesUnordered::new(),
        };
        host.daemon_screen.set_paths(
            host.paths.root().display().to_string(),
            host.paths.tui_log().display().to_string(),
        );
        let saved = ride_kernel::auth::list_daemons(host.paths.root());
        host.daemon_screen.set_saved_daemons(saved);
        host.sync_tui_routes();
        host.enqueue_probe_daemons();
        Ok(host)
    }

    pub fn set_theme(&mut self, theme: SurfaceTheme) {
        self.theme = theme;
        self.router.set_theme(theme.to_wit_palette());
    }

    pub fn is_layer1_active(&self) -> bool {
        !self.client.connection_ready() || self.daemon_page_open
    }

    pub fn enter_workspace(&mut self) {
        if !self.router.has_modules() {
            return;
        }
        self.daemon_page_open = false;
        self.palette.close();
    }

    pub fn sync_tui_routes(&mut self) {
        let synced = self.client.current_modules();
        self.router.sync_routes(&self.registry, &synced);
        if self.auto_enter_workspace_on_install && self.router.has_modules() {
            self.auto_enter_workspace_on_install = false;
            self.enter_workspace();
        }
        if self.palette.is_open() {
            self.palette
                .refresh_entries(self.router.build_palette_entries());
        }
        self.refresh_daemon_status();
    }

    pub fn seed_topic(&self, topic: impl Into<String>, payload_json: impl Into<String>) {
        if let Ok(mut topics) = self.services.topics.lock() {
            topics.set(topic.into(), payload_json.into());
        }
    }

    pub(crate) fn refresh_daemon_status(&mut self) {
        let conn = self.client.current_connection_state();
        let sync = self.client.sync_state().borrow().clone();
        let synced = self.client.current_modules();
        let (tui_total, counts) = self.registry.count_tui_modules_by_bundle(&synced);
        self.daemon_screen.set_connection(
            self.client.url(),
            self.active_is_local,
            conn,
            sync,
            tui_total,
            counts,
        );
        self.daemon_screen
            .set_has_available_routes(self.router.has_modules());
    }

    pub fn sync_from_client(&mut self) {
        let mut status_changed = false;
        if self.conn_rx.has_changed().unwrap_or(false) {
            let _ = self.conn_rx.borrow_and_update();
            status_changed = true;
        }
        if self.sync_rx.has_changed().unwrap_or(false) {
            let _ = self.sync_rx.borrow_and_update();
            status_changed = true;
        }
        let modules_changed = self.modules_rx.has_changed().unwrap_or(false);
        if modules_changed {
            let _ = self.modules_rx.borrow_and_update();
        }
        let routes_changed = self.routes_rx.has_changed().unwrap_or(false);
        if routes_changed {
            let _ = self.routes_rx.borrow_and_update();
        }
        if modules_changed || routes_changed {
            self.sync_tui_routes();
        } else if status_changed {
            self.refresh_daemon_status();
        }
        if self.bundles_rx.has_changed().unwrap_or(false)
            && let Some(list) = self.bundles_rx.borrow_and_update().clone()
        {
            self.daemon_screen.set_bundles(list);
        }
        loop {
            match self.modules_updated_rx.try_recv() {
                Ok(update) => self.handle_modules_updated_toast(&update),
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }

    fn handle_modules_updated_toast(&mut self, update: &BundleModulesUpdated) {
        if update.reason != SyncReason::HotReload {
            return;
        }
        if let Some(warn) = update.warning.as_deref() {
            self.toast.push(
                LogLevel::Warn,
                format!("热更新部分异常：{warn}"),
                Instant::now(),
            );
            return;
        }
        for bundle in &update.changed_bundles {
            let version = update
                .modules
                .iter()
                .find(|m| &m.bundle == bundle)
                .map(|m| m.version.as_str());
            let msg = match version {
                Some(ver) => format!("已热更新 {bundle} v{ver}"),
                None => format!("已停用/卸载 {bundle}"),
            };
            self.toast.push(LogLevel::Info, msg, Instant::now());
        }
    }

    pub fn shell_rects(&self, area: Rect) -> ShellRects {
        ShellRects::compute_for(area, self.router.show_chrome())
    }

    pub(crate) fn drain_host_actions(&mut self) -> bool {
        let actions = std::mem::take(&mut self.router.pending_host_actions);
        for action in actions {
            match action {
                HostAction::OpenManager => self.open_daemon_screen(),
                HostAction::Quit => self.quit_requested = true,
            }
        }
        self.quit_requested
    }

    pub async fn prepare_frame(&mut self, area: Rect) {
        self.sync_from_client();
        self.toast.prune(Instant::now());
        if !self.is_layer1_active() && self.router.has_modules() {
            let rects = self.shell_rects(area);
            self.router
                .prepare_frame(&self.registry, &self.services, rects)
                .await;
            let _ = self.drain_host_actions();
        }
        for (level, msg) in self.router.pending_toasts.drain(..) {
            self.toast.push(level, msg, Instant::now());
        }
    }

    pub async fn next_stream_wake(&mut self) -> Option<StreamWake> {
        self.stream_rx.recv().await
    }

    pub async fn deliver_stream_wake(&mut self, wake: StreamWake, area: Rect) {
        let rects = self.shell_rects(area);
        let content_size = Size {
            width: rects.content.width.max(1),
            height: rects.content.height.max(1),
        };
        self.router
            .deliver_stream_event(
                &self.registry,
                &self.services,
                wake.view_id,
                wake.sub_id,
                wake.payload_json,
                content_size,
            )
            .await;
        let _ = self.drain_host_actions();
    }

    pub async fn drain_async(&mut self, area: Rect) {
        while let Ok(wake) = self.stream_rx.try_recv() {
            self.deliver_stream_wake(wake, area).await;
        }
        while let Some(Some(job)) = futures::FutureExt::now_or_never(self.jobs.next()) {
            self.handle_job_result(job);
        }
        let _ = self.drain_host_actions();
    }

    pub async fn handle_input(&mut self, input: HostInput, area: Rect) -> bool {
        let rects = self.shell_rects(area);
        let content_size = Size {
            width: rects.content.width.max(1),
            height: rects.content.height.max(1),
        };
        let quit = match input {
            HostInput::Resize(w, h) => {
                if !self.is_layer1_active() && self.router.has_modules() {
                    let r = self.shell_rects(Rect::new(0, 0, w, h));
                    let sz = Size {
                        width: r.content.width.max(1),
                        height: r.content.height.max(1),
                    };
                    self.router
                        .dispatch_focused_event(
                            &self.registry,
                            &self.services,
                            TuiEvent::Resize(sz),
                            sz,
                        )
                        .await;
                }
                false
            }
            HostInput::Paste(text) => {
                if self.is_layer1_active() {
                    self.daemon_screen.paste(&text);
                } else if self.palette.is_open() {
                    self.palette.paste(&text);
                } else if self.router.has_modules() {
                    self.router
                        .dispatch_focused_event(
                            &self.registry,
                            &self.services,
                            TuiEvent::Paste(text),
                            content_size,
                        )
                        .await;
                }
                false
            }
            HostInput::Mouse(mouse) => {
                if !self.is_layer1_active()
                    && !self.palette.is_open()
                    && self.confirm.is_none()
                    && self.router.has_modules()
                {
                    self.handle_mouse(mouse, rects, content_size).await;
                }
                false
            }
            HostInput::Key(key) => self.handle_key(key, rects, content_size).await,
        };
        self.router.flush_deferred_upgrades();
        self.drain_host_actions() || quit
    }

    pub(crate) fn open_daemon_screen(&mut self) {
        self.daemon_page_open = true;
        self.palette.close();
        self.refresh_daemon_status();
        self.daemon_screen.open_from_workspace();
        if self.client.connection_ready() {
            self.enqueue_refresh_bundles();
        }
        self.enqueue_probe_daemons();
    }
}
