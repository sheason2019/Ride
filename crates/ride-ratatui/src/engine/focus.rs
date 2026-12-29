//! Focus traversal, mouse hit-testing, native widget input arbitration, and
//! `intercept_keys` routing.

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use super::dom::{DomUiEvent, NodeEntry, NodeId, NodeKind, SurfaceDom};
use super::layout::SurfaceLayout;
use super::style::Overflow;
use super::widgets::editor::{EditorKeyAction, all_wrapped_rows, cursor_at_visual_pos};
use super::widgets::list::ListKeyOutcome;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum HoverTarget {
    #[default]
    None,
    ModalClose(NodeId),
    SemanticId(String),
    ListRow {
        node: NodeId,
        item_idx: usize,
    },
    CollapsibleHeader(NodeId),
    Node(NodeId),
}

pub fn modal_close_rect(header_inner: Rect) -> Rect {
    let cw = 6.min(header_inner.width);
    Rect::new(
        header_inner.right().saturating_sub(cw),
        header_inner.y,
        cw,
        header_inner.height,
    )
}

pub fn has_ancestor(dom: &SurfaceDom, mut id: NodeId, target: NodeId) -> bool {
    loop {
        if id == target {
            return true;
        }
        let Some(entry) = dom.committed.nodes.get(&id) else {
            return false;
        };
        let Some(parent) = entry.parent else {
            return false;
        };
        id = parent;
    }
}

