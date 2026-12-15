//! Post-call `RouterCommand` interpreter, slot event dispatch, and offscreen rendering.

use std::sync::Arc;

use ratatui::layout::Rect;
use ride_tui_sdk::types::{LogLevel, Size, TuiEvent};

use crate::runtime::{
    HostServices, RouterCommand, TuiRouteRegistry, apply_frame_patch, check_topic_cap,
};

use super::chrome::ShellRects;
use super::router::{RouteSlot, Router, SlotState};

const MAX_COMMAND_DEPTH: usize = 8;

impl Router {
    pub fn apply_commands<'a>(
        &'a mut self,
        registry: &'a Arc<TuiRouteRegistry>,
        services: &'a Arc<HostServices>,
        cmds: Vec<RouterCommand>,
        content_size: Size,
        depth: usize,
    ) -> futures::future::BoxFuture<'a, ()> {
        Box::pin(async move {
            if cmds.is_empty() || depth >= MAX_COMMAND_DEPTH {
                return;
            }
            for cmd in cmds {
                match cmd {
                    RouterCommand::Navigate {
                        caller_bundle,
                        caller_module,
                        route_path,
                        params_json,
                    } => {
                        if let Some(route) =
                            self.resolve_route(&caller_bundle, &caller_module, &route_path)
                        {
                            self.navigate(registry, services, route.id, params_json, content_size)
                                .await;
                        } else {
                            self.pending_toasts
                                .push((LogLevel::Warn, format!("未找到路由：{route_path}")));
                        }
                    }
                    RouterCommand::OpenModal {
                        caller_bundle,
                        caller_module,
                        route_path,
                        params_json,
                    } => {
                        if let Some(route) =
                            self.resolve_route(&caller_bundle, &caller_module, &route_path)
                        {
                            let rects = ShellRects::compute_for(
                                Rect::new(0, 0, content_size.width, content_size.height),
                                false,
                            );
                            let modal_size = Size {
                                width: rects.modal_inner.width.max(1),
                                height: rects.modal_inner.height.max(1),
                            };
                            self.open_modal(
                                registry,
                                services,
                                route.id,
                                params_json,
                                modal_size,
                                content_size,
                            )
                            .await;
                        } else {
                            self.pending_toasts
                                .push((LogLevel::Warn, format!("未找到弹窗路由：{route_path}")));
                        }
                    }
                    RouterCommand::CloseModal => {
                        self.close_modal();
                    }
                    RouterCommand::GoBack => {
                        self.go_back(registry, services, content_size).await;
                    }
                    RouterCommand::Toast { level, msg } => {
                        self.pending_toasts.push((level, msg));
                    }
                    RouterCommand::HostAction(action) => {
                        self.pending_host_actions.push(action);
                    }
                    RouterCommand::TopicUpdated {
                        topic,
                        payload_json,
                    } => {
                        let mut fanout = Vec::new();
                        let ev = TuiEvent::TopicChanged {
                            topic: topic.clone(),
                            payload_json,
                        };
                        for slot in self
                            .keep_alive
                            .values_mut()
                            .chain(self.modal_stack.iter_mut())
                        {
                            let can_read = check_topic_cap(
                                &slot.route.capabilities,
                                &slot.route.topics,
                                &topic,
                                false,
                            )
                            .is_ok();
                            if can_read {
                                let deferred = self.deferred_upgrades.contains_key(&slot.route.id);
                                let (_, cmds) =
                                    send_event_to_slot(slot, ev.clone(), deferred).await;
                                fanout.extend(cmds);
                            }
                        }
                        self.apply_commands(registry, services, fanout, content_size, depth + 1)
                            .await;
                    }
                }
            }
        })
    }
}

pub(super) async fn send_event_to_slot(
    slot: &mut RouteSlot,
    ev: TuiEvent,
    deferred: bool,
) -> (bool, Vec<RouterCommand>) {
    let SlotState::Running {
        wasm,
        capturing_text_input,
        dirty,
        ..
    } = &mut slot.state
    else {
        return (false, Vec::new());
    };
    if deferred && wasm.is_closed() {
        if *capturing_text_input
            && let TuiEvent::Key(k) = &ev
            && k.code == "Esc"
        {
            *capturing_text_input = false;
            return (true, Vec::new());
        }
        return (false, Vec::new());
    }
    match wasm.handle_event(ev).await {
        Ok((needs_render, cmds)) => {
            if needs_render {
                *dirty = true;
            }
            (needs_render, cmds)
        }
        Err(err) => {
            slot.state = SlotState::Faulted { message: err };
            (false, Vec::new())
        }
    }
}

pub(super) async fn render_slot_for_rect(
    slot: &mut RouteSlot,
    rect: Rect,
    deferred: bool,
) -> Vec<RouterCommand> {
    let size = Size {
        width: rect.width.max(1),
        height: rect.height.max(1),
    };
    let mut cmds = Vec::new();
    let resized = slot.last_size != size;
    if resized {
        slot.last_size = size;
        let (_, resize_cmds) = send_event_to_slot(slot, TuiEvent::Resize(size), deferred).await;
        cmds.extend(resize_cmds);
    }

    let SlotState::Running {
        wasm,
        buffer,
        cursor,
        capturing_text_input,
        dirty,
    } = &mut slot.state
    else {
        return cmds;
    };

    if deferred && wasm.is_closed() {
        return cmds;
    }

    if !*dirty && !resized && buffer.area == Rect::new(0, 0, size.width, size.height) {
        return cmds;
    }

    match wasm.render_frame(size.width, size.height, resized).await {
        Ok((patch, render_cmds)) => {
            apply_frame_patch(buffer, &patch);
            *cursor = patch.cursor;
            *capturing_text_input = patch.capturing_text_input;
            *dirty = false;
            cmds.extend(render_cmds);
        }
        Err(err) => {
            slot.state = SlotState::Faulted { message: err };
        }
    }
    cmds
}
