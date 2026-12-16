//! Post-call `RouterCommand` interpreter, slot event dispatch, DOM focus/input
//! arbitration, and offscreen layout / virtual-viewport sync.

use std::sync::Arc;

use crate::types::{LogLevel, MouseEvent as SdkMouseEvent, Size, UiEvent, ViewportRange};
use crossterm::event::{KeyCode, KeyEvent, MouseEvent};
use ratatui::layout::Rect;

use crate::engine::{
    DomUiEvent, FocusResult, SurfaceTheme, handle_key_event, handle_mouse_event, handle_paste_event,
};
use crate::runtime::{HostServices, RouterCommand, TuiRouteRegistry, check_topic_cap};
use crate::terminal::input::{to_sdk_key, to_sdk_mouse};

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
                        let ev = UiEvent::TopicChanged {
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
    ev: UiEvent,
    deferred: bool,
) -> (bool, Vec<RouterCommand>) {
    let SlotState::Running { wasm, .. } = &mut slot.state else {
        return (false, Vec::new());
    };
    if deferred && wasm.is_closed() {
        return (false, Vec::new());
    }
    match wasm.handle_event(ev).await {
        Ok((handled, cmds)) => (handled, cmds),
        Err(err) => {
            slot.state = SlotState::Faulted { message: err };
            (false, Vec::new())
        }
    }
}

pub(super) async fn send_dom_key_to_slot(
    slot: &mut RouteSlot,
    key: &KeyEvent,
    deferred: bool,
) -> (bool, Vec<RouterCommand>) {
    let Some(sdk_key) = to_sdk_key(key) else {
        return (false, Vec::new());
    };
    let focus_res = {
        let SlotState::Running { wasm, layout, .. } = &mut slot.state else {
            return (false, Vec::new());
        };
        if deferred && wasm.is_closed() {
            if wasm.is_capturing_text() && key.code == KeyCode::Esc {
                if let Ok(mut dom) = wasm.session.dom.lock() {
                    dom.blur();
                }
                return (true, Vec::new());
            }
            return (false, Vec::new());
        }
        let Ok(mut dom) = wasm.session.dom.lock() else {
            return (false, Vec::new());
        };
        handle_key_event(&mut dom, layout, key, &sdk_key.code, sdk_key.modifiers)
    };
    dispatch_focus_result(slot, focus_res, None).await
}

pub(super) async fn send_dom_paste_to_slot(
    slot: &mut RouteSlot,
    text: String,
    deferred: bool,
) -> (bool, Vec<RouterCommand>) {
    let focus_res = {
        let SlotState::Running { wasm, .. } = &mut slot.state else {
            return (false, Vec::new());
        };
        if deferred && wasm.is_closed() {
            return (false, Vec::new());
        }
        let Ok(mut dom) = wasm.session.dom.lock() else {
            return (false, Vec::new());
        };
        handle_paste_event(&mut dom, &text)
    };
    dispatch_focus_result(slot, focus_res, None).await
}

pub(super) async fn send_dom_mouse_to_slot(
    slot: &mut RouteSlot,
    mouse: &MouseEvent,
    rel_x: u16,
    rel_y: u16,
    deferred: bool,
) -> (bool, Vec<RouterCommand>) {
    let Some(sdk_mouse) = to_sdk_mouse(mouse, rel_x, rel_y) else {
        return (false, Vec::new());
    };
    let focus_res = {
        let SlotState::Running { wasm, layout, .. } = &mut slot.state else {
            return (false, Vec::new());
        };
        if deferred && wasm.is_closed() {
            return (false, Vec::new());
        }
        let Ok(mut dom) = wasm.session.dom.lock() else {
            return (false, Vec::new());
        };
        handle_mouse_event(
            &mut dom,
            layout,
            mouse,
            mouse.column,
            mouse.row,
            sdk_mouse.modifiers,
        )
    };
    dispatch_focus_result(slot, focus_res, Some(sdk_mouse)).await
}

