//! Async WASM execution, Keep-Alive mount/activate/deactivate, Modal Stack,
//! Split Pane dispatch, Topic fan-out, and isolated fault recovery.

use std::sync::Arc;

use crate::types::{LogLevel, MountInfo, RouteMode, Size, UiEvent};
use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::layout::Rect;

use crate::engine::{SurfaceLayout, SurfaceTheme};
use crate::runtime::{RouterCommand, TuiRouteRegistry};

use super::chrome::ShellRects;
use super::router::{RegisteredRoute, RouteId, RouteSlot, Router, SlotState, WorkspaceTab};
use super::router_cmds::{
    poll_slot_in_flight, prepare_slot_layout, send_dom_key_to_slot, send_dom_mouse_to_slot,
    send_dom_paste_to_slot, send_event_to_slot,
};

impl Router {
    pub async fn mount_slot(
        registry: &Arc<TuiRouteRegistry>,
        route: RegisteredRoute,
        mode: RouteMode,
        size: Size,
        params_json: Option<String>,
    ) -> (RouteSlot, Vec<RouterCommand>) {
        let size = Size {
            width: size.width.max(1),
            height: size.height.max(1),
        };
        let wasm = registry.mount_view(&route.entry);
        if let Ok(mut dom) = wasm.session.dom.lock() {
            dom.viewport = Rect::new(0, 0, size.width, size.height);
        }
        let mut slot = RouteSlot {
            route: route.clone(),
            mode,
            last_size: size,
            state: SlotState::Running {
                wasm,
                layout: Box::new(SurfaceLayout::default()),
                cursor: None,
                last_area: Rect::new(0, 0, size.width, size.height),
                in_flight: None,
            },
            params_json: params_json.clone(),
            needs_remount: false,
        };
        let mount_ev = UiEvent::Mount(MountInfo {
            route_path: route.id.path,
            params_json,
            mode,
            size,
        });
        let (_, cmds) = send_event_to_slot(&mut slot, mount_ev, false).await;
        (slot, cmds)
    }

    pub fn ensure_default_tab(&mut self) -> bool {
        if !self.tabs.is_empty() {
            if self.active_tab.is_none() {
                self.active_tab = Some(0);
            }
            return true;
        }
        let Some(def) = self.default_page_id() else {
            return false;
        };
        self.tabs.push(WorkspaceTab {
            entry_id: def.clone(),
            active_page: def,
            history: Vec::new(),
            modal_stack: Vec::new(),
            opener: None,
        });
        self.active_tab = Some(0);
        true
    }

    pub async fn activate_tab_index(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        idx: usize,
        content_size: Size,
    ) {
        if idx >= self.tabs.len() {
            return;
        }
        if self.active_tab == Some(idx) {
            return;
        }
        if let Some(prev_page) = self.active_page_id().cloned() {
            let prev_deferred = self.deferred_upgrades.contains_key(&prev_page);
            if let Some(prev_slot) = self.keep_alive.get_mut(&prev_page) {
                let (_, cmds) =
                    send_event_to_slot(prev_slot, UiEvent::Deactivate, prev_deferred).await;
                self.apply_commands(registry, cmds, content_size, 0).await;
            }
        }
        self.split = None;
        self.active_tab = Some(idx);
        let target = self.tabs[idx].active_page.clone();
        let target_deferred = self.deferred_upgrades.contains_key(&target);
        let cmds = if let Some(existing) = self.keep_alive.get_mut(&target) {
            if let SlotState::Running { layout, .. } = &mut existing.state {
                layout.invalidate();
            }
            send_event_to_slot(existing, UiEvent::Activate(None), target_deferred)
                .await
                .1
        } else if let Some(route) = self.find_route(&target).cloned() {
            let (slot, cmds) =
                Self::mount_slot(registry, route, RouteMode::Page, content_size, None).await;
            self.keep_alive.insert(target, slot);
            cmds
        } else {
            Vec::new()
        };
        self.apply_commands(registry, cmds, content_size, 0).await;
    }

