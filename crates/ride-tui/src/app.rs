//! Two-tier thin router host shell coordinator (`TuiAppHost`).

#[path = "app_daemon.rs"]
mod daemon;
#[path = "app_render.rs"]
mod render;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use futures::stream::{FuturesUnordered, StreamExt};
use ratatui::layout::Rect;
use ride_client::{BundleSyncState, Client, ConnectionState, SyncedTuiModule};
use ride_kernel::bundle::BundleView;
use ride_tui_sdk::types::{Size, TuiEvent};
use tokio::sync::{mpsc, watch};

use crate::platform::ClipboardProvider;
use crate::runtime::{HostServices, SandboxLimits, StreamWake, WasmTuiEngine};
use crate::screens::{DaemonScreen, EmptyAction, EmptyWorkspaceScreen};
use crate::shell::{
    CommandPalette, ConfirmDialog, L0Action, L1HostShortcut, PaletteAction, Router, ShellRects,
    ToastState, match_l0, match_l1_shortcut,
};
use crate::terminal::HostInput;
use crate::terminal::input::{to_sdk_key, to_sdk_mouse};

use daemon::DaemonJob;
pub use daemon::run_connect;

pub struct TuiAppHost {
    pub client: Client,
    pub services: Arc<HostServices>,
    pub engine: WasmTuiEngine,
    pub router: Router,
    pub daemon_screen: DaemonScreen,
    pub empty_screen: EmptyWorkspaceScreen,
    pub palette: CommandPalette,
    pub confirm: Option<ConfirmDialog>,
    pub toast: ToastState,
    pub daemon_page_open: bool,
    pub(crate) stream_tx: mpsc::UnboundedSender<StreamWake>,
    stream_rx: mpsc::UnboundedReceiver<StreamWake>,
    pub(crate) conn_rx: watch::Receiver<ConnectionState>,
    pub(crate) sync_rx: watch::Receiver<BundleSyncState>,
    pub(crate) tui_rx: watch::Receiver<Vec<SyncedTuiModule>>,
    pub(crate) bundles_rx: watch::Receiver<Option<Vec<BundleView>>>,
    pub(crate) jobs: FuturesUnordered<DaemonJob>,
}

impl TuiAppHost {
    pub fn new(
        client: Client,
        clipboard: Arc<dyn ClipboardProvider>,
        cache_dir: PathBuf,
        limits: SandboxLimits,
    ) -> Result<Self, String> {
        let engine = WasmTuiEngine::new(cache_dir, limits)?;
        let (stream_tx, stream_rx) = mpsc::unbounded_channel();
        let services = Arc::new(HostServices::new(
            client.clone(),
            clipboard,
            stream_tx.clone(),
        ));
        let conn_rx = client.connection_state();
        let sync_rx = client.sync_state();
        let tui_rx = client.tui_modules();
        let bundles_rx = client.bundles_stream();

        let mut host = Self {
            client,
            services,
            engine,
            router: Router::default(),
            daemon_screen: DaemonScreen::default(),
            empty_screen: EmptyWorkspaceScreen,
            palette: CommandPalette::default(),
            confirm: None,
            toast: ToastState::default(),
            daemon_page_open: false,
            stream_tx,
            stream_rx,
            conn_rx,
            sync_rx,
            tui_rx,
            bundles_rx,
            jobs: FuturesUnordered::new(),
        };
        let initial_tuis = host.client.current_tui_modules();
        host.sync_tui_modules(initial_tuis);
        host.refresh_daemon_status();
        Ok(host)
    }

    pub fn is_layer1_active(&self) -> bool {
        !self.client.connection_ready() || self.daemon_page_open
    }

    pub fn sync_tui_modules(&mut self, modules: Vec<SyncedTuiModule>) {
        self.services.set_tui_modules(modules.clone());
        self.router.sync_modules(&modules);
        self.refresh_daemon_status();
    }

    pub fn seed_topic(&self, topic: impl Into<String>, payload_json: impl Into<String>) {
        if let Ok(mut topics) = self.services.topics.lock() {
            topics.set(topic.into(), payload_json.into());
        }
    }

    fn refresh_daemon_status(&mut self) {
        let conn = self.client.current_connection_state();
        let sync = self.client.sync_state().borrow().clone();
        let tui_count = self.services.snapshot_tui_modules().len();
        self.daemon_screen
            .set_connection(self.client.url(), conn, sync, tui_count);
    }

