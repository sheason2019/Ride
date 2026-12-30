//! Post-call `RouterCommand` interpreter, slot event dispatch, DOM focus/input
//! arbitration, and offscreen layout / virtual-viewport sync.

use std::sync::Arc;

use crate::types::{HostAction, LogLevel, MouseEvent as SdkMouseEvent, Size, UiEvent};
use crossterm::event::{KeyCode, KeyEvent, MouseEvent};
use ratatui::layout::Rect;

use crate::engine::{
    DomUiEvent, FocusResult, SurfaceTheme, handle_key_event, handle_mouse_event, handle_paste_event,
};
use crate::runtime::{DispatchOutcome, RouterCommand, TuiRouteRegistry, fast_ack_budget};
use crate::terminal::input::{to_sdk_key, to_sdk_mouse};

use super::chrome::ShellRects;
use super::router::{RouteSlot, Router, SlotState};

const MAX_COMMAND_DEPTH: usize = 8;
const MAX_MODAL_DEPTH: usize = 8;

fn decode_uri_component(raw: &str) -> String {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find('%') {
        bytes.extend_from_slice(&rest.as_bytes()[..pos]);
        let after = &rest[pos + 1..];
        if let Some(hex) = after.get(..2)
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            bytes.push(val);
            rest = &after[2..];
        } else {
            bytes.push(b'%');
            rest = after;
        }
    }
    bytes.extend_from_slice(rest.as_bytes());
    String::from_utf8(bytes).unwrap_or_else(|_| raw.to_string())
}

fn extract_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k == key && !v.is_empty() {
            return Some(decode_uri_component(v));
        }
    }
    None
}

fn resolve_central_host_route(
    caller_id: &str,
    route_path: &str,
    params_json: Option<&str>,
) -> Option<HostAction> {
    let trimmed = route_path.trim();
    let (path, query) = match trimmed.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (trimmed, None),
    };
    let perm_from_params = || {
        params_json
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|v| {
                v.get("permission")
                    .and_then(|p| p.as_str())
                    .map(str::to_string)
            })
    };
    let permission = query
        .and_then(|q| extract_query_param(q, "permission"))
        .or_else(perm_from_params);
    if matches!(
        path,
        "/central" | "/central/detail" | "/settings" | "/settings/modules"
    ) {
        return Some(HostAction::OpenManager);
    }
    if path == "/central/permissions" {
        return Some(HostAction::OpenModuleDetail {
            module_id: caller_id.to_string(),
            permission,
        });
    }
    if let Some(raw_id) = path.strip_prefix("/central/modules/") {
        let decoded = decode_uri_component(raw_id);
        let module_id = if decoded.is_empty() || decoded == "self" {
            caller_id.to_string()
        } else {
            decoded
        };
        return Some(HostAction::OpenModuleDetail {
            module_id,
            permission,
        });
    }
    None
}

impl Router {
    pub fn apply_commands<'a>(
        &'a mut self,
        registry: &'a Arc<TuiRouteRegistry>,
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
                        caller_id,
                        route_path,
                        params_json,
                    } => {
                        if let Some(action) = resolve_central_host_route(
                            &caller_id,
                            &route_path,
                            params_json.as_deref(),
                        ) {
                            self.pending_host_actions.push(action);
                        } else if let Some(route) = self.resolve_route(&caller_id, &route_path) {
                            self.navigate(registry, route.id, params_json, content_size)
                                .await;
                        } else {
                            self.pending_toasts
                                .push((LogLevel::Warn, format!("未找到路由：{route_path}")));
                        }
                    }
                    RouterCommand::OpenModal {
                        caller_id,
                        route_path,
                        params_json,
                    } => {
                        if self.active_modals().len() >= MAX_MODAL_DEPTH {
                            self.pending_toasts.push((
                                LogLevel::Warn,
                                format!("弹窗层级已达上限 ({MAX_MODAL_DEPTH})"),
                            ));
                        } else if let Some(route) = self.resolve_route(&caller_id, &route_path) {
                            let rects = ShellRects::compute(Rect::new(
                                0,
                                0,
                                content_size.width,
                                content_size.height.saturating_add(1),
                            ));
                            let modal_size = Size {
                                width: rects.modal_inner.width.max(1),
                                height: rects.modal_inner.height.max(1),
                            };
                            self.open_modal(
                                registry,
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
                        self.go_back(registry, content_size).await;
                    }
                    RouterCommand::Toast { level, msg } => {
                        self.pending_toasts.push((level, msg));
                    }
                    RouterCommand::HostAction(action) => {
                        self.pending_host_actions.push(action);
                    }
                }
            }
        })
    }
}

