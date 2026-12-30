//! Input dispatch, L0/L1/L2 routing, and mouse hit-testing for [`TuiAppHost`].

use crate::types::Size;

use crossterm::event::{MouseButton, MouseEventKind};
use ride_kernel::RuntimeApprovalDecision;

use crate::engine::HostMouseHit;
use crate::screens::EmptyAction;
use crate::shell::{L0Action, L1HostShortcut, ShellRects, match_l0, match_l1_shortcut};

use super::TuiAppHost;

impl TuiAppHost {
    fn resolve_first_permission(&mut self, decision: RuntimeApprovalDecision) {
        let Some(req) = self.pending_permissions.first().cloned() else {
            return;
        };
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

    fn open_settings_for_first_permission(&mut self) {
        let Some(req) = self.pending_permissions.first().cloned() else {
            return;
        };
        self.resolve_first_permission(RuntimeApprovalDecision::DenyOnce);
        self.open_module_detail_screen(&req.caller, Some(&req.permission));
    }

    fn close_tab_and_fallback(&mut self, idx: usize) {
        if self.router.close_tab(idx) && self.router.tabs.is_empty() {
            self.open_central_screen();
        }
    }

    pub(crate) async fn handle_mouse(
        &mut self,
        mouse: crossterm::event::MouseEvent,
        rects: ShellRects,
        content_size: Size,
    ) -> bool {
        let (col, row) = (mouse.column, mouse.row);
        self.mouse_pos = Some((col, row));
        let is_left_down = matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left));