pub fn resolve_hover_target(dom: &SurfaceDom, layout: &SurfaceLayout) -> HoverTarget {
    let Some((hx, hy)) = dom.hover_pos else {
        return HoverTarget::None;
    };
    let pt = Position::new(hx, hy);
    let modal_id = layout.modal_cards.keys().next().copied();
    if let Some(mid) = modal_id
        && let Some(&(outer, header_inner, _)) = layout.modal_cards.get(&mid)
    {
        if !outer.contains(pt) {
            return HoverTarget::None;
        }
        if matches!(
            dom.committed.nodes.get(&mid).map(|e| &e.kind),
            Some(NodeKind::Modal(props)) if props.dismissible
        ) && header_inner.height > 0
            && modal_close_rect(header_inner).contains(pt)
        {
            return HoverTarget::ModalClose(mid);
        }
    }

    for &nid in layout.hit_order.iter().rev() {
        if let Some(mid) = modal_id
            && !has_ancestor(dom, nid, mid)
        {
            continue;
        }
        let Some(&clipped) = layout.rects.get(&nid) else {
            continue;
        };
        if !clipped.contains(pt) {
            continue;
        }
        let Some(entry) = dom.committed.nodes.get(&nid) else {
            continue;
        };
        if let NodeKind::List { ref items, .. } = entry.kind
            && let Some(&lr) = layout.layout_rects.get(&nid)
            && let Some(inner) = lr.inset(&entry.style).intersect_rect(clipped)
            && inner.contains(pt)
        {
            let scroll = dom.widgets.list_states.get(&nid).map_or(0, |s| s.scroll);
            let idx = scroll + (hy - inner.y) as usize;
            if items.get(idx).is_some_and(|i| !i.disabled) {
                return HoverTarget::ListRow {
                    node: nid,
                    item_idx: idx,
                };
            }
            continue;
        }
        if dom.host_vnode {
            if let Some(ref id) = entry.style.id {
                return HoverTarget::SemanticId(id.clone());
            }
        } else {
            match &entry.kind {
                NodeKind::Collapsible(_)
                    if layout
                        .layout_rects
                        .get(&nid)
                        .is_some_and(|lr| lr.inset(&entry.style).y == hy as i32) =>
                {
                    return HoverTarget::CollapsibleHeader(nid);
                }
                NodeKind::Input(_) if dom.committed.focused != Some(nid) => {
                    return HoverTarget::Node(nid);
                }
                NodeKind::Text { .. } | NodeKind::RichText { .. } if entry.style.id.is_some() => {
                    return HoverTarget::Node(nid);
                }
                _ if entry.style.focusable => {
                    return HoverTarget::Node(nid);
                }
                _ => {}
            }
        }
    }
    HoverTarget::None
}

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
    dom.hover_pos = Some((rel_x, rel_y));
    if matches!(mouse.kind, MouseEventKind::Moved) {
        return FocusResult::ConsumedNoEvent;
    }
    let (kind_str, btn_str) = mouse_names(mouse);
    let is_scroll = matches!(
        mouse.kind,
        MouseEventKind::ScrollUp
            | MouseEventKind::ScrollDown
            | MouseEventKind::ScrollLeft
            | MouseEventKind::ScrollRight
    );
    let deepest_hit = layout.hit_order.iter().rev().copied().find(|id| {
        layout
            .rects
            .get(id)
            .is_some_and(|r| r.contains((rel_x, rel_y).into()))
    });
    let target = resolve_mouse_target(dom, deepest_hit, is_scroll);

    if matches!(
        mouse.kind,
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
    ) && let Some(res) = handle_mouse_scroll(
        dom,
        layout,
        mouse.kind == MouseEventKind::ScrollUp,
        (rel_x, rel_y, modifiers),
        (kind_str, btn_str, target.clone()),
    ) {
        return res;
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
        let entry = dom.committed.nodes.get(&hit_id).cloned();
        if let Some(entry) = entry {
            match &entry.kind {
                NodeKind::Collapsible(_)
                    if layout
                        .layout_rects
                        .get(&hit_id)
                        .is_some_and(|lr| rel_y as i32 == lr.y) =>
                {
                    if let Some(collapsed) = toggle_collapsible(dom, hit_id) {
                        let id = dom.node_semantic_id(hit_id);
                        return FocusResult::Events(vec![
                            DomUiEvent::Toggle { id, collapsed },
                            DomUiEvent::Mouse {
                                kind: kind_str.to_string(),
                                button: btn_str.to_string(),
                                x: rel_x,
                                y: rel_y,
                                modifiers,
                                target,
                            },
                        ]);
                    }
                }
                NodeKind::List { items, .. } => {
                    if let Some(inner) = layout
                        .layout_rects
                        .get(&hit_id)
                        .map(|lr| lr.inset(&entry.style))
                        && rel_y as i32 >= inner.y
                    {
                        let scroll = dom.widgets.list_states.get(&hit_id).map_or(0, |s| s.scroll);
                        let idx = scroll + (rel_y as i32 - inner.y) as usize;
                        if items.get(idx).is_some_and(|i| !i.disabled) {
                            sync_list_selection(dom, hit_id, idx as u32);
                            let id = dom.node_semantic_id(hit_id);
                            return FocusResult::Events(vec![
                                DomUiEvent::ActivateItem {
                                    id,
                                    index: idx as u32,
                                },
                                DomUiEvent::Mouse {
                                    kind: kind_str.to_string(),
                                    button: btn_str.to_string(),
                                    x: rel_x,
                                    y: rel_y,
                                    modifiers,
                                    target,
                                },
                            ]);
                        }
                    }
                }
                NodeKind::Input(props) => {
                    if let Some(inner) = layout
                        .layout_rects
                        .get(&hit_id)
                        .map(|lr| lr.inset(&entry.style))
                        && rel_x as i32 >= inner.x
                        && rel_y as i32 >= inner.y
                    {
                        let w = inner.width.max(1) as usize;
                        let ed = dom.widgets.editors.entry(hit_id).or_default();
                        let rendered = if props.password {
                            "•".repeat(ed.input.chars().count())
                        } else {
                            ed.input.clone()
                        };
                        ed.cursor = cursor_at_visual_pos(
                            &rendered,
                            ed.scroll + (rel_y as i32 - inner.y) as usize,
                            (rel_x as i32 - inner.x) as usize,
                            w,
                        );
                    }
                }
                _ => {}
            }
        }
    }

    FocusResult::Events(vec![DomUiEvent::Mouse {
        kind: kind_str.to_string(),
        button: btn_str.to_string(),
        x: rel_x,
        y: rel_y,
        modifiers,
        target,
    }])
}