pub(super) fn poll_slot_in_flight(slot: &mut RouteSlot) -> (Option<bool>, Vec<RouterCommand>) {
    let outcome = {
        let SlotState::Running {
            wasm, in_flight, ..
        } = &mut slot.state
        else {
            return (None, Vec::new());
        };
        let Some(ack) = in_flight.as_mut() else {
            return (None, Vec::new());
        };
        match ack.rx.try_recv() {
            Ok(handled) => {
                let cmds = wasm.session.registry.take_commands(wasm.session.view_id);
                *in_flight = None;
                Ok((Some(handled), cmds))
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                Err("TUI view instance terminated while handling event".to_string())
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                if tokio::time::Instant::now() >= ack.deadline {
                    wasm.session.close();
                    Err("TUI handle_event timed out".to_string())
                } else {
                    return (None, Vec::new());
                }
            }
        }
    };
    match outcome {
        Ok(res) => res,
        Err(msg) => {
            slot.state = SlotState::Faulted { message: msg };
            (None, Vec::new())
        }
    }
}

pub(super) async fn send_event_to_slot(
    slot: &mut RouteSlot,
    ev: UiEvent,
    deferred: bool,
) -> (bool, Vec<RouterCommand>) {
    let (_, mut pre_cmds) = poll_slot_in_flight(slot);
    if slot.is_busy() {
        return (false, pre_cmds);
    }
    let SlotState::Running {
        wasm, in_flight, ..
    } = &mut slot.state
    else {
        return (false, pre_cmds);
    };
    if deferred && wasm.is_closed() {
        return (false, pre_cmds);
    }
    let fast_budget = fast_ack_budget(wasm.session.registry.call_timeout());
    match wasm.dispatch_event(ev, fast_budget).await {
        DispatchOutcome::Ready { handled, cmds } => {
            pre_cmds.extend(cmds);
            (handled, pre_cmds)
        }
        DispatchOutcome::Pending(ack) => {
            *in_flight = Some(ack);
            (false, pre_cmds)
        }
        DispatchOutcome::Faulted(err) => {
            slot.state = SlotState::Faulted { message: err };
            (false, pre_cmds)
        }
    }
}

pub(super) async fn send_dom_key_to_slot(
    slot: &mut RouteSlot,
    key: &KeyEvent,
    deferred: bool,
) -> (bool, Vec<RouterCommand>) {
    let (_, mut pre_cmds) = poll_slot_in_flight(slot);
    if slot.is_busy() {
        return (false, pre_cmds);
    }
    let Some(sdk_key) = to_sdk_key(key) else {
        return (false, pre_cmds);
    };
    let focus_res = {
        let SlotState::Running { wasm, layout, .. } = &mut slot.state else {
            return (false, pre_cmds);
        };
        if deferred && wasm.is_closed() {
            if wasm.is_capturing_text() && key.code == KeyCode::Esc {
                if let Ok(mut dom) = wasm.session.dom.lock() {
                    dom.blur();
                }
                return (true, pre_cmds);
            }
            return (false, pre_cmds);
        }
        let Ok(mut dom) = wasm.session.dom.lock() else {
            return (false, pre_cmds);
        };
        handle_key_event(&mut dom, layout, key, &sdk_key.code, sdk_key.modifiers)
    };
    let (handled, cmds) = dispatch_focus_result(slot, focus_res, None).await;
    pre_cmds.extend(cmds);
    if deferred
        && key.code == KeyCode::Esc
        && !handled
        && let SlotState::Running { wasm, .. } = &slot.state
        && let Ok(mut dom) = wasm.session.dom.lock()
    {
        dom.blur();
        return (true, pre_cmds);
    }
    (handled, pre_cmds)
}

pub(super) async fn send_dom_paste_to_slot(
    slot: &mut RouteSlot,
    text: String,
    deferred: bool,
) -> (bool, Vec<RouterCommand>) {
    let (_, mut pre_cmds) = poll_slot_in_flight(slot);
    if slot.is_busy() {
        return (false, pre_cmds);
    }
    let focus_res = {
        let SlotState::Running { wasm, .. } = &mut slot.state else {
            return (false, pre_cmds);
        };
        if deferred && wasm.is_closed() {
            return (false, pre_cmds);
        }
        let Ok(mut dom) = wasm.session.dom.lock() else {
            return (false, pre_cmds);
        };
        handle_paste_event(&mut dom, &text)
    };
    let (handled, cmds) = dispatch_focus_result(slot, focus_res, None).await;
    pre_cmds.extend(cmds);
    (handled, pre_cmds)
}

