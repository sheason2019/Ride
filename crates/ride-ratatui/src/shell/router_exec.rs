//! Async WASM execution, Keep-Alive mount/activate/deactivate, Modal Stack,
//! Split Pane dispatch, Topic fan-out, and isolated fault recovery.

use std::sync::Arc;

use crate::types::{LogLevel, MountInfo, RouteMode, Size, UiEvent};
use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::layout::Rect;

use crate::engine::{SurfaceLayout, SurfaceTheme};
use crate::runtime::{HostServices, RouterCommand, TuiRouteRegistry};

use super::chrome::ShellRects;
use super::router::{RegisteredRoute, RouteId, RouteSlot, Router, SlotState};
use super::router_cmds::{
    prepare_slot_layout, send_dom_key_to_slot, send_dom_mouse_to_slot, send_dom_paste_to_slot,
    send_event_to_slot,
};

impl Router {
    pub async fn mount_slot(
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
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
        let _ = services;
        (slot, cmds)
    }

    pub async fn navigate(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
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
        if let Some(prev) = self.active_page.clone()
            && prev != target
        {
            let prev_deferred = self.deferred_upgrades.contains_key(&prev);
            if let Some(prev_slot) = self.keep_alive.get_mut(&prev) {
                let (_, cmds) =
                    send_event_to_slot(prev_slot, UiEvent::Deactivate, prev_deferred).await;
                self.apply_commands(registry, services, cmds, content_size, 0)
                    .await;
            }
            self.history.push(prev);
            if self.history.len() > 64 {
                self.history.remove(0);
            }
        }
        self.active_page = Some(target.clone());
        let target_deferred = self.deferred_upgrades.contains_key(&target);
        let cmds = if let Some(existing) = self.keep_alive.get_mut(&target) {
            if let SlotState::Running { layout, .. } = &mut existing.state {
                layout.invalidate();
            }
            send_event_to_slot(existing, UiEvent::Activate(params_json), target_deferred)
                .await
                .1
        } else {
            let (slot, cmds) = Self::mount_slot(
                registry,
                services,
                route,
                RouteMode::Page,
                content_size,
                params_json,
            )
            .await;
            self.keep_alive.insert(target, slot);
            cmds
        };
        self.apply_commands(registry, services, cmds, content_size, 0)
            .await;
    }

    pub async fn open_modal(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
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
        let (slot, cmds) = Self::mount_slot(
            registry,
            services,
            route,
            RouteMode::Modal,
            modal_size,
            params_json,
        )
        .await;
        self.modal_stack.push(slot);
        self.apply_commands(registry, services, cmds, content_size, 0)
            .await;
    }

    pub fn close_modal(&mut self) -> bool {
        self.modal_stack.pop().is_some()
    }

    pub async fn go_back(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        content_size: Size,
    ) {
        if self.close_modal() {
            return;
        }
        while let Some(prev) = self.history.pop() {
            if self.find_route(&prev).is_some() {
                let current = self.active_page.take();
                if let Some(curr_id) = current {
                    let curr_deferred = self.deferred_upgrades.contains_key(&curr_id);
                    if let Some(curr_slot) = self.keep_alive.get_mut(&curr_id) {
                        let (_, cmds) =
                            send_event_to_slot(curr_slot, UiEvent::Deactivate, curr_deferred).await;
                        self.apply_commands(registry, services, cmds, content_size, 0)
                            .await;
                    }
                }
                self.active_page = Some(prev.clone());
                let prev_deferred = self.deferred_upgrades.contains_key(&prev);
                if let Some(prev_slot) = self.keep_alive.get_mut(&prev) {
                    if let SlotState::Running { layout, .. } = &mut prev_slot.state {
                        layout.invalidate();
                    }
                    let (_, cmds) =
                        send_event_to_slot(prev_slot, UiEvent::Activate(None), prev_deferred).await;
                    self.apply_commands(registry, services, cmds, content_size, 0)
                        .await;
                }
                return;
            }
        }
    }

