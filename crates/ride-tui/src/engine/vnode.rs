//! Host-side declarative `VNode` builder and instant one-shot `SurfaceDom`
//! painter for Layer 1 Meta screens, Chrome, and Host overlays.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};

use super::dom::{
    CollapsibleProps, InputProps, ModalProps, NodeId, NodeKind, SurfaceDom, VirtualListProps,
};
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

pub fn virtual_list(props: VirtualListProps, style: Style) -> HostVNode {
    HostVNode {
        kind: NodeKind::VirtualList(props),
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

pub fn render_vnode(frame: &mut Frame, area: Rect, theme: &SurfaceTheme, root: HostVNode) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let mut dom = SurfaceDom::new();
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
}
