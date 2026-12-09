//! Async WASM execution, Keep-Alive mount/activate/deactivate, Modal Stack,
//! Split Pane dispatch, Topic fan-out, and isolated fault recovery.

use std::sync::Arc;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ride_tui_sdk::types::{LogLevel, RouteMode, Size, TuiEvent};

use crate::runtime::{HostServices, RouterCommand, WasmTuiEngine};

use super::chrome::ShellRects;
use super::router::{RegisteredRoute, RouteId, RouteSlot, Router, SlotState};
use super::router_cmds::{render_slot_for_rect, send_event_to_slot};

impl Router {
    pub async fn mount_slot(
        engine: &WasmTuiEngine,
        services: &Arc<HostServices>,
        route: RegisteredRoute,
        mode: RouteMode,
        size: Size,
        params_json: Option<String>,
        theme: ride_tui_sdk::types::ThemePalette,
    ) -> (RouteSlot, Vec<RouterCommand>) {
        let size = Size {
            width: size.width.max(1),
            height: size.height.max(1),
        };
        let wasm = match engine
            .instantiate(&route.module, &route.wasm_path, Arc::clone(services))
            .await
        {
            Ok(inst) => inst,
            Err(err) => {
                return (
                    RouteSlot {
                        route,
                        mode,
                        last_size: size,
                        state: SlotState::Faulted { message: err },
                        params_json,
                        needs_remount: false,
                    },
                    Vec::new(),
                );
            }
        };

        let mut slot = RouteSlot {
            route: route.clone(),
            mode,
            last_size: size,
            state: SlotState::Running {
                wasm,
                buffer: Buffer::empty(Rect::new(0, 0, size.width, size.height)),
                cursor: None,
                capturing_text_input: false,
                dirty: true,
            },
            params_json: params_json.clone(),
            needs_remount: false,
        };
        let mount_ev = TuiEvent::Mount {
            route_path: route.id.path,
            params_json,
            mode,
            size,
            theme,
        };
        let (_, cmds) = send_event_to_slot(&mut slot, mount_ev).await;
        (slot, cmds)
    }