    pub async fn cycle_page(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        forward: bool,
        content_size: Size,
    ) {
        let pages: Vec<RouteId> = self
            .page_routes()
            .into_iter()
            .map(|r| r.id.clone())
            .collect();
        if pages.is_empty() {
            return;
        }
        let next = match self
            .active_page
            .as_ref()
            .and_then(|cur| pages.iter().position(|p| p == cur))
        {
            Some(idx) if forward => pages[(idx + 1) % pages.len()].clone(),
            Some(idx) => pages[(idx + pages.len() - 1) % pages.len()].clone(),
            None => pages[0].clone(),
        };
        if self.active_page.as_ref() != Some(&next) {
            self.navigate(registry, services, next, None, content_size)
                .await;
        }
    }

    pub async fn select_page_index(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        idx: usize,
        content_size: Size,
    ) {
        let pages: Vec<RouteId> = self
            .page_routes()
            .into_iter()
            .map(|r| r.id.clone())
            .collect();
        if let Some(target) = pages.get(idx).cloned()
            && self.active_page.as_ref() != Some(&target)
        {
            self.navigate(registry, services, target, None, content_size)
                .await;
        }
    }

    async fn resolve_route_after_restart(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        route: RegisteredRoute,
    ) -> RegisteredRoute {
        let old_instance = route.entry.instance_id;
        let mut rx = registry.watch();
        if let Err(err) = services
            .client
            .restart_module(&route.id.bundle, &route.id.module)
            .await
        {
            self.pending_toasts
                .push((LogLevel::Error, format!("重启模块失败：{err}")));
            return route;
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if let Some(updated) = registry.snapshot_routes().into_iter().find(|r| {
                r.bundle == route.id.bundle
                    && r.module == route.id.module
                    && r.spec.path == route.id.path
                    && r.instance_id != old_instance
            }) {
                self.sync_routes(registry, &services.caller_modules());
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
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        rects: ShellRects,
    ) {
        if let Some(top) = self.modal_stack.last() {
            let need_restart = top.is_faulted() || top.route.entry.tx.is_closed();
            let mut route = top.route.clone();
            if need_restart {
                route = self
                    .resolve_route_after_restart(registry, services, route)
                    .await;
            }
            let size = Size {
                width: rects.modal_inner.width.max(1),
                height: rects.modal_inner.height.max(1),
            };
            let (fresh, cmds) =
                Self::mount_slot(registry, services, route, RouteMode::Modal, size, None).await;
            if let Some(top) = self.modal_stack.last_mut() {
                *top = fresh;
            }
            self.apply_commands(
                registry,
                services,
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
                .resolve_route_after_restart(registry, services, route)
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
        let (fresh, cmds) = Self::mount_slot(registry, services, route, mode, size, None).await;
        self.keep_alive.insert(target, fresh);
        self.apply_commands(
            registry,
            services,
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
        services: &Arc<HostServices>,
        ev: UiEvent,
        content_size: Size,
    ) -> bool {
        let (handled, cmds) = if let Some(top) = self.modal_stack.last_mut() {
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
        self.apply_commands(registry, services, cmds, content_size, 0)
            .await;
        handled
    }

    pub async fn dispatch_focused_key(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        key: &KeyEvent,
        content_size: Size,
    ) -> bool {
        let (handled, cmds) = if let Some(top) = self.modal_stack.last_mut() {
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
        self.apply_commands(registry, services, cmds, content_size, 0)
            .await;
        handled
    }

    pub async fn dispatch_focused_paste(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        text: String,
        content_size: Size,
    ) -> bool {
        let (handled, cmds) = if let Some(top) = self.modal_stack.last_mut() {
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
        self.apply_commands(registry, services, cmds, content_size, 0)
            .await;
        handled
    }

    pub async fn dispatch_focused_mouse(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        mouse: &MouseEvent,
        rel_x: u16,
        rel_y: u16,
        content_size: Size,
    ) -> bool {
        let (handled, cmds) = if let Some(top) = self.modal_stack.last_mut() {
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
        self.apply_commands(registry, services, cmds, content_size, 0)
            .await;
        handled
    }

    pub async fn deliver_stream_event(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        view_id: u64,
        sub_id: u64,
        payload_json: String,
        content_size: Size,
    ) {
        let ev = UiEvent::StreamData {
            sub_id,
            payload_json,
        };
        let mut cmds = Vec::new();
        for slot in self
            .keep_alive
            .values_mut()
            .chain(self.modal_stack.iter_mut())
        {
            let matches = matches!(
                &slot.state,
                SlotState::Running { wasm, .. } if wasm.view_id() == view_id
            );
            if matches {
                let deferred = self.deferred_upgrades.contains_key(&slot.route.id);
                cmds = send_event_to_slot(slot, ev, deferred).await.1;
                break;
            }
        }
        self.apply_commands(registry, services, cmds, content_size, 0)
            .await;
    }

    pub async fn prepare_frame(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        rects: ShellRects,
        theme: &SurfaceTheme,
    ) {
        self.flush_deferred_upgrades();
        let content_size = Size {
            width: rects.content.width.max(1),
            height: rects.content.height.max(1),
        };
        let mut cmds = registry.take_global_commands();
        self.remount_flagged_modals(registry, services, rects, &mut cmds)
            .await;
        self.render_visible_slots(registry, services, rects, theme, &mut cmds)
            .await;
        if !self.deferred_upgrades.is_empty() {
            let before = self.deferred_upgrades.len();
            self.flush_deferred_upgrades();
            if self.deferred_upgrades.len() < before {
                self.remount_flagged_modals(registry, services, rects, &mut cmds)
                    .await;
                self.render_visible_slots(registry, services, rects, theme, &mut cmds)
                    .await;
            }
        }
        self.apply_commands(registry, services, cmds, content_size, 0)
            .await;
    }

    async fn remount_flagged_modals(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        rects: ShellRects,
        cmds: &mut Vec<RouterCommand>,
    ) {
        for slot in &mut self.modal_stack {
            if slot.needs_remount {
                let modal_size = Size {
                    width: rects.modal_inner.width.max(1),
                    height: rects.modal_inner.height.max(1),
                };
                let (fresh, mount_cmds) = Self::mount_slot(
                    registry,
                    services,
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

    async fn render_visible_slots(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
        rects: ShellRects,
        theme: &SurfaceTheme,
        cmds: &mut Vec<RouterCommand>,
    ) {
        if let Some(split) = self.split.clone() {
            let (left_r, _, right_r) = ShellRects::split_panes(rects.content, split.left_pct);
            cmds.extend(
                self.ensure_and_render_keep_alive(
                    registry,
                    services,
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
                    services,
                    &split.right,
                    RouteMode::SplitPane,
                    right_r,
                    theme,
                )
                .await,
            );
        } else if let Some(page_id) = self.active_page.clone() {
            cmds.extend(
                self.ensure_and_render_keep_alive(
                    registry,
                    services,
                    &page_id,
                    RouteMode::Page,
                    rects.content,
                    theme,
                )
                .await,
            );
        }

        if let Some(top) = self.modal_stack.last_mut() {
            let deferred = self.deferred_upgrades.contains_key(&top.route.id);
            cmds.extend(prepare_slot_layout(top, rects.modal_inner, theme, deferred).await);
        }
    }

    async fn ensure_and_render_keep_alive(
        &mut self,
        registry: &Arc<TuiRouteRegistry>,
        services: &Arc<HostServices>,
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
            let (slot, mount_cmds) =
                Self::mount_slot(registry, services, route, mode, size, None).await;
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