    pub async fn open_or_focus_tab(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        target: RouteId,
        content_size: Size,
    ) {
        if let Some(existing_idx) = self.tabs.iter().position(|t| t.active_page == target) {
            self.activate_tab_index(registry, existing_idx, content_size)
                .await;
            return;
        }
        let Some(route) = self.find_route(&target).cloned() else {
            self.pending_toasts.push((
                LogLevel::Warn,
                format!("未找到路由：{}", target.canonical_path()),
            ));
            return;
        };
        if let Some(prev_page) = self.active_page_id().cloned() {
            let prev_deferred = self.deferred_upgrades.contains_key(&prev_page);
            if let Some(prev_slot) = self.keep_alive.get_mut(&prev_page) {
                let (_, cmds) =
                    send_event_to_slot(prev_slot, UiEvent::Deactivate, prev_deferred).await;
                self.apply_commands(registry, cmds, content_size, 0).await;
            }
        }
        self.split = None;
        let opener = self.active_tab;
        let entry_id = self
            .owner_entry_for(&target)
            .unwrap_or_else(|| target.clone());
        let new_idx = self.tabs.len();
        self.tabs.push(WorkspaceTab {
            entry_id,
            active_page: target.clone(),
            history: Vec::new(),
            modal_stack: Vec::new(),
            opener,
        });
        self.active_tab = Some(new_idx);
        let target_deferred = self.deferred_upgrades.contains_key(&target);
        let cmds = if let Some(existing) = self.keep_alive.get_mut(&target) {
            if let SlotState::Running { layout, .. } = &mut existing.state {
                layout.invalidate();
            }
            send_event_to_slot(existing, UiEvent::Activate(None), target_deferred)
                .await
                .1
        } else {
            let (slot, cmds) =
                Self::mount_slot(registry, route, RouteMode::Page, content_size, None).await;
            self.keep_alive.insert(target, slot);
            cmds
        };
        self.apply_commands(registry, cmds, content_size, 0).await;
    }

    pub fn close_tab(&mut self, idx: usize) -> bool {
        if idx >= self.tabs.len() {
            return false;
        }
        let removed = self.tabs.remove(idx);
        if let Some(split) = &self.split
            && (split.left == removed.active_page
                || split.right == removed.active_page
                || self.active_tab == Some(idx))
        {
            self.split = None;
        }
        let removed_opener = removed.opener.filter(|&ro| ro != idx);
        for tab in &mut self.tabs {
            tab.opener = match tab.opener {
                Some(op) if op == idx => {
                    removed_opener.map(|ro| if ro > idx { ro - 1 } else { ro })
                }
                Some(op) if op > idx => Some(op - 1),
                other => other,
            };
        }
        if self.tabs.is_empty() {
            self.active_tab = None;
        } else if let Some(active) = self.active_tab {
            if active == idx {
                let preferred = removed_opener
                    .map(|op| if op > idx { op - 1 } else { op })
                    .filter(|&op| op < self.tabs.len());
                self.active_tab = Some(preferred.unwrap_or_else(|| idx.min(self.tabs.len() - 1)));
            } else if active > idx {
                self.active_tab = Some(active - 1);
            }
        }
        self.prune_unused_keep_alive();
        true
    }

    pub async fn navigate(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        target: RouteId,
        params_json: Option<String>,
        content_size: Size,
    ) {
        let Some(route) = self.find_route(&target).cloned() else {
            self.pending_toasts.push((
                LogLevel::Warn,
                format!("未找到路由：{}", target.canonical_path()),
            ));
            return;
        };
        self.split = None;
        if self.tabs.is_empty() {
            self.tabs.push(WorkspaceTab {
                entry_id: target.clone(),
                active_page: target.clone(),
                history: Vec::new(),
                modal_stack: Vec::new(),
                opener: None,
            });
            self.active_tab = Some(0);
        } else if let Some(tab) = self.active_tab_mut() {
            let prev = tab.active_page.clone();
            if prev != target {
                tab.history.push(prev.clone());
                if tab.history.len() > 64 {
                    tab.history.remove(0);
                }
                tab.active_page = target.clone();
                let prev_deferred = self.deferred_upgrades.contains_key(&prev);
                if let Some(prev_slot) = self.keep_alive.get_mut(&prev) {
                    let (_, cmds) =
                        send_event_to_slot(prev_slot, UiEvent::Deactivate, prev_deferred).await;
                    self.apply_commands(registry, cmds, content_size, 0).await;
                }
            }
        }
        let target_deferred = self.deferred_upgrades.contains_key(&target);
        let cmds = if let Some(existing) = self.keep_alive.get_mut(&target) {
            if let SlotState::Running { layout, .. } = &mut existing.state {
                layout.invalidate();
            }
            send_event_to_slot(existing, UiEvent::Activate(params_json), target_deferred)
                .await
                .1
        } else {
            let (slot, cmds) =
                Self::mount_slot(registry, route, RouteMode::Page, content_size, params_json).await;
            self.keep_alive.insert(target, slot);
            cmds
        };
        self.apply_commands(registry, cmds, content_size, 0).await;
    }

