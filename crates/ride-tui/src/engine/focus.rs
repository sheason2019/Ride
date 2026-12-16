//! Focus traversal, mouse hit-testing, native widget input arbitration, and
//! `intercept_keys` routing.

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};

use super::dom::{DomUiEvent, NodeEntry, NodeId, NodeKind, SurfaceDom};
use super::layout::SurfaceLayout;
use super::widgets::editor::EditorKeyAction;
use super::widgets::list::ListKeyOutcome;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusResult {
    /// Handled entirely by a native widget without needing a guest event.
    ConsumedNoEvent,
    /// Native widget handled input and produced high-level DOM events for the guest.
    Events(Vec<DomUiEvent>),
    /// Not consumed locally (or matched `intercept_keys` / `Esc`); forward raw event.
    Passthrough,
}

pub fn handle_key_event(
    dom: &mut SurfaceDom,
    layout: &SurfaceLayout,
    key: &KeyEvent,
    key_code: &str,
    modifiers: u8,
) -> FocusResult {
    let focused = dom.committed.focused;
    if let Some(fid) = focused
        && let Some(entry) = dom.committed.nodes.get(&fid).cloned()
    {
        match &entry.kind {
            NodeKind::Input(props) => {
                let inner_w = layout
                    .rects
                    .get(&fid)
                    .map(|r| r.width.saturating_sub(entry.style.inset_x()).max(1) as usize)
                    .unwrap_or(80);
                let action = {
                    let ed = dom.widgets.editors.entry(fid).or_default();
                    ed.text_width = inner_w;
                    ed.handle_key(
                        key,
                        props.multiline,
                        props.submit_on_enter,
                        &props.intercept_keys,
                    )
                };
                match action {
                    EditorKeyAction::Changed => {
                        let value = dom
                            .widgets
                            .editors
                            .get(&fid)
                            .map(|e| e.input.clone())
                            .unwrap_or_default();
                        sync_input_value_in_snapshots(dom, fid, value.clone());
                        dom.commit_seq = dom.commit_seq.wrapping_add(1);
                        let id = dom.node_semantic_id(fid);
                        return FocusResult::Events(vec![DomUiEvent::Change { id, value }]);
                    }
                    EditorKeyAction::Submitted => {
                        let value = dom
                            .widgets
                            .editors
                            .get(&fid)
                            .map(|e| e.input.clone())
                            .unwrap_or_default();
                        let id = dom.node_semantic_id(fid);
                        return FocusResult::Events(vec![DomUiEvent::Submit { id, value }]);
                    }
                    EditorKeyAction::Moved => {
                        dom.commit_seq = dom.commit_seq.wrapping_add(1);
                        return FocusResult::ConsumedNoEvent;
                    }
                    EditorKeyAction::Passthrough => {}
                }
            }
            NodeKind::List {
                items, selected, ..
            } => {
                let rows = layout
                    .rects
                    .get(&fid)
                    .map(|r| r.height.saturating_sub(entry.style.inset_y()).max(1) as usize)
                    .unwrap_or(10);
                let st = dom.widgets.list_states.entry(fid).or_default();
                match st.handle_key(key, items, *selected, rows) {
                    ListKeyOutcome::Selected(idx) => {
                        sync_list_selection(dom, fid, idx);
                        dom.commit_seq = dom.commit_seq.wrapping_add(1);
                        let id = dom.node_semantic_id(fid);
                        return FocusResult::Events(vec![DomUiEvent::Select { id, index: idx }]);
                    }
                    ListKeyOutcome::Activated(idx) => {
                        let id = dom.node_semantic_id(fid);
                        return FocusResult::Events(vec![DomUiEvent::ActivateItem {
                            id,
                            index: idx,
                        }]);
                    }
                    ListKeyOutcome::Passthrough => {}
                }
            }
            NodeKind::Collapsible(_) => {
                if matches!(key.code, KeyCode::Enter | KeyCode::Char(' '))
                    && let Some(next_collapsed) = toggle_collapsible(dom, fid)
                {
                    dom.commit_seq = dom.commit_seq.wrapping_add(1);
                    let id = dom.node_semantic_id(fid);
                    return FocusResult::Events(vec![DomUiEvent::Toggle {
                        id,
                        collapsed: next_collapsed,
                    }]);
                }
            }
            NodeKind::VirtualList(props) => {
                let page_h = layout
                    .virtual_inners
                    .get(&fid)
                    .map(|r| r.height.max(1) as i32)
                    .unwrap_or(10);
                let delta = match key.code {
                    KeyCode::PageUp => -(page_h.saturating_sub(1).max(1)),
                    KeyCode::PageDown => page_h.saturating_sub(1).max(1),
                    _ => 0,
                };
                if delta != 0 {
                    scroll_virtual_list(
                        dom,
                        fid,
                        props.total_count,
                        props.estimated_item_height,
                        page_h as u16,
                        delta,
                    );
                    dom.commit_seq = dom.commit_seq.wrapping_add(1);
                    return FocusResult::ConsumedNoEvent;
                }
            }
            _ => {}
        }
    }

    if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
        let forward = key.code == KeyCode::Tab;
        if cycle_focus(dom, forward) {
            dom.commit_seq = dom.commit_seq.wrapping_add(1);
            return FocusResult::ConsumedNoEvent;
        }
    }

    FocusResult::Events(vec![DomUiEvent::Key {
        code: key_code.to_string(),
        modifiers,
    }])
}