        // 1. Runtime PendingPermissionModal absorbs all mouse events.
        if !self.pending_permissions.is_empty() {
            if is_left_down {
                match self.perm_hits.hit_test(col, row) {
                    HostMouseHit::ModalDismiss => {
                        self.resolve_first_permission(RuntimeApprovalDecision::DenyOnce);
                    }
                    HostMouseHit::Target(id) => match id.as_str() {
                        "perm:allow-once" => {
                            self.resolve_first_permission(RuntimeApprovalDecision::AllowOnce);
                        }
                        "perm:allow-always" => {
                            self.resolve_first_permission(RuntimeApprovalDecision::AllowAlways);
                        }
                        "perm:deny-once" => {
                            self.resolve_first_permission(RuntimeApprovalDecision::DenyOnce);
                        }
                        "perm:deny-always" => {
                            self.resolve_first_permission(RuntimeApprovalDecision::DenyAlways);
                        }
                        "perm:open-settings" => {
                            self.open_settings_for_first_permission();
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            return false;
        }

        // 2. Always-visible host top tab strip (preempts Layer 1, EmptyWorkspace, & guest modals).
        if matches!(mouse.kind, MouseEventKind::Up(_)) {
            self.dragging_split_divider = false;
        }
        if let Some(quit) = self
            .handle_tab_strip_mouse(mouse, rects, content_size)
            .await
        {
            return quit;
        }

        // 4. Layer 1 CentralScreen (List / Detail / Module / Panel modals).
        if self.is_layer1_active() {
            let act = self
                .central_screen
                .handle_mouse(mouse, self.peer.connection_ready());
            return self.apply_central_action(act);
        }

        // 5. EmptyWorkspaceScreen (0 TUI routes).
        if !self.router.has_modules() {
            match self.empty_screen.handle_mouse(mouse) {
                EmptyAction::OpenCentralScreen => self.open_central_screen(),
                EmptyAction::Quit => return true,
                EmptyAction::None => {}
            }
            return false;
        }

        // 6. Layer 2 Guest Modal stack: outside click or "Esc 关闭" dismisses immediately.
        if !self.router.active_modals().is_empty() {
            if is_left_down {
                let in_outer = rects.modal_outer.contains((col, row).into());
                let esc_hit = rects.modal_close_rect().contains((col, row).into());
                if !in_outer || esc_hit {
                    self.router.close_modal();
                    return false;
                }
            }
            if rects.modal_inner.contains((col, row).into()) {
                self.router
                    .dispatch_focused_mouse(
                        &self.registry,
                        &mouse,
                        col - rects.modal_inner.x,
                        row - rects.modal_inner.y,
                        content_size,
                    )
                    .await;
            }
            return false;
        }

        // 7. Interactive fault pane actions.
        if self.router.active_is_faulted() {
            self.handle_fault_mouse(col, row, is_left_down, rects).await;
            return false;
        }

        // 8. Split divider drag / pane dispatch.
        if self.dragging_split_divider
            && matches!(mouse.kind, MouseEventKind::Drag(MouseButton::Left))
        {
            if let Some(split) = &mut self.router.split
                && rects.content.width > 0
            {
                let rel = col.saturating_sub(rects.content.x) as u32;
                split.left_pct = ((rel * 100) / rects.content.width as u32).clamp(20, 80) as u16;
            }
            return false;
        }

        let (target_rect, target_route) = if let Some(split) = &mut self.router.split {
            let (left_r, div_r, right_r) = ShellRects::split_panes(rects.content, split.left_pct);
            if is_left_down && div_r.contains((col, row).into()) {
                self.dragging_split_divider = true;
                return false;
            }
            if right_r.contains((col, row).into()) {
                if is_left_down {
                    split.focus_right = true;
                }
                (right_r, Some(split.right.clone()))
            } else if left_r.contains((col, row).into()) {
                if is_left_down {
                    split.focus_right = false;
                }
                (left_r, Some(split.left.clone()))
            } else {
                return false;
            }
        } else {
            (rects.content, None)
        };
        if !target_rect.contains((col, row).into()) {
            return false;
        }
        if let Some(route_id) = target_route {
            self.router
                .dispatch_mouse_to_route(
                    &self.registry,
                    &route_id,
                    &mouse,
                    (col - target_rect.x, row - target_rect.y),
                    content_size,
                )
                .await;
        } else {
            self.router
                .dispatch_focused_mouse(
                    &self.registry,
                    &mouse,
                    col - target_rect.x,
                    row - target_rect.y,
                    content_size,
                )
                .await;
        }
        false
    }

    async fn handle_fault_mouse(
        &mut self,
        col: u16,
        row: u16,
        is_left_down: bool,
        rects: ShellRects,
    ) {
        if !is_left_down {
            return;
        }
        if let HostMouseHit::Target(id) = self.fault_hits.hit_test(col, row) {
            match id.as_str() {
                "fault:reload" => {
                    self.router
                        .reload_focused(&self.peer, &self.registry, rects)
                        .await;
                }
                "fault:close" => {
                    if let Some(idx) = self.router.active_tab {
                        self.close_tab_and_fallback(idx);
                    }
                }
                _ => {}
            }
        }
    }

    async fn handle_tab_strip_mouse(
        &mut self,
        mouse: crossterm::event::MouseEvent,
        rects: ShellRects,
        content_size: Size,
    ) -> Option<bool> {
        let (col, row) = (mouse.column, mouse.row);
        if !rects.top_bar.contains((col, row).into()) {
            return None;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Middle) => {
                if let HostMouseHit::Target(id) = self.top_bar_hits.hit_test(col, row)
                    && let Some(idx_str) = id
                        .strip_prefix("chrome:tab:")
                        .or_else(|| id.strip_prefix("chrome:tab-close:"))
                    && let Ok(idx) = idx_str.parse::<usize>()
                {
                    self.close_tab_and_fallback(idx);
                }
                Some(false)
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let HostMouseHit::Target(id) = self.top_bar_hits.hit_test(col, row) {
                    if id == "chrome:central" {
                        self.open_central_screen();
                    } else if let Some(idx_str) = id.strip_prefix("chrome:tab-close:")
                        && let Ok(idx) = idx_str.parse::<usize>()
                    {
                        self.close_tab_and_fallback(idx);
                    } else if let Some(idx_str) = id.strip_prefix("chrome:tab:")
                        && let Ok(idx) = idx_str.parse::<usize>()
                        && self.peer.connection_ready()
                    {
                        self.central_page_open = false;
                        self.router
                            .activate_tab_index(&self.registry, idx, content_size)
                            .await;
                    }
                }
                Some(false)
            }
            _ => None,
        }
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
        if !self.pending_permissions.is_empty() {
            use crossterm::event::KeyCode;
            match key.code {
                KeyCode::Char('1') | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.resolve_first_permission(RuntimeApprovalDecision::AllowOnce);
                }
                KeyCode::Char('2') | KeyCode::Char('a') | KeyCode::Char('A') => {
                    self.resolve_first_permission(RuntimeApprovalDecision::AllowAlways);
                }
                KeyCode::Char('3') | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.resolve_first_permission(RuntimeApprovalDecision::DenyOnce);
                }
                KeyCode::Char('4') | KeyCode::Char('d') | KeyCode::Char('D') => {
                    self.resolve_first_permission(RuntimeApprovalDecision::DenyAlways);
                }
                KeyCode::Char('5') | KeyCode::Char('s') | KeyCode::Char('S') => {
                    self.open_settings_for_first_permission();
                }
                _ => {}
            }
            return false;
        }
        if key
            .modifiers
            .contains(crossterm::event::KeyModifiers::CONTROL)
            && matches!(key.code, crossterm::event::KeyCode::Char('p' | 'P'))
            && let Some((guide, ts)) = self.last_permission_guide.clone()
            && ts.elapsed() < std::time::Duration::from_secs(30)
        {
            self.last_permission_guide = None;
            self.open_module_detail_screen(&guide.caller, Some(&guide.permission));
            return false;
        }
        if let Some(l0) = l0 {
            return self.handle_l0(l0, key, content_size).await;
        }
        if self.is_layer1_active() {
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
            self.router.active_is_busy(),
            self.router.split.is_some(),
            !self.router.active_modals().is_empty(),
        ) {
            match shortcut {
                L1HostShortcut::ReloadFaulted => {
                    self.router
                        .reload_focused(&self.peer, &self.registry, rects)
                        .await;
                }
                L1HostShortcut::CloseActiveTab => {
                    if let Some(idx) = self.router.active_tab {
                        self.close_tab_and_fallback(idx);
                    }
                }
                L1HostShortcut::ToggleSplitFocus => self.router.toggle_split_focus(),
                L1HostShortcut::NextTab => {
                    self.router
                        .cycle_page(&self.registry, true, content_size)
                        .await;
                }
                L1HostShortcut::PrevTab => {
                    self.router
                        .cycle_page(&self.registry, false, content_size)
                        .await;
                }
            }
            return false;
        }

        self.router
            .dispatch_focused_key(&self.registry, &key, content_size)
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
            L0Action::CloseActiveTab => {
                if !self.is_layer1_active()
                    && let Some(idx) = self.router.active_tab
                {
                    self.close_tab_and_fallback(idx);
                }
            }
            L0Action::NextRoute | L0Action::PrevRoute => {
                self.cycle_tab_ring(l0 == L0Action::NextRoute, content_size)
                    .await;
            }
            L0Action::SelectRouteIndex(idx) => {
                if self.peer.connection_ready() && self.router.has_modules() {
                    self.central_page_open = false;
                    self.router
                        .select_or_open_slot_index(&self.registry, idx, content_size)
                        .await;
                }
            }
            L0Action::Escape => {
                if self.is_layer1_active() {
                    let act = self
                        .central_screen
                        .handle_key(raw_key, self.peer.connection_ready());
                    return self.apply_central_action(act);
                }
                if !self.router.active_modals().is_empty() {
                    let top_stuck = self
                        .router
                        .active_modals()
                        .last()
                        .is_some_and(|m| m.is_busy() || m.is_faulted());
                    if top_stuck {
                        self.router.close_modal();
                        return false;
                    }
                    let depth_before = self.router.active_modals().len();
                    let handled = self
                        .router
                        .dispatch_focused_key(&self.registry, &raw_key, content_size)
                        .await;
                    if !handled && self.router.active_modals().len() == depth_before {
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
                        .dispatch_focused_key(&self.registry, &raw_key, content_size)
                        .await;
                }
            }
        }
        false
    }

    async fn cycle_tab_ring(&mut self, forward: bool, content_size: Size) {
        if !self.peer.connection_ready() || !self.router.has_modules() {
            return;
        }
        if self.is_layer1_active() {
            if self.router.tabs.is_empty() {
                self.enter_workspace();
            } else {
                let idx = if forward {
                    0
                } else {
                    self.router.tabs.len() - 1
                };
                self.central_page_open = false;
                self.router
                    .activate_tab_index(&self.registry, idx, content_size)
                    .await;
            }
            return;
        }
        let Some(idx) = self.router.active_tab else {
            self.open_central_screen();
            return;
        };
        let len = self.router.tabs.len();
        if forward && idx + 1 < len {
            self.router
                .activate_tab_index(&self.registry, idx + 1, content_size)
                .await;
        } else if !forward && idx > 0 {
            self.router
                .activate_tab_index(&self.registry, idx - 1, content_size)
                .await;
        } else {
            self.open_central_screen();
        }
    }
}