    pub async fn open_modal(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        target: RouteId,
        params_json: Option<String>,
        modal_size: Size,
        content_size: Size,
    ) {
        let Some(route) = self.find_route(&target).cloned() else {
            self.pending_toasts.push((
                LogLevel::Warn,
                format!("未找到弹窗路由：{}", target.canonical_path()),
            ));
            return;
        };
        if self.tabs.is_empty() && !self.ensure_default_tab() {
            return;
        }
        let (slot, cmds) =
            Self::mount_slot(registry, route, RouteMode::Modal, modal_size, params_json).await;
        if let Some(modals) = self.active_modals_mut() {
            modals.push(slot);
        }
        self.apply_commands(registry, cmds, content_size, 0).await;
    }

    pub fn close_modal(&mut self) -> bool {
        self.active_modals_mut().and_then(Vec::pop).is_some()
    }

    pub async fn go_back(&mut self, registry: &Arc<TuiRouteRegistry>, content_size: Size) {
        if self.close_modal() {
            return;
        }
        let popped = {
            let routes = &self.routes;
            self.active_tab
                .and_then(|idx| self.tabs.get_mut(idx))
                .and_then(|t| {
                    while let Some(prev) = t.history.pop() {
                        if routes.iter().any(|r| r.id == prev) {
                            return Some(prev);
                        }
                    }
                    None
                })
        };
        if let Some(prev) = popped {
            let current = self.active_page_id().cloned();
            if let Some(tab) = self.active_tab_mut() {
                tab.active_page = prev.clone();
            }
            if let Some(curr_id) = current {
                let curr_deferred = self.deferred_upgrades.contains_key(&curr_id);
                if let Some(curr_slot) = self.keep_alive.get_mut(&curr_id) {
                    let (_, cmds) =
                        send_event_to_slot(curr_slot, UiEvent::Deactivate, curr_deferred).await;
                    self.apply_commands(registry, cmds, content_size, 0).await;
                }
            }
            let prev_deferred = self.deferred_upgrades.contains_key(&prev);
            if let Some(prev_slot) = self.keep_alive.get_mut(&prev) {
                if let SlotState::Running { layout, .. } = &mut prev_slot.state {
                    layout.invalidate();
                }
                let (_, cmds) =
                    send_event_to_slot(prev_slot, UiEvent::Activate(None), prev_deferred).await;
                self.apply_commands(registry, cmds, content_size, 0).await;
            }
            return;
        }
        if let Some(curr) = self.active_page_id().cloned()
            && self
                .find_route(&curr)
                .is_some_and(|r| r.entry.spec.placement == crate::types::RoutePlacement::Hidden)
            && let Some(def) = self.default_page_id()
            && def != curr
        {
            self.navigate(registry, def, None, content_size).await;
            if let Some(tab) = self.active_tab_mut() {
                tab.history.pop();
            }
        }
    }

    pub async fn cycle_page(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        forward: bool,
        content_size: Size,
    ) {
        if self.tabs.is_empty() {
            return;
        }
        let len = self.tabs.len();
        let next = match self.active_tab {
            Some(idx) if forward => (idx + 1) % len,
            Some(idx) => (idx + len - 1) % len,
            None => 0,
        };
        self.activate_tab_index(registry, next, content_size).await;
    }