pub fn handle_paste_event(dom: &mut SurfaceDom, text: &str) -> FocusResult {
    if let Some(fid) = dom.committed.focused
        && let Some(NodeEntry {
            kind: NodeKind::Input(props),
            ..
        }) = dom.committed.nodes.get(&fid)
    {
        let clean = if props.multiline {
            text.to_string()
        } else {
            text.chars().filter(|c| !matches!(c, '\n' | '\r')).collect()
        };
        let value = {
            let ed = dom.widgets.editors.entry(fid).or_default();
            ed.insert(&clean);
            ed.input.clone()
        };
        sync_input_value_in_snapshots(dom, fid, value.clone());
        dom.commit_seq = dom.commit_seq.wrapping_add(1);
        let id = dom.node_semantic_id(fid);
        return FocusResult::Events(vec![DomUiEvent::Change { id, value }]);
    }
    FocusResult::Events(vec![DomUiEvent::Paste(text.to_string())])
}

pub fn handle_mouse_event(
    dom: &mut SurfaceDom,
    layout: &SurfaceLayout,
    mouse: &MouseEvent,
    rel_x: u16,
    rel_y: u16,
    modifiers: u8,
) -> FocusResult {
    let (kind_str, btn_str) = mouse_names(mouse);
    if matches!(
        mouse.kind,
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
    ) {
        let delta = if mouse.kind == MouseEventKind::ScrollUp {
            -3
        } else {
            3
        };
        if let Some(vid) = layout.hit_order.iter().rev().copied().find(|id| {
            layout
                .rects
                .get(id)
                .is_some_and(|r| r.contains((rel_x, rel_y).into()))
                && matches!(
                    dom.committed.nodes.get(id).map(|e| &e.kind),
                    Some(NodeKind::VirtualList(_))
                )
        }) && let Some(NodeEntry {
            kind: NodeKind::VirtualList(props),
            ..
        }) = dom.committed.nodes.get(&vid).cloned()
        {
            let vh = layout
                .virtual_inners
                .get(&vid)
                .map(|r| r.height)
                .unwrap_or(10);
            scroll_virtual_list(
                dom,
                vid,
                props.total_count,
                props.estimated_item_height,
                vh,
                delta,
            );
            dom.commit_seq = dom.commit_seq.wrapping_add(1);
            return FocusResult::ConsumedNoEvent;
        }
    }

    if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        && let Some(hit_id) = layout.hit_order.iter().rev().copied().find(|id| {
            layout
                .rects
                .get(id)
                .is_some_and(|r| r.contains((rel_x, rel_y).into()))
                && dom.committed.nodes.get(id).is_some_and(is_node_interactive)
        })
    {
        dom.focus(hit_id);
        dom.commit_seq = dom.commit_seq.wrapping_add(1);
        if matches!(
            dom.committed.nodes.get(&hit_id).map(|e| &e.kind),
            Some(NodeKind::Collapsible(_))
        ) && let Some(rect) = layout.rects.get(&hit_id)
            && rel_y == rect.y
            && let Some(collapsed) = toggle_collapsible(dom, hit_id)
        {
            let id = dom.node_semantic_id(hit_id);
            return FocusResult::Events(vec![
                DomUiEvent::Toggle { id, collapsed },
                DomUiEvent::Mouse {
                    kind: kind_str.to_string(),
                    button: btn_str.to_string(),
                    x: rel_x,
                    y: rel_y,
                    modifiers,
                },
            ]);
        }
    }

    FocusResult::Events(vec![DomUiEvent::Mouse {
        kind: kind_str.to_string(),
        button: btn_str.to_string(),
        x: rel_x,
        y: rel_y,
        modifiers,
    }])
}

