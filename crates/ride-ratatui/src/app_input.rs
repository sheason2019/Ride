//! Input dispatch, L0/L1/L2 routing, mouse hit-testing, and palette actions for [`TuiAppHost`].

use crate::types::Size;

use crate::screens::EmptyAction;
use crate::shell::{
    L0Action, L1HostShortcut, PaletteAction, ShellRects, match_l0, match_l1_shortcut,
};

use super::TuiAppHost;

impl TuiAppHost {
    pub(crate) async fn handle_mouse(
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
        self.router
            .dispatch_focused_mouse(
                &self.registry,
                &self.services,
                &mouse,
                col - target_rect.x,
                row - target_rect.y,
                content_size,
            )
            .await;
    }

    pub(crate) async fn handle_key(
        &mut self,
        key: crossterm::event::KeyEvent,
        rects: ShellRects,
        content_size: Size,
    ) -> bool {
        let l0 = match_l0(&key);
        if matches!(l0, Some(L0Action::Quit)) {
            return true;
        }
        if let Some(req) = self.pending_permissions.first().cloned() {
            use crossterm::event::KeyCode;
            use ride_kernel::RuntimeApprovalDecision;
            let decision = match key.code {
                KeyCode::Char('1') | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    Some(RuntimeApprovalDecision::AllowOnce)
                }
                KeyCode::Char('2') | KeyCode::Char('a') | KeyCode::Char('A') => {
                    Some(RuntimeApprovalDecision::AllowAlways)
                }
                KeyCode::Char('3') | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    Some(RuntimeApprovalDecision::DenyOnce)
                }
                KeyCode::Char('4') | KeyCode::Char('d') | KeyCode::Char('D') => {
                    Some(RuntimeApprovalDecision::DenyAlways)
                }
                _ => None,
            };
            if let Some(decision) = decision {
                let peer = self.peer.clone();
                let req_id = req.request_id.clone();
                self.pending_permissions.retain(|r| r.request_id != req_id);
                self.jobs.push(Box::pin(async move {
                    match peer.resolve_permission(&req_id, decision).await {
                        Ok(_) => super::central::CentralJobResult::PermissionResolved(Ok(())),
                        Err(err) => {
                            let refreshed = peer.permissions_pending().await.ok();
                            super::central::CentralJobResult::PermissionResolved(Err((
                                err.to_string(),
                                req,
                                refreshed,
                            )))
                        }
                    }
                }));
            }
            return false;
        }
        if let Some(l0) = l0 {
            return self.handle_l0(l0, key, content_size).await;
        }
        if self.palette.is_open() {
            if let Some(action) = self.palette.handle_key(key) {
                self.run_palette_action(action, rects, content_size).await;
            }
            return false;
        }
        if self.is_layer1_active() {
            self.central_screen
                .set_has_available_routes(self.router.has_modules());
            let act = self
                .central_screen
                .handle_key(key, self.peer.connection_ready());
            return self.apply_central_action(act);
        }
        if !self.router.has_modules() {
            match self.empty_screen.handle_key(key) {
                EmptyAction::OpenCentralScreen => self.open_central_screen(),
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
                        .reload_focused(&self.peer, &self.registry, &self.services, rects)
                        .await;
                }
                L1HostShortcut::ToggleSplitFocus => self.router.toggle_split_focus(),
                L1HostShortcut::NextTab => {
                    self.router
                        .cycle_page(&self.registry, &self.services, true, content_size)
                        .await;
                }
                L1HostShortcut::PrevTab => {
                    self.router
                        .cycle_page(&self.registry, &self.services, false, content_size)
                        .await;
                }
            }
            return false;
        }

        self.router
            .dispatch_focused_key(&self.registry, &self.services, &key, content_size)
            .await;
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
            L0Action::ToggleCentralScreen => {
                if self.is_layer1_active() {
                    if self.peer.connection_ready() {
                        self.enter_workspace();
                    }
                } else {
                    self.open_central_screen();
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
                if !self.is_layer1_active() && !self.palette.is_open() && self.router.has_modules()
                {
                    self.router
                        .cycle_page(
                            &self.registry,
                            &self.services,
                            l0 == L0Action::NextRoute,
                            content_size,
                        )
                        .await;
                }
            }
            L0Action::SelectRouteIndex(idx) => {
                if !self.is_layer1_active() && !self.palette.is_open() && self.router.has_modules()
                {
                    self.router
                        .select_page_index(&self.registry, &self.services, idx, content_size)
                        .await;
                }
            }
            L0Action::Escape => {
                if self.palette.is_open() {
                    self.palette.close();
                    return false;
                }
                if self.is_layer1_active() {
                    self.central_screen
                        .set_has_available_routes(self.router.has_modules());
                    let act = self
                        .central_screen
                        .handle_key(raw_key, self.peer.connection_ready());
                    return self.apply_central_action(act);
                }
                if !self.router.modal_stack.is_empty() {
                    let depth_before = self.router.modal_stack.len();
                    let handled = self
                        .router
                        .dispatch_focused_key(
                            &self.registry,
                            &self.services,
                            &raw_key,
                            content_size,
                        )
                        .await;
                    if !handled && self.router.modal_stack.len() == depth_before {
                        self.router.close_modal();
                    }
                    return false;
                }
                if !self.router.has_modules() {
                    self.open_central_screen();
                    return false;
                }
                if self.router.has_modules() {
                    self.router
                        .dispatch_focused_key(
                            &self.registry,
                            &self.services,
                            &raw_key,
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
                    .navigate(&self.registry, &self.services, id, None, content_size)
                    .await;
            }
            PaletteAction::OpenModal(id) => {
                let modal_size = Size {
                    width: rects.modal_inner.width.max(1),
                    height: rects.modal_inner.height.max(1),
                };
                self.router
                    .open_modal(
                        &self.registry,
                        &self.services,
                        id,
                        None,
                        modal_size,
                        content_size,
                    )
                    .await;
            }
            PaletteAction::OpenCentralScreen => self.open_central_screen(),
            PaletteAction::CloseSplit => self.router.close_split(),
            PaletteAction::GoBack => {
                self.router
                    .go_back(&self.registry, &self.services, content_size)
                    .await;
            }
        }
    }
}