    pub async fn select_or_open_slot_index(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        idx: usize,
        content_size: Size,
    ) {
        let Some(target) = self.page_routes().get(idx).map(|r| r.id.clone()) else {
            return;
        };
        if let Some(tab_idx) = self
            .tabs
            .iter()
            .position(|t| t.active_page == target)
            .or_else(|| self.tabs.iter().position(|t| t.entry_id == target))
        {
            self.activate_tab_index(registry, tab_idx, content_size)
                .await;
        } else {
            self.open_or_focus_tab(registry, target, content_size).await;
        }
    }

    async fn resolve_route_after_restart(
        &mut self,
        peer: &ride_kernel::KernelRuntime,
        registry: &Arc<TuiRouteRegistry>,
        route: RegisteredRoute,
    ) -> RegisteredRoute {
        let old_instance = route.entry.instance_id;
        let mut rx = registry.watch();
        if let Err(err) = peer.restart_module(&route.id.id).await {
            self.pending_toasts
                .push((LogLevel::Error, format!("重启模块失败：{err}")));
            return route;
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if let Some(updated) = registry.snapshot_routes().into_iter().find(|r| {
                r.id == route.id.id && r.spec.path == route.id.path && r.instance_id != old_instance
            }) {
                self.sync_routes(registry, &peer.current_modules());
                return self
                    .find_route(&route.id)
                    .cloned()
                    .unwrap_or_else(|| RegisteredRoute {
                        entry: updated,
                        ..route
                    });
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return route;
            }
            if tokio::time::timeout(deadline - now, rx.changed())
                .await
                .is_err()
            {
                return route;
            }
        }
    }

    pub async fn reload_focused(
        &mut self,
        peer: &ride_kernel::KernelRuntime,
        registry: &Arc<TuiRouteRegistry>,
        rects: ShellRects,
    ) {
        if let Some(top) = self.active_modals().last() {
            let need_restart = top.is_faulted() || top.route.entry.tx.is_closed();
            let mut route = top.route.clone();
            if need_restart {
                route = self
                    .resolve_route_after_restart(peer, registry, route)
                    .await;
            }
            let size = Size {
                width: rects.modal_inner.width.max(1),
                height: rects.modal_inner.height.max(1),
            };
            let (fresh, cmds) =
                Self::mount_slot(registry, route, RouteMode::Modal, size, None).await;
            if let Some(top) = self.active_modals_mut().and_then(|m| m.last_mut()) {
                *top = fresh;
            }
            self.apply_commands(
                registry,
                cmds,
                Size {
                    width: rects.content.width,
                    height: rects.content.height,
                },
                0,
            )
            .await;
            return;
        }
        let Some(target) = self.focused_route_id().cloned() else {
            return;
        };
        let Some(mut route) = self.find_route(&target).cloned() else {
            return;
        };
        let need_restart = self
            .keep_alive
            .get(&target)
            .is_some_and(RouteSlot::is_faulted)
            || route.entry.tx.is_closed();
        if need_restart {
            route = self
                .resolve_route_after_restart(peer, registry, route)
                .await;
        }
        let (mode, size) = if let Some(split) = &self.split {
            let (left, _, right) = ShellRects::split_panes(rects.content, split.left_pct);
            let r = if split.focus_right { right } else { left };
            (
                RouteMode::SplitPane,
                Size {
                    width: r.width.max(1),
                    height: r.height.max(1),
                },
            )
        } else {
            (
                RouteMode::Page,
                Size {
                    width: rects.content.width.max(1),
                    height: rects.content.height.max(1),
                },
            )
        };
        let (fresh, cmds) = Self::mount_slot(registry, route, mode, size, None).await;
        self.keep_alive.insert(target, fresh);
        self.apply_commands(
            registry,
            cmds,
            Size {
                width: rects.content.width,
                height: rects.content.height,
            },
            0,
        )
        .await;
    }