fn mouse_names(mouse: &MouseEvent) -> (&'static str, &'static str) {
    let (kind, btn) = match mouse.kind {
        MouseEventKind::Down(b) => ("down", Some(b)),
        MouseEventKind::Up(b) => ("up", Some(b)),
        MouseEventKind::Drag(b) => ("drag", Some(b)),
        MouseEventKind::Moved => ("move", None),
        MouseEventKind::ScrollUp => ("scroll-up", None),
        MouseEventKind::ScrollDown => ("scroll-down", None),
        MouseEventKind::ScrollLeft => ("scroll-left", None),
        MouseEventKind::ScrollRight => ("scroll-right", None),
    };
    let button = match btn {
        Some(MouseButton::Left) => "left",
        Some(MouseButton::Right) => "right",
        Some(MouseButton::Middle) => "middle",
        None => "none",
    };
    (kind, button)
}

fn is_node_interactive(entry: &NodeEntry) -> bool {
    entry.style.focusable
        || matches!(
            entry.kind,
            NodeKind::Input(_)
                | NodeKind::List { .. }
                | NodeKind::Collapsible(_)
                | NodeKind::VirtualList(_)
        )
}

fn cycle_focus(dom: &mut SurfaceDom, forward: bool) -> bool {
    let mut order = Vec::new();
    if let Some(root) = dom.committed.root {
        collect_focusables(dom, root, &mut order);
    }
    if order.is_empty() {
        return false;
    }
    let next = match dom
        .committed
        .focused
        .and_then(|f| order.iter().position(|&id| id == f))
    {
        Some(idx) if forward => order[(idx + 1) % order.len()],
        Some(idx) => order[(idx + order.len() - 1) % order.len()],
        None if forward => order[0],
        None => order[order.len() - 1],
    };
    dom.focus(next);
    true
}

fn collect_focusables(dom: &SurfaceDom, id: NodeId, out: &mut Vec<NodeId>) {
    let Some(entry) = dom.committed.nodes.get(&id) else {
        return;
    };
    if is_node_interactive(entry) {
        out.push(id);
    }
    let collapsed = matches!(&entry.kind, NodeKind::Collapsible(p) if p.collapsed);
    if !collapsed {
        for &cid in &entry.children {
            collect_focusables(dom, cid, out);
        }
    }
}

fn sync_input_value_in_snapshots(dom: &mut SurfaceDom, id: NodeId, value: String) {
    if let Some(NodeEntry {
        kind: NodeKind::Input(props),
        ..
    }) = dom.committed.nodes.get_mut(&id)
    {
        props.value = value.clone();
    }
    if let Some(NodeEntry {
        kind: NodeKind::Input(props),
        ..
    }) = dom.staging.nodes.get_mut(&id)
    {
        props.value = value;
    }
}

fn sync_list_selection(dom: &mut SurfaceDom, id: NodeId, idx: u32) {
    if let Some(NodeEntry {
        kind: NodeKind::List { selected, .. },
        ..
    }) = dom.committed.nodes.get_mut(&id)
    {
        *selected = Some(idx);
    }
    if let Some(NodeEntry {
        kind: NodeKind::List { selected, .. },
        ..
    }) = dom.staging.nodes.get_mut(&id)
    {
        *selected = Some(idx);
    }
}

fn toggle_collapsible(dom: &mut SurfaceDom, id: NodeId) -> Option<bool> {
    let mut next_val = None;
    if let Some(NodeEntry {
        kind: NodeKind::Collapsible(props),
        ..
    }) = dom.committed.nodes.get_mut(&id)
    {
        props.collapsed = !props.collapsed;
        next_val = Some(props.collapsed);
    }
    if let Some(v) = next_val
        && let Some(NodeEntry {
            kind: NodeKind::Collapsible(props),
            ..
        }) = dom.staging.nodes.get_mut(&id)
    {
        props.collapsed = v;
    }
    next_val
}

pub fn scroll_virtual_list(
    dom: &mut SurfaceDom,
    vid: NodeId,
    total_count: u32,
    est: u16,
    viewport_h: u16,
    delta: i32,
) {
    let st = dom.widgets.vlist_states.entry(vid).or_default();
    let total_rows = st.total_rows(total_count, est);
    let max_scroll = total_rows.saturating_sub(viewport_h.max(1) as usize);
    let cur = st.scroll_from_top_rows as isize;
    let next = (cur + delta as isize).clamp(0, max_scroll as isize) as usize;
    st.scroll_from_top_rows = next;
    let at_bottom = next >= max_scroll;
    for nodes in [&mut dom.committed.nodes, &mut dom.staging.nodes] {
        if let Some(NodeEntry {
            kind: NodeKind::VirtualList(props),
            ..
        }) = nodes.get_mut(&vid)
        {
            props.stick_to_bottom = at_bottom;
        }
    }
}