    pub async fn navigate(
        &mut self,
        engine: &WasmTuiEngine,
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
            if let Some(prev_slot) = self.keep_alive.get_mut(&prev) {
                let (_, cmds) = send_event_to_slot(prev_slot, TuiEvent::Deactivate).await;
                self.apply_commands(engine, services, cmds, content_size, 0)
                    .await;
            }
            self.history.push(prev);
            if self.history.len() > 64 {
                self.history.remove(0);
            }
        }
        self.active_page = Some(target.clone());
        let cmds = if let Some(existing) = self.keep_alive.get_mut(&target) {
            if let SlotState::Running { dirty, .. } = &mut existing.state {
                *dirty = true;
            }
            send_event_to_slot(existing, TuiEvent::Activate(params_json))
                .await
                .1
        } else {
            let (slot, cmds) = Self::mount_slot(
                engine,
                services,
                route,
                RouteMode::Page,
                content_size,
                params_json,
                self.theme,
            )
            .await;
            self.keep_alive.insert(target, slot);
            cmds
        };
        self.apply_commands(engine, services, cmds, content_size, 0)
            .await;
    }

    pub async fn open_modal(
        &mut self,
        engine: &WasmTuiEngine,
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
            engine,
            services,
            route,
            RouteMode::Modal,
            modal_size,
            params_json,
            self.theme,
        )
        .await;
        self.modal_stack.push(slot);
        self.apply_commands(engine, services, cmds, content_size, 0)
            .await;
    }

    pub fn close_modal(&mut self) -> bool {
        self.modal_stack.pop().is_some()
    }

    pub async fn go_back(
        &mut self,
        engine: &WasmTuiEngine,
        services: &Arc<HostServices>,
        content_size: Size,
    ) {
        if self.close_modal() {
            return;
        }
        while let Some(prev) = self.history.pop() {
            if self.find_route(&prev).is_some() {
                let current = self.active_page.take();
                if let Some(curr_id) = current
                    && let Some(curr_slot) = self.keep_alive.get_mut(&curr_id)
                {
                    let (_, cmds) = send_event_to_slot(curr_slot, TuiEvent::Deactivate).await;
                    self.apply_commands(engine, services, cmds, content_size, 0)
                        .await;
                }
                self.active_page = Some(prev.clone());
                if let Some(prev_slot) = self.keep_alive.get_mut(&prev) {
                    if let SlotState::Running { dirty, .. } = &mut prev_slot.state {
                        *dirty = true;
                    }
                    let (_, cmds) = send_event_to_slot(prev_slot, TuiEvent::Activate(None)).await;
                    self.apply_commands(engine, services, cmds, content_size, 0)
                        .await;
                }
                return;
            }
        }
    }

    pub async fn cycle_page(
        &mut self,
        engine: &WasmTuiEngine,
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
            self.navigate(engine, services, next, None, content_size)
                .await;
        }
    }

    pub async fn select_page_index(
        &mut self,
        engine: &WasmTuiEngine,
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
            self.navigate(engine, services, target, None, content_size)
                .await;
        }
    }

    pub async fn reload_focused(
        &mut self,
        engine: &WasmTuiEngine,
        services: &Arc<HostServices>,
        rects: ShellRects,
    ) {
        if let Some(top) = self.modal_stack.last_mut() {
            let route = top.route.clone();
            let size = Size {
                width: rects.modal_inner.width.max(1),
                height: rects.modal_inner.height.max(1),
            };
            let (fresh, cmds) = Self::mount_slot(
                engine,
                services,
                route,
                RouteMode::Modal,
                size,
                None,
                self.theme,
            )
            .await;
            *top = fresh;
            self.apply_commands(
                engine,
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
        let Some(route) = self.find_route(&target).cloned() else {
            return;
        };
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
        let (fresh, cmds) =
            Self::mount_slot(engine, services, route, mode, size, None, self.theme).await;
        self.keep_alive.insert(target, fresh);
        self.apply_commands(
            engine,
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
        engine: &WasmTuiEngine,
        services: &Arc<HostServices>,
        ev: TuiEvent,
        content_size: Size,
    ) -> bool {
        let (handled, cmds) = if let Some(top) = self.modal_stack.last_mut() {
            send_event_to_slot(top, ev).await
        } else if let Some(target) = self.focused_route_id().cloned() {
            if let Some(slot) = self.keep_alive.get_mut(&target) {
                send_event_to_slot(slot, ev).await
            } else {
                (false, Vec::new())
            }
        } else {
            (false, Vec::new())
        };
        self.apply_commands(engine, services, cmds, content_size, 0)
            .await;
        handled
    }

    pub async fn deliver_stream_event(
        &mut self,
        engine: &WasmTuiEngine,
        services: &Arc<HostServices>,
        instance_id: u64,
        sub_id: u64,
        payload_json: String,
        content_size: Size,
    ) {
        let ev = TuiEvent::StreamData {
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
                SlotState::Running { wasm, .. } if wasm.instance_id == instance_id
            );
            if matches {
                cmds = send_event_to_slot(slot, ev).await.1;
                break;
            }
        }
        self.apply_commands(engine, services, cmds, content_size, 0)
            .await;
    }

    pub async fn prepare_frame(
        &mut self,
        engine: &WasmTuiEngine,
        services: &Arc<HostServices>,
        rects: ShellRects,
    ) {
        self.flush_deferred_upgrades();
        let content_size = Size {
            width: rects.content.width.max(1),
            height: rects.content.height.max(1),
        };
        let mut cmds = Vec::new();
        self.remount_flagged_modals(engine, services, rects, &mut cmds)
            .await;
        if std::mem::take(&mut self.theme_dirty) {
            let theme = self.theme;
            for slot in self
                .keep_alive
                .values_mut()
                .chain(self.modal_stack.iter_mut())
            {
                let (_, slot_cmds) = send_event_to_slot(slot, TuiEvent::ThemeChanged(theme)).await;
                cmds.extend(slot_cmds);
            }
        }
        self.render_visible_slots(engine, services, rects, &mut cmds)
            .await;
        if !self.deferred_upgrades.is_empty() {
            let before = self.deferred_upgrades.len();
            self.flush_deferred_upgrades();
            if self.deferred_upgrades.len() < before {
                self.remount_flagged_modals(engine, services, rects, &mut cmds)
                    .await;
                self.render_visible_slots(engine, services, rects, &mut cmds)
                    .await;
            }
        }
        self.apply_commands(engine, services, cmds, content_size, 0)
            .await;
    }

    async fn remount_flagged_modals(
        &mut self,
        engine: &WasmTuiEngine,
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
                    engine,
                    services,
                    slot.route.clone(),
                    RouteMode::Modal,
                    modal_size,
                    slot.params_json.clone(),
                    self.theme,
                )
                .await;
                *slot = fresh;
                cmds.extend(mount_cmds);
            }
        }
    }

    async fn render_visible_slots(
        &mut self,
        engine: &WasmTuiEngine,
        services: &Arc<HostServices>,
        rects: ShellRects,
        cmds: &mut Vec<RouterCommand>,
    ) {
        if let Some(split) = self.split.clone() {
            let (left_r, _, right_r) = ShellRects::split_panes(rects.content, split.left_pct);
            cmds.extend(
                self.ensure_and_render_keep_alive(
                    engine,
                    services,
                    &split.left,
                    RouteMode::SplitPane,
                    left_r,
                )
                .await,
            );
            cmds.extend(
                self.ensure_and_render_keep_alive(
                    engine,
                    services,
                    &split.right,
                    RouteMode::SplitPane,
                    right_r,
                )
                .await,
            );
        } else if let Some(page_id) = self.active_page.clone() {
            cmds.extend(
                self.ensure_and_render_keep_alive(
                    engine,
                    services,
                    &page_id,
                    RouteMode::Page,
                    rects.content,
                )
                .await,
            );
        }

        if let Some(top) = self.modal_stack.last_mut() {
            cmds.extend(render_slot_for_rect(top, rects.modal_inner).await);
        }
    }

    async fn ensure_and_render_keep_alive(
        &mut self,
        engine: &WasmTuiEngine,
        services: &Arc<HostServices>,
        id: &RouteId,
        mode: RouteMode,
        rect: Rect,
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
                Self::mount_slot(engine, services, route, mode, size, None, self.theme).await;
            cmds.extend(mount_cmds);
            self.keep_alive.insert(id.clone(), slot);
        }
        if let Some(slot) = self.keep_alive.get_mut(id) {
            cmds.extend(render_slot_for_rect(slot, rect).await);
        }
        cmds
    }
}