    pub async fn dispatch_focused_event(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        ev: UiEvent,
        content_size: Size,
    ) -> bool {
        let (handled, cmds) = if let Some(top) = self
            .active_tab
            .and_then(|idx| self.tabs.get_mut(idx))
            .and_then(|t| t.modal_stack.last_mut())
        {
            let deferred = self.deferred_upgrades.contains_key(&top.route.id);
            send_event_to_slot(top, ev, deferred).await
        } else if let Some(target) = self.focused_route_id().cloned() {
            let deferred = self.deferred_upgrades.contains_key(&target);
            if let Some(slot) = self.keep_alive.get_mut(&target) {
                send_event_to_slot(slot, ev, deferred).await
            } else {
                (false, Vec::new())
            }
        } else {
            (false, Vec::new())
        };
        self.apply_commands(registry, cmds, content_size, 0).await;
        handled
    }

    pub async fn dispatch_focused_key(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        key: &KeyEvent,
        content_size: Size,
    ) -> bool {
        let (handled, cmds) = if let Some(top) = self
            .active_tab
            .and_then(|idx| self.tabs.get_mut(idx))
            .and_then(|t| t.modal_stack.last_mut())
        {
            let deferred = self.deferred_upgrades.contains_key(&top.route.id);
            send_dom_key_to_slot(top, key, deferred).await
        } else if let Some(target) = self.focused_route_id().cloned() {
            let deferred = self.deferred_upgrades.contains_key(&target);
            if let Some(slot) = self.keep_alive.get_mut(&target) {
                send_dom_key_to_slot(slot, key, deferred).await
            } else {
                (false, Vec::new())
            }
        } else {
            (false, Vec::new())
        };
        self.apply_commands(registry, cmds, content_size, 0).await;
        handled
    }

    pub async fn dispatch_focused_paste(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        text: String,
        content_size: Size,
    ) -> bool {
        let (handled, cmds) = if let Some(top) = self
            .active_tab
            .and_then(|idx| self.tabs.get_mut(idx))
            .and_then(|t| t.modal_stack.last_mut())
        {
            let deferred = self.deferred_upgrades.contains_key(&top.route.id);
            send_dom_paste_to_slot(top, text, deferred).await
        } else if let Some(target) = self.focused_route_id().cloned() {
            let deferred = self.deferred_upgrades.contains_key(&target);
            if let Some(slot) = self.keep_alive.get_mut(&target) {
                send_dom_paste_to_slot(slot, text, deferred).await
            } else {
                (false, Vec::new())
            }
        } else {
            (false, Vec::new())
        };
        self.apply_commands(registry, cmds, content_size, 0).await;
        handled
    }

    pub async fn dispatch_focused_mouse(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        mouse: &MouseEvent,
        rel_x: u16,
        rel_y: u16,
        content_size: Size,
    ) -> bool {
        let (handled, cmds) = if let Some(top) = self
            .active_tab
            .and_then(|idx| self.tabs.get_mut(idx))
            .and_then(|t| t.modal_stack.last_mut())
        {
            let deferred = self.deferred_upgrades.contains_key(&top.route.id);
            send_dom_mouse_to_slot(top, mouse, rel_x, rel_y, deferred).await
        } else if let Some(target) = self.focused_route_id().cloned() {
            let deferred = self.deferred_upgrades.contains_key(&target);
            if let Some(slot) = self.keep_alive.get_mut(&target) {
                send_dom_mouse_to_slot(slot, mouse, rel_x, rel_y, deferred).await
            } else {
                (false, Vec::new())
            }
        } else {
            (false, Vec::new())
        };
        self.apply_commands(registry, cmds, content_size, 0).await;
        handled
    }

    pub async fn dispatch_mouse_to_route(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        target: &RouteId,
        mouse: &MouseEvent,
        (rel_x, rel_y): (u16, u16),
        content_size: Size,
    ) -> bool {
        let deferred = self.deferred_upgrades.contains_key(target);
        let (handled, cmds) = if let Some(slot) = self.keep_alive.get_mut(target) {
            send_dom_mouse_to_slot(slot, mouse, rel_x, rel_y, deferred).await
        } else {
            (false, Vec::new())
        };
        self.apply_commands(registry, cmds, content_size, 0).await;
        handled
    }

    pub fn poll_all_in_flight(&mut self) -> Vec<RouterCommand> {
        let mut cmds = Vec::new();
        for slot in self.keep_alive.values_mut() {
            let (_, c) = poll_slot_in_flight(slot);
            cmds.extend(c);
        }
        for tab in &mut self.tabs {
            for slot in &mut tab.modal_stack {
                let (_, c) = poll_slot_in_flight(slot);
                cmds.extend(c);
            }
        }
        cmds
    }

