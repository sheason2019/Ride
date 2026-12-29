//! Host-side declarative `VNode` builder and instant one-shot `SurfaceDom`
//! painter for Layer 1 Meta screens, Chrome, and Host overlays.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};

use super::dom::{CollapsibleProps, InputProps, ModalProps, NodeId, NodeKind, SurfaceDom};
use super::focus::{has_ancestor, modal_close_rect};
use super::layout::SurfaceLayout;
use super::render::paint_surface;
use super::style::{Style, TextAlign, TextSpan, TextWrap, Tone};
use super::theme::SurfaceTheme;
use super::widgets::list::ListItemData;

#[derive(Debug, Clone)]
pub struct HostVNode {
    pub kind: NodeKind,
    pub style: Style,
    pub children: Vec<HostVNode>,
    pub focused: bool,
}

impl HostVNode {
    pub fn focused(mut self) -> Self {
        self.focused = true;
        self
    }

    pub fn hover_surface(mut self) -> Self {
        self.style.hover_surface = true;
        self
    }
}

pub fn box_(style: Style, children: Vec<HostVNode>) -> HostVNode {
    HostVNode {
        kind: NodeKind::Box,
        style,
        children,
        focused: false,
    }
}

pub fn col(style: Style, children: Vec<HostVNode>) -> HostVNode {
    box_(style.dir(super::style::FlexDirection::Column), children)
}

pub fn row(style: Style, children: Vec<HostVNode>) -> HostVNode {
    box_(style.dir(super::style::FlexDirection::Row), children)
}

pub fn text(content: impl Into<String>, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::Text {
            content: content.into(),
            wrap: TextWrap::Wrap,
            align: TextAlign::Left,
        },
        style,
        children: Vec::new(),
        focused: false,
    }
}

pub fn text_trunc(content: impl Into<String>, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::Text {
            content: content.into(),
            wrap: TextWrap::Truncate,
            align: TextAlign::Left,
        },
        style,
        children: Vec::new(),
        focused: false,
    }
}

pub fn rich_text(spans: Vec<TextSpan>, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::RichText {
            spans,
            wrap: TextWrap::NoWrap,
            align: TextAlign::Left,
        },
        style,
        children: Vec::new(),
        focused: false,
    }
}

pub fn rich_text_align(spans: Vec<TextSpan>, align: TextAlign, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::RichText {
            spans,
            wrap: TextWrap::NoWrap,
            align,
        },
        style,
        children: Vec::new(),
        focused: false,
    }
}

pub fn markdown(content: impl Into<String>, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::Markdown {
            content: content.into(),
            streaming: false,
            dimmed: false,
        },
        style,
        children: Vec::new(),
        focused: false,
    }
}

pub fn input(props: InputProps, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::Input(props),
        style,
        children: Vec::new(),
        focused: false,
    }
}

pub fn list(
    items: Vec<ListItemData>,
    selected: Option<u32>,
    empty_text: Option<String>,
    style: Style,
) -> HostVNode {
    HostVNode {
        kind: NodeKind::List {
            items,
            selected,
            empty_text,
        },
        style,
        children: Vec::new(),
        focused: false,
    }
}

pub fn collapsible(props: CollapsibleProps, style: Style, children: Vec<HostVNode>) -> HostVNode {
    HostVNode {
        kind: NodeKind::Collapsible(props),
        style,
        children,
        focused: false,
    }
}

pub fn modal(props: ModalProps, style: Style, children: Vec<HostVNode>) -> HostVNode {
    HostVNode {
        kind: NodeKind::Modal(props),
        style,
        children,
        focused: false,
    }
}

pub fn rich_text_trunc(spans: Vec<TextSpan>, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::RichText {
            spans,
            wrap: TextWrap::Truncate,
            align: TextAlign::Left,
        },
        style,
        children: Vec::new(),
        focused: false,
    }
}

pub fn text_align(content: impl Into<String>, align: TextAlign, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::Text {
            content: content.into(),
            wrap: TextWrap::Wrap,
            align,
        },
        style,
        children: Vec::new(),
        focused: false,
    }
}

pub fn spinner(label: Option<String>, tone: Tone, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::Spinner { label, tone },
        style,
        children: Vec::new(),
        focused: false,
    }
}

pub fn divider(label: Option<String>, vertical: bool, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::Divider { label, vertical },
        style,
        children: Vec::new(),
        focused: false,
    }
}

