//! Two-tier thin router host shell coordinator (`TuiAppHost`).

#[path = "app_central.rs"]
mod central;
#[path = "app_input.rs"]
mod input;
#[path = "app_render.rs"]
mod render;

use std::sync::Arc;
use std::time::Instant;

use crate::types::{HostAction, LogLevel, Size, UiEvent};
use futures::stream::{FuturesUnordered, StreamExt};
use ratatui::layout::Rect;
use ride_kernel::module::ModuleView;
use ride_kernel::{
    ConnectionState, KernelRuntime, ModuleSyncState, ModulesUpdated, PendingApprovalRequest,
    SyncReason, SyncedModule,
};
use tokio::sync::{broadcast, watch};

use crate::platform::ClipboardProvider;
use crate::runtime::{HostServices, SandboxLimits, TuiRouteRegistry};
use crate::screens::{CentralScreen, EmptyWorkspaceScreen, SurfaceTheme};
use crate::shell::{CommandPalette, Router, ShellRects, ToastState};
use crate::terminal::HostInput;

use central::CentralJob;
pub use central::run_connect;

pub struct TuiAppHost {
    pub peer: KernelRuntime,
    pub services: Arc<HostServices>,
    pub registry: Arc<TuiRouteRegistry>,
    pub router: Router,
    pub central_screen: CentralScreen,
    pub empty_screen: EmptyWorkspaceScreen,
    pub palette: CommandPalette,
    pub toast: ToastState,
    pub theme: SurfaceTheme,
    pub central_page_open: bool,
    pub(crate) limits: SandboxLimits,
    pub(crate) quit_requested: bool,
    pub(crate) active_is_local: bool,
    pub(crate) paths: ride_kernel::RidePaths,
    pub(crate) conn_rx: watch::Receiver<ConnectionState>,
    pub(crate) sync_rx: watch::Receiver<ModuleSyncState>,
    pub(crate) modules_rx: watch::Receiver<Vec<SyncedModule>>,
    pub(crate) routes_rx: watch::Receiver<u64>,
    pub(crate) module_views_rx: watch::Receiver<Option<Vec<ModuleView>>>,
    pub(crate) pending_permissions_rx: watch::Receiver<Vec<PendingApprovalRequest>>,
    pub(crate) pending_permissions: Vec<PendingApprovalRequest>,
    pub(crate) modules_updated_rx: broadcast::Receiver<ModulesUpdated>,
    pub(crate) jobs: FuturesUnordered<CentralJob>,
}

impl TuiAppHost {
    pub fn new(
        peer: KernelRuntime,
        registry: Arc<TuiRouteRegistry>,
        clipboard: Arc<dyn ClipboardProvider>,
        limits: SandboxLimits,
    ) -> Result<Self, String> {
        let services = Arc::new(HostServices::new(clipboard));
        registry.set_call_timeout(limits.call_timeout);
        registry.attach_services(Arc::clone(&services));
        let conn_rx = peer.connection_state();
        let sync_rx = peer.sync_state();
        let modules_rx = peer.modules();
        let routes_rx = registry.watch();
        let module_views_rx = peer.module_channel().expect("peer").watch();
        let pending_permissions_rx = peer.permission_channel().expect("peer").watch_pending();
        let pending_permissions = pending_permissions_rx.borrow().clone();
        let modules_updated_rx = peer.modules_updated();

        let active_is_local = ride_kernel::locator_is_loopback(peer.url());
        let paths = peer.paths().clone();
        let theme = SurfaceTheme::from_env();
        let router = Router::default();
        let mut host = Self {
            peer,
            services,
            registry,
            router,
            central_screen: CentralScreen::default(),
            empty_screen: EmptyWorkspaceScreen,
            palette: CommandPalette::default(),
            toast: ToastState::default(),
            theme,
            central_page_open: true,
            limits,
            quit_requested: false,
            active_is_local,
            paths,
            conn_rx,
            sync_rx,
            modules_rx,
            routes_rx,
            module_views_rx,
            pending_permissions_rx,
            pending_permissions,
            modules_updated_rx,
            jobs: FuturesUnordered::new(),
        };
        host.central_screen.set_paths(
            host.paths.root().display().to_string(),
            host.paths.tui_log().display().to_string(),
        );
        let saved = ride_kernel::auth::list_centrals(host.paths.root());
        host.central_screen.set_saved_centrals(saved);
        host.sync_tui_routes();
        host.enqueue_probe_centrals();
        Ok(host)
    }

    pub fn set_theme(&mut self, theme: SurfaceTheme) {
        self.theme = theme;
    }

    pub fn is_layer1_active(&self) -> bool {
        !self.peer.connection_ready() || self.central_page_open
    }

    pub fn enter_workspace(&mut self) {
        if !self.router.has_modules() {
            return;
        }
        self.central_page_open = false;
        self.palette.close();
    }

    pub fn sync_tui_routes(&mut self) {
        let synced = self.peer.current_modules();
        self.router.sync_routes(&self.registry, &synced);
        if self.palette.is_open() {
            self.palette
                .refresh_entries(self.router.build_palette_entries());
        }
        self.refresh_central_status();
    }