fn handle_mouse_scroll(
    dom: &mut SurfaceDom,
    layout: &SurfaceLayout,
    up: bool,
    (rel_x, rel_y, modifiers): (u16, u16, u8),
    (kind_str, btn_str, target): (&str, &str, Option<String>),
) -> Option<FocusResult> {
    let delta = if up { -1isize } else { 1isize };
    if let Some(list_id) = layout.hit_order.iter().rev().copied().find(|id| {
        layout
            .rects
            .get(id)
            .is_some_and(|r| r.contains((rel_x, rel_y).into()))
            && matches!(
                dom.committed.nodes.get(id).map(|e| &e.kind),
                Some(NodeKind::List { .. })
            )
    }) && let Some(entry) = dom.committed.nodes.get(&list_id).cloned()
        && let NodeKind::List {
            items, selected, ..
        } = entry.kind
    {
        let rows = layout
            .rects
            .get(&list_id)
            .map(|r| r.height.saturating_sub(entry.style.inset_y()).max(1) as usize)
            .unwrap_or(10);
        let next = dom
            .widgets
            .list_states
            .entry(list_id)
            .or_default()
            .step_wheel(delta, &items, selected, rows);
        if let Some(next_idx) = next {
            sync_list_selection(dom, list_id, next_idx);
            dom.commit_seq = dom.commit_seq.wrapping_add(1);
            let id = dom.node_semantic_id(list_id);
            return Some(FocusResult::Events(vec![
                DomUiEvent::Select {
                    id,
                    index: next_idx,
                },
                DomUiEvent::Mouse {
                    kind: kind_str.to_string(),
                    button: btn_str.to_string(),
                    x: rel_x,
                    y: rel_y,
                    modifiers,
                    target,
                },
            ]));
        }
    } else if let Some(inp_id) = layout.hit_order.iter().rev().copied().find(|id| {
        layout
            .rects
            .get(id)
            .is_some_and(|r| r.contains((rel_x, rel_y).into()))
            && matches!(
                dom.committed.nodes.get(id).map(|e| &e.kind),
                Some(NodeKind::Input(p)) if p.multiline
            )
    }) && let Some(entry) = dom.committed.nodes.get(&inp_id).cloned()
        && let Some(inner) = layout
            .layout_rects
            .get(&inp_id)
            .map(|lr| lr.inset(&entry.style))
    {
        let w = inner.width.max(1) as usize;
        let rows = inner.height.max(1) as usize;
        let ed = dom.widgets.editors.entry(inp_id).or_default();
        let max_scroll = all_wrapped_rows(&ed.input, w).len().saturating_sub(rows);
        let next_scroll = if delta < 0 {
            ed.scroll.saturating_sub(1)
        } else {
            (ed.scroll + 1).min(max_scroll)
        };
        if next_scroll != ed.scroll {
            ed.scroll = next_scroll;
            dom.commit_seq = dom.commit_seq.wrapping_add(1);
            return Some(FocusResult::ConsumedNoEvent);
        }
    }
    None
}

fn resolve_mouse_target(
    dom: &SurfaceDom,
    deepest: Option<NodeId>,
    is_scroll: bool,
) -> Option<String> {
    let mut fallback: Option<String> = None;
    let mut cur = deepest;
    while let Some(id) = cur {
        let entry = dom.committed.nodes.get(&id)?;
        if let Some(sem_id) = &entry.style.id {
            if !is_scroll {
                return Some(sem_id.clone());
            }
            if entry.style.overflow == Overflow::Hidden {
                return Some(sem_id.clone());
            }
            if fallback.is_none() {
                fallback = Some(sem_id.clone());
            }
        }
        cur = entry.parent;
    }
    fallback
}

fn mouse_names(mouse: &MouseEvent) -> (&'static str, &'static str) {
    crate::terminal::input::mouse_names(mouse)
}

fn is_node_interactive(entry: &NodeEntry) -> bool {
    entry.style.focusable
        || matches!(
            entry.kind,
            NodeKind::Input(_) | NodeKind::List { .. } | NodeKind::Collapsible(_)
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
