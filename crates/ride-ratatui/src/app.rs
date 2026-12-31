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
    PermissionGuideNotice, SyncReason, SyncedModule,
};
use tokio::sync::{broadcast, watch};

use crate::engine::HostHitMap;
use crate::platform::ClipboardProvider;
use crate::runtime::{HostServices, SandboxLimits, TuiRouteRegistry};
use crate::screens::{CentralScreen, EmptyWorkspaceScreen, SurfaceTheme};
use crate::shell::{Router, ShellRects, ToastState};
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
    pub(crate) permission_guides_rx: broadcast::Receiver<PermissionGuideNotice>,
    pub(crate) last_permission_guide: Option<(PermissionGuideNotice, Instant)>,
    pub(crate) modules_updated_rx: broadcast::Receiver<ModulesUpdated>,
    pub(crate) stats_refresh_in_flight: bool,
    pub(crate) last_stats_refresh: Option<Instant>,
    pub(crate) jobs: FuturesUnordered<CentralJob>,
    pub(crate) top_bar_hits: HostHitMap,
    pub(crate) fault_hits: HostHitMap,
    pub(crate) perm_hits: HostHitMap,
    pub(crate) dragging_split_divider: bool,
    pub(crate) mouse_pos: Option<(u16, u16)>,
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
        let perm_ch = peer.permission_channel().expect("peer");
        let pending_permissions_rx = perm_ch.watch_pending();
        let pending_permissions = pending_permissions_rx.borrow().clone();
        let permission_guides_rx = perm_ch.subscribe_guides();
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
            empty_screen: EmptyWorkspaceScreen::default(),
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
            permission_guides_rx,
            last_permission_guide: None,
            modules_updated_rx,
            stats_refresh_in_flight: false,
            last_stats_refresh: None,
            jobs: FuturesUnordered::new(),
            top_bar_hits: HostHitMap::default(),
            fault_hits: HostHitMap::default(),
            perm_hits: HostHitMap::default(),
            dragging_split_divider: false,
            mouse_pos: None,
        };
        host.central_screen.set_paths(
            host.paths.root().display().to_string(),
            host.paths.tui_log().display().to_string(),
        );
        let saved = ride_kernel::auth::list_centrals(host.paths.root());
        host.central_screen.set_saved_centrals(saved);
        if let Some(list) = host.module_views_rx.borrow().clone() {
            host.central_screen.set_modules(list);
        }
        host.sync_tui_routes();
        host.enqueue_probe_centrals();
        let retained = host.peer.last_sync_warning();
        host.surface_retained_sync_warning(retained);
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
        self.router.ensure_default_tab();
        self.central_page_open = false;
    }

    pub fn sync_tui_routes(&mut self) {
        let synced = self.peer.current_modules();
        self.router.sync_routes(&self.registry, &synced);
        let conn = self.peer.current_connection_state();
        let sync = self.peer.sync_state().borrow().clone();
        let tui_total = self.registry.count_tui_modules(&synced);
        self.central_screen.set_connection(
            self.peer.url(),
            self.active_is_local,
            conn,
            sync,
            tui_total,
        );
        self.central_screen
            .set_has_available_routes(self.router.has_modules());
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

    pub async fn wait_background(&mut self) {
        tokio::select! {
            Some(job) = self.jobs.next(), if !self.jobs.is_empty() => {
                self.handle_job_result(job);
            }
            res = self.modules_updated_rx.recv() => {
                match res {
                    Ok(upd) => self.handle_modules_updated_toast(&upd),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
                }
            }
            Ok(()) = self.modules_rx.changed() => self.sync_tui_routes(),
            Ok(()) = self.routes_rx.changed() => self.sync_tui_routes(),
            Ok(()) = self.conn_rx.changed() => self.sync_tui_routes(),
            Ok(()) = self.sync_rx.changed() => self.sync_tui_routes(),
            Ok(()) = self.module_views_rx.changed() => {
                let list = self.module_views_rx.borrow_and_update().clone();
                if let Some(list) = list {
                    self.central_screen.set_modules(list);
                }
            }
            Ok(()) = self.pending_permissions_rx.changed() => {
                self.pending_permissions = self.pending_permissions_rx.borrow_and_update().clone();
            }
            res = self.permission_guides_rx.recv() => {
                match res {
                    Ok(notice) => self.handle_permission_guide(notice),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
                }
            }
            _ = async {
                match self.router.next_in_flight_deadline() {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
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
        if status_changed || modules_changed || routes_changed {
            self.sync_tui_routes();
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
        loop {
            match self.permission_guides_rx.try_recv() {
                Ok(notice) => self.handle_permission_guide(notice),
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }

    pub(crate) fn handle_permission_guide(&mut self, notice: PermissionGuideNotice) {
        let now = Instant::now();
        let desc = if !notice.description.is_empty() {
            notice.description.clone()
        } else {
            crate::screens::describe_permission_zh(&notice.permission)
        };
        self.toast.push(
            LogLevel::Warn,
            format!("「{}」需要 {} 权限（Ctrl+P 前往设置）", notice.caller, desc),
            now,
        );
        self.last_permission_guide = Some((notice, now));
    }

    pub(crate) fn open_module_detail_screen(&mut self, module_id: &str, permission: Option<&str>) {
        self.open_central_screen();
        self.central_screen
            .open_module_detail(module_id, permission);
    }

    pub(crate) fn push_sync_warning(&mut self, reason: SyncReason, warn: &str) {
        let prefix = if reason == SyncReason::HotReload {
            "热更新部分异常"
        } else {
            "模块同步提示"
        };
        self.toast
            .push(LogLevel::Warn, format!("{prefix}：{warn}"), Instant::now());
    }

    pub(crate) fn surface_retained_sync_warning(&mut self, warning: Option<String>) {
        if self.modules_updated_rx.is_empty()
            && let Some(warn) = warning
        {
            self.push_sync_warning(SyncReason::InitialConnect, &warn);
        }
    }

    pub(crate) fn handle_modules_updated_toast(&mut self, update: &ModulesUpdated) {
        if let Some(warn) = update.warning.as_deref() {
            self.push_sync_warning(update.reason, warn);
            return;
        }
        if update.reason != SyncReason::HotReload {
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
        ShellRects::compute(area)
    }

    pub(crate) fn drain_host_actions(&mut self) {
        let actions = std::mem::take(&mut self.router.pending_host_actions);
        for action in actions {
            match action {
                HostAction::OpenManager => self.open_central_screen(),
                HostAction::OpenModuleDetail {
                    module_id,
                    permission,
                } => self.open_module_detail_screen(&module_id, permission.as_deref()),
                HostAction::Quit => self.quit_requested = true,
            }
        }
    }

    pub async fn prepare_frame(&mut self, area: Rect) {
        self.sync_from_peer();
        self.maybe_poll_resource_stats();
        self.toast.prune(Instant::now());
        if !self.is_layer1_active() && self.router.has_modules() {
            self.router.ensure_default_tab();
            let rects = self.shell_rects(area);
            self.router
                .prepare_frame(&self.registry, rects, &self.theme)
                .await;
            self.drain_host_actions();
        } else {
            let cmds = self.router.poll_all_in_flight();
            if !cmds.is_empty() {
                let rects = self.shell_rects(area);
                let content_size = Size {
                    width: rects.content.width.max(1),
                    height: rects.content.height.max(1),
                };
                self.router
                    .apply_commands(&self.registry, cmds, content_size, 0)
                    .await;
                self.drain_host_actions();
            }
        }
        for (level, msg) in self.router.pending_toasts.drain(..) {
            self.toast.push(level, msg, Instant::now());
        }
    }

    pub async fn drain_async(&mut self) {
        while let Some(Some(job)) = futures::FutureExt::now_or_never(self.jobs.next()) {
            self.handle_job_result(job);
        }
        self.drain_host_actions();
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
                        .dispatch_focused_event(&self.registry, UiEvent::Resize(sz), sz)
                        .await;
                }
                false
            }
            HostInput::Paste(text) => {
                if self.is_layer1_active() {
                    self.central_screen.paste(&text);
                } else if self.router.has_modules() {
                    self.router
                        .dispatch_focused_paste(&self.registry, text, content_size)
                        .await;
                }
                false
            }
            HostInput::Mouse(mouse) => self.handle_mouse(mouse, rects, content_size).await,
            HostInput::Key(key) => self.handle_key(key, rects, content_size).await,
        };
        self.router.flush_deferred_upgrades();
        self.drain_host_actions();
        self.quit_requested || quit
    }

    pub(crate) fn open_central_screen(&mut self) {
        self.central_page_open = true;
        if self.peer.connection_ready() {
            self.sync_tui_routes();
            self.enqueue_refresh_modules();
            self.enqueue_refresh_resource_stats();
        }
        self.central_screen.open_from_workspace();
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

        // Open Page 2 Detail underneath so leaking L0Action::Escape would pop Detail -> List.
        host.central_screen.open_from_workspace();
        assert_eq!(
            host.central_screen.sub_view(),
            crate::screens::CentralSubView::Detail
        );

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
        assert_eq!(
            host.central_screen.sub_view(),
            crate::screens::CentralSubView::Detail,
            "Esc must NOT leak to underlying CentralScreen while permission modal is active"
        );
        assert!(
            !host.jobs.is_empty(),
            "Esc must enqueue the DenyOnce resolve_permission job"
        );
        peer.shutdown();
    }

    fn register_mock_route(
        registry: &TuiRouteRegistry,
        module_id: &str,
        path: &str,
        label: &str,
        order: i32,
        is_default: bool,
        hide_chrome: bool,
    ) -> tokio::sync::mpsc::UnboundedReceiver<Arc<crate::runtime::SurfaceSession>> {
        use crate::types::{Presentation, RoutePlacement, RouteSpec};
        let inst = registry.alloc_instance(module_id.into());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        registry
            .register_route(
                inst,
                RouteSpec {
                    path: path.into(),
                    label: label.into(),
                    placement: RoutePlacement::TopBar,
                    presentation: Presentation::Page,
                    order,
                    is_default,
                    hide_chrome,
                },
                tx,
            )
            .unwrap();
        rx
    }

    fn mock_synced(id: &str, key: &str, dir: &std::path::Path) -> SyncedModule {
        SyncedModule {
            id: id.into(),
            storage_key: key.into(),
            version: "0.1.0".into(),
            wasm_sha256: key.into(),
            assets_sha256: None,
            peer_origin_url: None,
            central_origin_url: None,
            sandbox_dir: dir.to_path_buf(),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tauri_tabs_close_and_hung_subapp_nonblocking_recovery() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use std::sync::atomic::Ordering;
        use std::time::Duration;

        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path().to_path_buf());
        let peer = KernelRuntime::start(KernelConfig::peer("http://127.0.0.1:1").with_paths(paths))
            .await
            .expect("start peer");
        let registry = Arc::new(TuiRouteRegistry::new());
        let clipboard = Arc::new(MemoryClipboard::default());
        let limits = SandboxLimits {
            call_timeout: Duration::from_secs(5),
        };
        let mut host = TuiAppHost::new(peer.clone(), registry.clone(), clipboard, limits).unwrap();
        let area = Rect::new(0, 0, 100, 24);

        let mut good_rx =
            register_mock_route(&registry, "local/good", "/good", "Healthy", 1, true, false);
        let mut hung_rx =
            register_mock_route(&registry, "local/hung", "/hung", "HungApp", 2, false, true);
        let synced = vec![
            mock_synced("local/good", "good", tmp.path()),
            mock_synced("local/hung", "hung", tmp.path()),
        ];
        host.router.sync_routes(&registry, &synced);
        host.enter_workspace();
        let content_size = Size {
            width: 100,
            height: 23,
        };

        // Mount healthy tab and ack its Mount event immediately.
        let good_id = host.router.default_page_id().unwrap();
        let good_route = host.router.find_route(&good_id).unwrap().clone();
        let (slot, _) = crate::shell::Router::mount_slot(
            &registry,
            good_route,
            crate::types::RouteMode::Page,
            content_size,
            None,
        )
        .await;
        let good_sess = good_rx.try_recv().unwrap();
        good_sess.finish_ack(true);
        host.router.keep_alive.insert(good_id, slot);
        host.router.poll_all_in_flight();
        assert!(!host.router.active_is_busy());

        // Open malicious hung route (never calls finish_ack).
        let hung_id = host
            .router
            .page_routes()
            .into_iter()
            .find(|r| r.id.path == "/hung")
            .unwrap()
            .id
            .clone();
        let start = Instant::now();
        host.router
            .open_or_focus_tab(&registry, hung_id, content_size)
            .await;
        assert!(start.elapsed() < Duration::from_millis(300));
        let hung_sess = hung_rx.try_recv().expect("hung route received session");
        assert!(host.router.active_is_busy());
        assert_eq!(host.router.tabs.len(), 2);

        // Render tab strip and verify ◐ HungApp busy marker + unobstructed row 0.
        let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
        let frame_buf = term.draw(|f| host.draw(f)).unwrap().buffer.clone();
        let mut row0 = String::new();
        let mut x = 0u16;
        while x < 100 {
            let sym = frame_buf[(x, 0)].symbol();
            row0.push_str(sym);
            x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
        }
        assert!(
            row0.contains("控制台") && row0.contains("Healthy") && row0.contains("◐ HungApp"),
            "unexpected row0: {row0}"
        );

        let click_target = |h: &TuiAppHost, target_id: &str| {
            let r = h
                .top_bar_hits
                .targets
                .iter()
                .find(|(_, id)| id == target_id)
                .map(|(r, _)| *r)
                .unwrap_or_else(|| panic!("missing {target_id}"));
            HostInput::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: r.x,
                row: r.y,
                modifiers: KeyModifiers::NONE,
            })
        };
        let click_central = click_target(&host, "chrome:central");
        host.handle_input(click_central, area).await;
        assert!(host.is_layer1_active());
        assert_eq!(host.router.tabs.len(), 2);

        let _ = term.draw(|f| host.draw(f)).unwrap();
        assert!(
            !host
                .top_bar_hits
                .targets
                .iter()
                .any(|(_, id)| id == "chrome:tab-close:1"),
            "inactive unhovered hung tab must hide close button until hovered"
        );
        let tab1_rect = host
            .top_bar_hits
            .targets
            .iter()
            .find(|(_, id)| id == "chrome:tab:1")
            .map(|(r, _)| *r)
            .expect("missing chrome:tab:1");
        host.handle_input(
            HostInput::Mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                column: tab1_rect.x + 1,
                row: tab1_rect.y,
                modifiers: KeyModifiers::NONE,
            }),
            area,
        )
        .await;
        let _ = term.draw(|f| host.draw(f)).unwrap();
        let click_close = click_target(&host, "chrome:tab-close:1");
        host.handle_input(click_close, area).await;
        assert_eq!(host.router.tabs.len(), 1);
        assert!(hung_sess.closed.load(Ordering::Acquire));

        let _ = term.draw(|f| host.draw(f)).unwrap();
        let tab0_rect = host
            .top_bar_hits
            .targets
            .iter()
            .find(|(_, id)| id == "chrome:tab:0")
            .map(|(r, _)| *r)
            .expect("missing chrome:tab:0");
        host.handle_input(
            HostInput::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Middle),
                column: tab0_rect.x + 1,
                row: tab0_rect.y,
                modifiers: KeyModifiers::NONE,
            }),
            area,
        )
        .await;
        assert!(host.router.tabs.is_empty());
        assert!(host.is_layer1_active());
        assert!(good_sess.closed.load(Ordering::Acquire));
        peer.shutdown();
    }

    fn test_tui_host() -> (
        tempfile::TempDir,
        tokio::runtime::Runtime,
        KernelRuntime,
        TuiAppHost,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let peer = rt
            .block_on(KernelRuntime::start(
                KernelConfig::peer("http://127.0.0.1:1")
                    .with_paths(RidePaths::new(tmp.path().to_path_buf())),
            ))
            .expect("start peer");
        let registry = Arc::new(TuiRouteRegistry::new());
        let clipboard = Arc::new(MemoryClipboard::default());
        let host = TuiAppHost::new(
            peer.clone(),
            registry,
            clipboard,
            SandboxLimits {
                call_timeout: std::time::Duration::from_secs(5),
            },
        )
        .unwrap();
        (tmp, rt, peer, host)
    }

    #[test]
    fn sync_warning_toast_surfaces_retained_warning_and_distinguishes_hot_reload() {
        let (_tmp, _rt, peer, mut host) = test_tui_host();
        assert!(host.toast.current().is_none());

        // Retained warning produced before subscription is surfaced once.
        host.surface_retained_sync_warning(Some(
            "module `local/demo` declares shell `ratatui` `^0.2.0`".into(),
        ));
        let (level, text) = host.toast.current().expect("retained warning toast");
        assert_eq!(level, LogLevel::Warn);
        assert!(
            text.contains("模块同步提示") && text.contains("ratatui"),
            "{text}"
        );

        // Hot-reload warning keeps hot-reload framing.
        host.handle_modules_updated_toast(&ModulesUpdated {
            generation: 2,
            reason: SyncReason::HotReload,
            changed_modules: Vec::new(),
            modules: Vec::new(),
            warning: Some("partial fault".into()),
        });
        let (level, text) = host.toast.current().expect("hot reload warning toast");
        assert_eq!(level, LogLevel::Warn);
        assert!(
            text.contains("热更新部分异常") && text.contains("partial fault"),
            "{text}"
        );
        peer.shutdown();
    }

    #[test]
    fn open_module_detail_screen_keeps_permission_focus_across_async_list_refresh() {
        let (_tmp, _rt, peer, mut host) = test_tui_host();

        let views = vec![ride_kernel::ModuleView {
            id: "local/late-mod".into(),
            storage_key: "local_late_mod".into(),
            version: "1.0.0".into(),
            protocol: "0.1.2".into(),
            shells: std::collections::BTreeMap::new(),
            enabled: true,
            disabled: false,
            explicit: true,
            defined_permissions: Vec::new(),
            required_permissions: vec![ride_kernel::PermissionGrantView {
                permission: "kernel/host/exec".into(),
                provider: "host/kernel".into(),
                description: "Host Exec".into(),
                reason: String::new(),
                default_permission: ride_kernel::DefaultPermission::Approve,
                in_allow_list: false,
                optional: false,
                decision: Some(ride_kernel::PermissionDecision::Deny),
            }],
            has_wasm: true,
            has_assets: false,
            essential: false,
            order: 0,
            source: ride_kernel::module::ModuleSource::Binary,
            installed_at: String::new(),
            warnings: Vec::new(),
            last_error: None,
        }];
        host.central_screen.begin_busy("正在刷新…");
        host.open_module_detail_screen("local/late-mod", Some("kernel/host/exec"));
        host.handle_job_result(central::CentralJobResult::ModulesListed(Ok(views.clone())));
        host.handle_job_result(central::CentralJobResult::ModulesListed(Ok(views)));
        assert_eq!(
            host.central_screen.sub_view(),
            crate::screens::CentralSubView::Module
        );
        let action = host
            .central_screen
            .handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), true);
        assert_eq!(
            action,
            crate::screens::CentralAction::SetPermissionGrant {
                module: "local/late-mod".into(),
                permission: "kernel/host/exec".into(),
                decision: ride_kernel::PermissionDecision::Allow,
            }
        );
        peer.shutdown();
    }
}