fn materialize(dom: &mut SurfaceDom, node: HostVNode, focused_id: &mut Option<NodeId>) -> NodeId {
    let id = dom.create_node(node.kind, node.style);
    if node.focused {
        *focused_id = Some(id);
    }
    for child in node.children {
        let cid = materialize(dom, child, focused_id);
        dom.append_child(id, cid);
    }
    id
}

pub fn mount_vnode_tree(dom: &mut SurfaceDom, root: HostVNode) {
    dom.host_vnode = true;
    let mut focused = None;
    let root_id = materialize(dom, root, &mut focused);
    dom.set_root(root_id);
    if let Some(fid) = focused {
        dom.focus(fid);
    } else {
        dom.blur();
    }
    dom.commit();
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostMouseHit {
    None,
    ModalDismiss,
    ModalAbsorbed,
    ListItem(usize),
    Target(String),
}

#[derive(Debug, Clone, Default)]
pub struct HostHitMap {
    pub modal: Option<(Rect, Option<Rect>, bool)>,
    pub targets: Vec<(Rect, String)>,
    pub lists: Vec<(Rect, usize, usize)>,
}

impl HostHitMap {
    pub fn hit_test(&self, col: u16, row: u16) -> HostMouseHit {
        let pt = Position::new(col, row);
        if let Some((outer, close_rect, dismissible)) = self.modal {
            if !outer.contains(pt) {
                return if dismissible {
                    HostMouseHit::ModalDismiss
                } else {
                    HostMouseHit::ModalAbsorbed
                };
            }
            if dismissible && close_rect.is_some_and(|r| r.contains(pt)) {
                return HostMouseHit::ModalDismiss;
            }
        }
        for &(inner, scroll, count) in self.lists.iter().rev() {
            if inner.contains(pt) {
                let idx = scroll + (row - inner.y) as usize;
                if idx < count {
                    return HostMouseHit::ListItem(idx);
                }
            }
        }
        for (rect, id) in self.targets.iter().rev() {
            if rect.contains(pt) {
                return HostMouseHit::Target(id.clone());
            }
        }
        if self.modal.is_some() {
            HostMouseHit::ModalAbsorbed
        } else {
            HostMouseHit::None
        }
    }
}

pub fn render_vnode(frame: &mut Frame, area: Rect, theme: &SurfaceTheme, root: HostVNode) {
    let mut unused = HostHitMap::default();
    render_vnode_interactive(frame, area, theme, root, &mut unused, None);
}

pub fn render_vnode_interactive(
    frame: &mut Frame,
    area: Rect,
    theme: &SurfaceTheme,
    root: HostVNode,
    hits: &mut HostHitMap,
    hover_pos: Option<(u16, u16)>,
) {
    *hits = HostHitMap::default();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let mut dom = SurfaceDom::new();
    dom.hover_pos = hover_pos;
    mount_vnode_tree(&mut dom, root);
    let mut layout = SurfaceLayout::default();
    layout.recompute(&mut dom, area, theme);
    let out = paint_surface(&mut dom, &layout, theme, frame.buffer_mut(), area, 0);
    if let Some((cx, cy)) = out.cursor
        && cx < frame.area().right()
        && cy < frame.area().bottom()
    {
        frame.set_cursor_position(Position::new(cx, cy));
    }

    let modal_id = layout.modal_cards.keys().next().copied();
    if let Some(mid) = modal_id
        && let Some(&(outer, header_inner, _)) = layout.modal_cards.get(&mid)
    {
        let dismissible = matches!(
            dom.committed.nodes.get(&mid).map(|e| &e.kind),
            Some(NodeKind::Modal(props)) if props.dismissible
        );
        let close_rect = dismissible.then(|| modal_close_rect(header_inner));
        hits.modal = Some((outer, close_rect, dismissible));
    }

    for &nid in &layout.hit_order {
        if let Some(mid) = modal_id
            && !has_ancestor(&dom, nid, mid)
        {
            continue;
        }
        let Some(entry) = dom.committed.nodes.get(&nid) else {
            continue;
        };
        if let Some(ref id) = entry.style.id
            && let Some(&r) = layout.rects.get(&nid)
        {
            hits.targets.push((r, id.clone()));
        }
        if let NodeKind::List { ref items, .. } = entry.kind
            && let Some(&lr) = layout.layout_rects.get(&nid)
            && let Some(&clipped) = layout.rects.get(&nid)
            && let Some(inner) = lr.inset(&entry.style).intersect_rect(clipped)
        {
            let scroll = dom.widgets.list_states.get(&nid).map_or(0, |s| s.scroll);
            hits.lists.push((inner, scroll, items.len()));
        }
    }
}