    pub async fn prepare_frame(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        rects: ShellRects,
        theme: &SurfaceTheme,
    ) {
        let mut cmds = self.poll_all_in_flight();
        self.flush_deferred_upgrades();
        let content_size = Size {
            width: rects.content.width.max(1),
            height: rects.content.height.max(1),
        };
        cmds.extend(registry.take_global_commands());
        self.remount_flagged_modals(registry, rects, &mut cmds)
            .await;
        self.render_visible_slots(registry, rects, theme, &mut cmds)
            .await;
        if !self.deferred_upgrades.is_empty() {
            let before = self.deferred_upgrades.len();
            self.flush_deferred_upgrades();
            if self.deferred_upgrades.len() < before {
                self.remount_flagged_modals(registry, rects, &mut cmds)
                    .await;
                self.render_visible_slots(registry, rects, theme, &mut cmds)
                    .await;
            }
        }
        self.apply_commands(registry, cmds, content_size, 0).await;
    }

    async fn remount_flagged_modals(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        rects: ShellRects,
        cmds: &mut Vec<RouterCommand>,
    ) {
        for tab in &mut self.tabs {
            for slot in &mut tab.modal_stack {
                if slot.needs_remount {
                    let modal_size = Size {
                        width: rects.modal_inner.width.max(1),
                        height: rects.modal_inner.height.max(1),
                    };
                    let (fresh, mount_cmds) = Self::mount_slot(
                        registry,
                        slot.route.clone(),
                        RouteMode::Modal,
                        modal_size,
                        slot.params_json.clone(),
                    )
                    .await;
                    *slot = fresh;
                    cmds.extend(mount_cmds);
                }
            }
        }
    }

    async fn render_visible_slots(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        rects: ShellRects,
        theme: &SurfaceTheme,
        cmds: &mut Vec<RouterCommand>,
    ) {
        if let Some(split) = self.split.clone() {
            let (left_r, _, right_r) = ShellRects::split_panes(rects.content, split.left_pct);
            cmds.extend(
                self.ensure_and_render_keep_alive(
                    registry,
                    &split.left,
                    RouteMode::SplitPane,
                    left_r,
                    theme,
                )
                .await,
            );
            cmds.extend(
                self.ensure_and_render_keep_alive(
                    registry,
                    &split.right,
                    RouteMode::SplitPane,
                    right_r,
                    theme,
                )
                .await,
            );
        } else if let Some(page_id) = self.active_page_id().cloned() {
            cmds.extend(
                self.ensure_and_render_keep_alive(
                    registry,
                    &page_id,
                    RouteMode::Page,
                    rects.content,
                    theme,
                )
                .await,
            );
        }

        if let Some(top) = self
            .active_tab
            .and_then(|idx| self.tabs.get_mut(idx))
            .and_then(|t| t.modal_stack.last_mut())
        {
            let deferred = self.deferred_upgrades.contains_key(&top.route.id);
            cmds.extend(prepare_slot_layout(top, rects.modal_inner, theme, deferred).await);
        }
    }

    async fn ensure_and_render_keep_alive(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        id: &RouteId,
        mode: RouteMode,
        rect: Rect,
        theme: &SurfaceTheme,
    ) -> Vec<RouterCommand> {
        let size = Size {
            width: rect.width.max(1),
            height: rect.height.max(1),
        };
        let mut cmds = Vec::new();
        if !self.keep_alive.contains_key(id)
            && let Some(route) = self.find_route(id).cloned()
        {
            let (slot, mount_cmds) = Self::mount_slot(registry, route, mode, size, None).await;
            cmds.extend(mount_cmds);
            self.keep_alive.insert(id.clone(), slot);
        }
        let deferred = self.deferred_upgrades.contains_key(id);
        if let Some(slot) = self.keep_alive.get_mut(id) {
            cmds.extend(prepare_slot_layout(slot, rect, theme, deferred).await);
        }
        cmds
    }
}