    pub fn sync_from_client(&mut self) {
        let mut changed = false;
        if self.conn_rx.has_changed().unwrap_or(false) {
            let _ = self.conn_rx.borrow_and_update();
            changed = true;
        }
        if self.sync_rx.has_changed().unwrap_or(false) {
            let _ = self.sync_rx.borrow_and_update();
            changed = true;
        }
        if self.tui_rx.has_changed().unwrap_or(false) {
            let modules = self.tui_rx.borrow_and_update().clone();
            self.sync_tui_modules(modules);
        } else if changed {
            self.refresh_daemon_status();
        }
        if self.bundles_rx.has_changed().unwrap_or(false)
            && let Some(list) = self.bundles_rx.borrow_and_update().clone()
        {
            self.daemon_screen.set_bundles(list);
        }
    }

    pub async fn prepare_frame(&mut self, area: Rect) {
        self.sync_from_client();
        self.toast.prune(Instant::now());
        if !self.is_layer1_active() && self.router.has_modules() {
            let rects = ShellRects::compute(area);
            self.router
                .prepare_frame(&self.engine, &self.services, rects)
                .await;
            for (level, msg) in self.router.pending_toasts.drain(..) {
                self.toast.push(level, msg, Instant::now());
            }
        }
    }

    pub async fn drain_async(&mut self, area: Rect) {
        let rects = ShellRects::compute(area);
        let content_size = Size {
            width: rects.content.width.max(1),
            height: rects.content.height.max(1),
        };
        while let Ok(wake) = self.stream_rx.try_recv() {
            self.router
                .deliver_stream_event(
                    &self.engine,
                    &self.services,
                    wake.instance_id,
                    wake.sub_id,
                    wake.payload_json,
                    content_size,
                )
                .await;
        }
        while let Some(Some(job)) = futures::FutureExt::now_or_never(self.jobs.next()) {
            self.handle_job_result(job);
        }
    }