pub(super) async fn send_dom_mouse_to_slot(
    slot: &mut RouteSlot,
    mouse: &MouseEvent,
    rel_x: u16,
    rel_y: u16,
    deferred: bool,
) -> (bool, Vec<RouterCommand>) {
    let (_, mut pre_cmds) = poll_slot_in_flight(slot);
    if slot.is_busy() {
        if matches!(mouse.kind, crossterm::event::MouseEventKind::Moved)
            && let SlotState::Running { wasm, .. } = &slot.state
            && let Ok(mut dom) = wasm.session.dom.try_lock()
        {
            dom.hover_pos = Some((mouse.column, mouse.row));
        }
        return (false, pre_cmds);
    }
    let Some(sdk_mouse) = to_sdk_mouse(mouse, rel_x, rel_y) else {
        return (false, pre_cmds);
    };
    let focus_res = {
        let SlotState::Running { wasm, layout, .. } = &mut slot.state else {
            return (false, pre_cmds);
        };
        if deferred && wasm.is_closed() {
            return (false, pre_cmds);
        }
        let Ok(mut dom) = wasm.session.dom.lock() else {
            return (false, pre_cmds);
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
    let (handled, cmds) = dispatch_focus_result(slot, focus_res, Some(sdk_mouse)).await;
    pre_cmds.extend(cmds);
    (handled, pre_cmds)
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
    let mut handled_any = false;
    let mut all_cmds = Vec::new();
    for dev in dom_events {
        let ev = match dev {
            DomUiEvent::Mouse { target, .. } => match &mouse_override {
                Some(m) => {
                    let mut m = m.clone();
                    m.target = target;
                    UiEvent::Mouse(m)
                }
                None => dom_event_to_ui_event(DomUiEvent::Mouse {
                    kind: String::new(),
                    button: String::new(),
                    x: 0,
                    y: 0,
                    modifiers: 0,
                    target,
                }),
            },
            other => dom_event_to_ui_event(other),
        };
        let outcome = match &slot.state {
            SlotState::Running {
                wasm,
                in_flight: None,
                ..
            } => {
                let fast_budget = fast_ack_budget(wasm.session.registry.call_timeout());
                wasm.dispatch_event(ev, fast_budget).await
            }
            SlotState::Running {
                in_flight: Some(_), ..
            }
            | SlotState::Faulted { .. } => break,
        };
        match outcome {
            DispatchOutcome::Ready { handled, cmds } => {
                handled_any |= handled;
                all_cmds.extend(cmds);
            }
            DispatchOutcome::Pending(ack) => {
                if let SlotState::Running { in_flight, .. } = &mut slot.state {
                    *in_flight = Some(ack);
                }
                break;
            }
            DispatchOutcome::Faulted(err) => {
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
            target,
        } => UiEvent::Mouse(SdkMouseEvent {
            kind,
            button,
            x,
            y,
            modifiers,
            target,
        }),
        DomUiEvent::Change { id, value } => UiEvent::Change { id, value },
        DomUiEvent::Submit { id, value } => UiEvent::Submit { id, value },
        DomUiEvent::Select { id, index } => UiEvent::Select { id, index },
        DomUiEvent::ActivateItem { id, index } => UiEvent::ActivateItem { id, index },
        DomUiEvent::Toggle { id, collapsed } => UiEvent::Toggle { id, collapsed },
    }
}

pub(super) async fn prepare_slot_layout(
    slot: &mut RouteSlot,
    rect: Rect,
    theme: &SurfaceTheme,
    deferred: bool,
) -> Vec<RouterCommand> {
    if let SlotState::Running { wasm, .. } = &mut slot.state
        && let Ok(mut dom) = wasm.session.dom.lock()
    {
        dom.viewport = rect;
        dom.theme = *theme;
    }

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

    if let SlotState::Running {
        wasm,
        layout,
        last_area,
        ..
    } = &mut slot.state
    {
        *last_area = rect;
        if let Ok(mut dom) = wasm.session.dom.lock() {
            dom.viewport = rect;
            dom.theme = *theme;
            layout.layout_if_needed(&mut dom, rect, theme);
        }
    }
    cmds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_central_host_route_extracts_permission_after_valueless_query_param() {
        let action = resolve_central_host_route(
            "local/caller",
            "/central/modules/local%2Fdemo?foo&permission=kernel%2Fhost%2Ffs",
            None,
        );
        assert_eq!(
            action,
            Some(HostAction::OpenModuleDetail {
                module_id: "local/demo".to_string(),
                permission: Some("kernel/host/fs".to_string()),
            })
        );
    }
}