async fn dispatch_focus_result(
    slot: &mut RouteSlot,
    result: FocusResult,
    mouse_override: Option<SdkMouseEvent>,
) -> (bool, Vec<RouterCommand>) {
    let dom_events = match result {
        FocusResult::ConsumedNoEvent => return (true, Vec::new()),
        FocusResult::Passthrough => return (false, Vec::new()),
        FocusResult::Events(evs) => evs,
    };
    let SlotState::Running { wasm, .. } = &slot.state else {
        return (false, Vec::new());
    };
    let wasm_ref = Arc::clone(&wasm.session);
    let _ = wasm_ref;
    let mut handled_any = false;
    let mut all_cmds = Vec::new();
    for dev in dom_events {
        let ev = match dev {
            DomUiEvent::Mouse { .. } => match &mouse_override {
                Some(m) => UiEvent::Mouse(m.clone()),
                None => dom_event_to_ui_event(dev),
            },
            other => dom_event_to_ui_event(other),
        };
        let res = match &slot.state {
            SlotState::Running { wasm, .. } => wasm.handle_event(ev).await,
            SlotState::Faulted { .. } => break,
        };
        match res {
            Ok((handled, cmds)) => {
                handled_any |= handled;
                all_cmds.extend(cmds);
            }
            Err(err) => {
                slot.state = SlotState::Faulted { message: err };
                return (false, all_cmds);
            }
        }
    }
    (handled_any, all_cmds)
}

fn dom_event_to_ui_event(ev: DomUiEvent) -> UiEvent {
    match ev {
        DomUiEvent::Key { code, modifiers } => {
            UiEvent::Key(crate::types::KeyEvent { code, modifiers })
        }
        DomUiEvent::Paste(text) => UiEvent::Paste(text),
        DomUiEvent::Mouse {
            kind,
            button,
            x,
            y,
            modifiers,
        } => UiEvent::Mouse(SdkMouseEvent {
            kind,
            button,
            x,
            y,
            modifiers,
        }),
        DomUiEvent::Change { id, value } => UiEvent::Change { id, value },
        DomUiEvent::Submit { id, value } => UiEvent::Submit { id, value },
        DomUiEvent::Select { id, index } => UiEvent::Select { id, index },
        DomUiEvent::ActivateItem { id, index } => UiEvent::ActivateItem { id, index },
        DomUiEvent::Toggle { id, collapsed } => UiEvent::Toggle { id, collapsed },
        DomUiEvent::ViewportChanged {
            id,
            start,
            end,
            total,
        } => UiEvent::ViewportChanged(ViewportRange {
            id,
            start,
            end,
            total,
        }),
    }
}

pub(super) async fn prepare_slot_layout(
    slot: &mut RouteSlot,
    rect: Rect,
    theme: &SurfaceTheme,
    deferred: bool,
) -> Vec<RouterCommand> {
    let size = Size {
        width: rect.width.max(1),
        height: rect.height.max(1),
    };
    let mut cmds = Vec::new();
    if slot.last_size != size {
        slot.last_size = size;
        let (_, resize_cmds) = send_event_to_slot(slot, UiEvent::Resize(size), deferred).await;
        cmds.extend(resize_cmds);
    }

    let vp_changes = {
        let SlotState::Running {
            wasm,
            layout,
            last_area,
            ..
        } = &mut slot.state
        else {
            return cmds;
        };
        *last_area = rect;
        let Ok(mut dom) = wasm.session.dom.lock() else {
            return cmds;
        };
        let changes = layout.layout_if_needed(&mut dom, rect, theme);
        if deferred && wasm.is_closed() {
            return cmds;
        }
        changes
    };

    if vp_changes.is_empty() {
        return cmds;
    }

    for vc in vp_changes {
        let ev = UiEvent::ViewportChanged(ViewportRange {
            id: vc.semantic_id,
            start: vc.start,
            end: vc.end,
            total: vc.total,
        });
        let res = match &slot.state {
            SlotState::Running { wasm, .. } => wasm.handle_event(ev).await,
            SlotState::Faulted { .. } => break,
        };
        match res {
            Ok((_, vp_cmds)) => cmds.extend(vp_cmds),
            Err(err) => {
                slot.state = SlotState::Faulted { message: err };
                return cmds;
            }
        }
    }

    if let SlotState::Running { wasm, layout, .. } = &mut slot.state
        && let Ok(mut dom) = wasm.session.dom.lock()
    {
        let _ = layout.layout_if_needed(&mut dom, rect, theme);
    }
    cmds
}