    pub async fn seed_topic(&self, topic: impl Into<String>, payload_json: impl Into<String>) {
        if let Some(store) = self.peer.shared_state()
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&payload_json.into())
        {
            let mut entries = std::collections::BTreeMap::new();
            entries.insert(topic.into(), val);
            let _ = store.patch(entries).await;
        }
    }

    pub(crate) fn refresh_central_status(&mut self) {
        let conn = self.peer.current_connection_state();
        let sync = self.peer.sync_state().borrow().clone();
        let synced = self.peer.current_modules();
        let (tui_total, counts) = self.registry.count_tui_modules_by_module(&synced);
        self.central_screen.set_connection(
            self.peer.url(),
            self.active_is_local,
            conn,
            sync,
            tui_total,
            counts,
        );
        self.central_screen
            .set_has_available_routes(self.router.has_modules());
    }

    pub fn sync_from_peer(&mut self) {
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
            self.refresh_central_status();
        }
        if self.module_views_rx.has_changed().unwrap_or(false)
            && let Some(list) = self.module_views_rx.borrow_and_update().clone()
        {
            self.central_screen.set_modules(list);
        }
        if self.pending_permissions_rx.has_changed().unwrap_or(false) {
            self.pending_permissions = self.pending_permissions_rx.borrow_and_update().clone();
        }
        loop {
            match self.modules_updated_rx.try_recv() {
                Ok(update) => self.handle_modules_updated_toast(&update),
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }

    fn handle_modules_updated_toast(&mut self, update: &ModulesUpdated) {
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
        for module in &update.changed_modules {
            let version = update
                .modules
                .iter()
                .find(|m| &m.id == module)
                .map(|m| m.version.as_str());
            let msg = match version {
                Some(ver) => format!("已热更新 {module} v{ver}"),
                None => format!("已停用/卸载 {module}"),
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
                HostAction::OpenManager => self.open_central_screen(),
                HostAction::Quit => self.quit_requested = true,
            }
        }
        self.quit_requested
    }

    pub async fn prepare_frame(&mut self, area: Rect) {
        self.sync_from_peer();
        self.toast.prune(Instant::now());
        if !self.is_layer1_active() && self.router.has_modules() {
            let rects = self.shell_rects(area);
            self.router
                .prepare_frame(&self.registry, &self.services, rects, &self.theme)
                .await;
            let _ = self.drain_host_actions();
        }
        for (level, msg) in self.router.pending_toasts.drain(..) {
            self.toast.push(level, msg, Instant::now());
        }
    }

    pub async fn drain_async(&mut self) {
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
                            UiEvent::Resize(sz),
                            sz,
                        )
                        .await;
                }
                false
            }
            HostInput::Paste(text) => {
                if self.is_layer1_active() {
                    self.central_screen.paste(&text);
                } else if self.palette.is_open() {
                    self.palette.paste(&text);
                } else if self.router.has_modules() {
                    self.router
                        .dispatch_focused_paste(&self.registry, &self.services, text, content_size)
                        .await;
                }
                false
            }
            HostInput::Mouse(mouse) => {
                if !self.is_layer1_active() && !self.palette.is_open() && self.router.has_modules()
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

    pub(crate) fn open_central_screen(&mut self) {
        self.central_page_open = true;
        self.palette.close();
        self.refresh_central_status();
        self.central_screen.open_from_workspace();
        if self.peer.connection_ready() {
            self.enqueue_refresh_modules();
        }
        self.enqueue_probe_centrals();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryClipboard;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ride_kernel::{KernelConfig, RidePaths};

    #[tokio::test(flavor = "multi_thread")]
    async fn esc_denies_pending_permission_without_leaking_to_underlying_layer() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path().to_path_buf());
        let peer = KernelRuntime::start(KernelConfig::peer("http://127.0.0.1:1").with_paths(paths))
            .await
            .expect("start peer");
        let registry = Arc::new(TuiRouteRegistry::new());
        let clipboard = Arc::new(MemoryClipboard::default());
        let mut host =
            TuiAppHost::new(peer.clone(), registry, clipboard, SandboxLimits::default()).unwrap();

        // Open the command palette underneath so leaking L0Action::Escape would close it.
        host.palette.open(Vec::new());
        assert!(host.palette.is_open());

        host.pending_permissions.push(PendingApprovalRequest {
            request_id: "req-esc-1".into(),
            caller: "ghcr.io/sheason2019/ride-std-agent".into(),
            provider: "ghcr.io/sheason2019/ride-std-ext-dispatch".into(),
            permission: "agent/ext/tool-execute/ghcr.io/sheason2019/ride-std-ext-dispatch".into(),
            description: "Execute bash".into(),
            reason: "Run command".into(),
            detail: Some("bash: pwd".into()),
            call_chain: vec!["ghcr.io/sheason2019/ride-std-agent".into()],
            channel: Some(
                "agent/ext/tool-execute/ghcr.io/sheason2019/ride-std-ext-dispatch".into(),
            ),
            created_at_ms: 0,
            expires_at_ms: 0,
        });

        let quit = host
            .handle_input(
                HostInput::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
                Rect::new(0, 0, 100, 30),
            )
            .await;
        assert!(!quit);
        assert!(
            host.pending_permissions.is_empty(),
            "Esc must consume and dismiss the pending permission prompt"
        );
        assert!(
            host.palette.is_open(),
            "Esc must NOT leak to underlying L0Action::Escape while permission modal is active"
        );
        assert!(
            !host.jobs.is_empty(),
            "Esc must enqueue the DenyOnce resolve_permission job"
        );
        peer.shutdown();
    }
}