    pub async fn handle_input(&mut self, input: HostInput, area: Rect) -> bool {
        let rects = ShellRects::compute(area);
        let content_size = Size {
            width: rects.content.width.max(1),
            height: rects.content.height.max(1),
        };
        match input {
            HostInput::Resize(w, h) => {
                if !self.is_layer1_active() && self.router.has_modules() {
                    let r = ShellRects::compute(Rect::new(0, 0, w, h));
                    let sz = Size {
                        width: r.content.width.max(1),
                        height: r.content.height.max(1),
                    };
                    self.router
                        .dispatch_focused_event(
                            &self.engine,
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
                            &self.engine,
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
        }
    }

    async fn handle_mouse(
        &mut self,
        mouse: crossterm::event::MouseEvent,
        rects: ShellRects,
        content_size: Size,
    ) {
        let (col, row) = (mouse.column, mouse.row);
        let target_rect = if !self.router.modal_stack.is_empty() {
            rects.modal_inner
        } else if let Some(split) = &mut self.router.split {
            let (left_r, _, right_r) = ShellRects::split_panes(rects.content, split.left_pct);
            if right_r.contains((col, row).into()) {
                split.focus_right = true;
                right_r
            } else if left_r.contains((col, row).into()) {
                split.focus_right = false;
                left_r
            } else {
                return;
            }
        } else {
            rects.content
        };
        if !target_rect.contains((col, row).into()) {
            return;
        }
        if let Some(sdk_mouse) = to_sdk_mouse(&mouse, col - target_rect.x, row - target_rect.y) {
            self.router
                .dispatch_focused_event(
                    &self.engine,
                    &self.services,
                    TuiEvent::Mouse(sdk_mouse),
                    content_size,
                )
                .await;
        }
    }

    async fn handle_key(
        &mut self,
        key: crossterm::event::KeyEvent,
        rects: ShellRects,
        content_size: Size,
    ) -> bool {
        if let Some(l0) = match_l0(&key) {
            return self.handle_l0(l0, key, content_size).await;
        }
        if let Some(dialog) = &mut self.confirm {
            if dialog.handle_key(key).is_some() {
                self.confirm = None;
            }
            return false;
        }
        if self.palette.is_open() {
            if let Some(action) = self.palette.handle_key(key) {
                self.run_palette_action(action, rects, content_size).await;
            }
            return false;
        }
        if self.is_layer1_active() {
            let act = self
                .daemon_screen
                .handle_key(key, self.client.connection_ready());
            return self.apply_daemon_action(act);
        }
        if !self.router.has_modules() {
            match self.empty_screen.handle_key(key) {
                EmptyAction::OpenDaemonScreen => self.open_daemon_screen(),
                EmptyAction::Quit => return true,
                EmptyAction::None => {}
            }
            return false;
        }

        if let Some(shortcut) = match_l1_shortcut(
            &key,
            self.router.active_capturing_text_input(),
            self.router.active_is_faulted(),
            self.router.split.is_some(),
            !self.router.modal_stack.is_empty(),
        ) {
            match shortcut {
                L1HostShortcut::ReloadFaulted => {
                    self.router
                        .reload_focused(&self.engine, &self.services, rects)
                        .await;
                }
                L1HostShortcut::ToggleSplitFocus => self.router.toggle_split_focus(),
                L1HostShortcut::NextTab => {
                    self.router
                        .cycle_page(&self.engine, &self.services, true, content_size)
                        .await;
                }
                L1HostShortcut::PrevTab => {
                    self.router
                        .cycle_page(&self.engine, &self.services, false, content_size)
                        .await;
                }
            }
            return false;
        }

        if let Some(sdk_key) = to_sdk_key(&key) {
            self.router
                .dispatch_focused_event(
                    &self.engine,
                    &self.services,
                    TuiEvent::Key(sdk_key),
                    content_size,
                )
                .await;
        }
        false
    }

    async fn handle_l0(
        &mut self,
        l0: L0Action,
        raw_key: crossterm::event::KeyEvent,
        content_size: Size,
    ) -> bool {
        match l0 {
            L0Action::Quit => return true,
            L0Action::ToggleDaemonScreen => {
                if self.is_layer1_active() {
                    if self.client.connection_ready() {
                        self.daemon_page_open = false;
                    }
                } else {
                    self.open_daemon_screen();
                }
            }
            L0Action::TogglePalette => {
                if !self.is_layer1_active() && self.router.has_modules() {
                    if self.palette.is_open() {
                        self.palette.close();
                    } else {
                        self.palette.open(self.router.build_palette_entries());
                    }
                }
            }
            L0Action::NextRoute | L0Action::PrevRoute => {
                if !self.is_layer1_active()
                    && !self.palette.is_open()
                    && self.confirm.is_none()
                    && self.router.has_modules()
                {
                    self.router
                        .cycle_page(
                            &self.engine,
                            &self.services,
                            l0 == L0Action::NextRoute,
                            content_size,
                        )
                        .await;
                }
            }
            L0Action::SelectRouteIndex(idx) => {
                if !self.is_layer1_active()
                    && !self.palette.is_open()
                    && self.confirm.is_none()
                    && self.router.has_modules()
                {
                    self.router
                        .select_page_index(&self.engine, &self.services, idx, content_size)
                        .await;
                }
            }
            L0Action::Escape => {
                if self.confirm.take().is_some() {
                    return false;
                }
                if self.palette.is_open() {
                    self.palette.close();
                    return false;
                }
                if self.is_layer1_active() {
                    let act = self
                        .daemon_screen
                        .handle_key(raw_key, self.client.connection_ready());
                    return self.apply_daemon_action(act);
                }
                if self.router.close_modal() {
                    return false;
                }
                if self.router.has_modules()
                    && let Some(sdk_key) = to_sdk_key(&raw_key)
                {
                    self.router
                        .dispatch_focused_event(
                            &self.engine,
                            &self.services,
                            TuiEvent::Key(sdk_key),
                            content_size,
                        )
                        .await;
                }
            }
        }
        false
    }

    async fn run_palette_action(
        &mut self,
        action: PaletteAction,
        rects: ShellRects,
        content_size: Size,
    ) {
        match action {
            PaletteAction::Navigate(id) => {
                self.router
                    .navigate(&self.engine, &self.services, id, None, content_size)
                    .await;
            }
            PaletteAction::OpenModal(id) => {
                let modal_size = Size {
                    width: rects.modal_inner.width.max(1),
                    height: rects.modal_inner.height.max(1),
                };
                self.router
                    .open_modal(
                        &self.engine,
                        &self.services,
                        id,
                        None,
                        modal_size,
                        content_size,
                    )
                    .await;
            }
            PaletteAction::OpenDaemonScreen => self.open_daemon_screen(),
            PaletteAction::CloseSplit => self.router.close_split(),
            PaletteAction::GoBack => {
                self.router
                    .go_back(&self.engine, &self.services, content_size)
                    .await;
            }
        }
    }

    fn open_daemon_screen(&mut self) {
        self.daemon_page_open = true;
        self.palette.close();
        self.refresh_daemon_status();
        if self.client.connection_ready() {
            self.enqueue_refresh_bundles();
        }
    }
}
