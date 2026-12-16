//! Host Ink.js-style declarative Terminal DOM engine (`SurfaceDom`, `taffy` Flexbox
//! layout, CJK-safe buffer painter, focus arbitration, and native widgets).

pub mod dom;
pub mod focus;
pub mod layout;
pub mod render;
pub mod style;
pub mod theme;
pub mod vnode;
pub mod widgets;

pub use dom::{DomUiEvent, InputProps, ModalProps, NodeId, NodeKind, SurfaceDom, VirtualListProps};
pub use focus::{FocusResult, handle_key_event, handle_mouse_event, handle_paste_event};
pub use layout::{SurfaceLayout, ViewportChange};
pub use render::{
    RenderOutput, apply_backdrop_scrim, blit_safe, guard_rect_edges, guard_wide_glyph_at,
    paint_card_shadow, paint_surface, paint_two_tone_card,
};
pub use style::{
    Align, BorderStyle, Dimension, FlexDirection, Justify, Overflow, Spacing, Style, SurfaceTone,
    TextAlign, TextSpan, TextWrap, Tone,
};
pub use theme::{SurfaceTheme, ThemeBrightness};
pub use vnode::{HostVNode, render_vnode};

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::{Position, Rect};
    use unicode_width::UnicodeWidthStr;

    use super::dom::{CollapsibleProps, InputProps, NodeKind, SurfaceDom, VirtualListProps};
    use super::focus::{FocusResult, handle_key_event};
    use super::layout::SurfaceLayout;
    use super::render::paint_surface;
    use super::style::{Style, SurfaceTone, TextAlign, TextWrap, Tone};
    use super::theme::SurfaceTheme;
    use super::vnode::{col, text};

    #[test]
    fn engine_layout_focus_input_cjk_and_virtual_list_contract() {
        let mut dom = SurfaceDom::new();
        let root = dom.create_node(NodeKind::Box, Style::col().w(25).h(10));
        let vlist = dom.create_node(
            NodeKind::VirtualList(VirtualListProps {
                total_count: 100,
                estimated_item_height: 1,
                stick_to_bottom: true,
                overscan: 2,
            }),
            Style::col().grow(1.0).with_id("history"),
        );
        let input_id = dom.create_node(
            NodeKind::Input(InputProps {
                value: "你好".into(),
                multiline: false,
                intercept_keys: vec!["Up".into()],
                ..InputProps::default()
            }),
            Style::default().h(1).with_id("composer"),
        );
        dom.append_child(root, vlist);
        dom.append_child(root, input_id);
        dom.set_root(root);
        dom.focus(input_id);
        dom.commit();
        assert!(dom.is_input_focused());

        let theme = SurfaceTheme::dark(None);
        let area = Rect::new(0, 0, 25, 10);
        let mut layout = SurfaceLayout::default();
        let changes = layout.layout_if_needed(&mut dom, area, &theme);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].semantic_id, "history");
        assert_eq!(changes[0].end, 100);
        assert!(changes[0].start <= 91);

        // Mount one visible slot and verify it paints cleanly.
        let slot_node = dom.create_node(
            NodeKind::Text {
                content: "bottom-msg".into(),
                wrap: TextWrap::NoWrap,
                align: TextAlign::Left,
            },
            Style::default().h(1),
        );
        dom.set_virtual_slot(vlist, 99, slot_node);
        dom.commit();
        layout.layout_if_needed(&mut dom, area, &theme);

        let backend = TestBackend::new(25, 10);
        let mut term = Terminal::new(backend).unwrap();
        let completed = term
            .draw(|f| {
                let out = paint_surface(&mut dom, &layout, &theme, f.buffer_mut(), area, 0);
                assert_eq!(out.cursor, Some((4, 9)));
                f.set_cursor_position(Position::new(4, 9));
            })
            .unwrap();
        let last_row: String = (0..25).map(|x| completed.buffer[(x, 9)].symbol()).collect();
        assert!(last_row.contains("你 好"), "{last_row:?}");
        assert!(completed.buffer[(24, 9)].symbol().width() <= 1);

        // Intercepted Up passes through; regular char mutates locally & emits Change.
        let res_up = handle_key_event(
            &mut dom,
            &layout,
            &KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            "Up",
            0,
        );
        assert!(
            matches!(res_up, FocusResult::Events(ref e) if matches!(e[0], super::DomUiEvent::Key { .. }))
        );

        let res_char = handle_key_event(
            &mut dom,
            &layout,
            &KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            "a",
            0,
        );
        assert!(
            matches!(res_char, FocusResult::Events(ref e) if matches!(&e[0], super::DomUiEvent::Change { id, value } if id == "composer" && value == "你好a"))
        );
    }

    #[test]
    fn collapsible_toggles_height_and_children_visibility() {
        let mut dom = SurfaceDom::new();
        let root = dom.create_node(NodeKind::Box, Style::col().w(40).h(10));
        let coll = dom.create_node(
            NodeKind::Collapsible(CollapsibleProps {
                header: "Tool".into(),
                summary: Some("ok".into()),
                badge: Some("10ms".into()),
                badge_tone: Tone::Success,
                collapsed: true,
            }),
            Style::col().bg(SurfaceTone::Elevated).with_id("tool-1"),
        );
        let body = dom.create_node(
            NodeKind::Text {
                content: "secret body".into(),
                wrap: TextWrap::Wrap,
                align: TextAlign::Left,
            },
            Style::default().h(1),
        );
        dom.append_child(coll, body);
        dom.append_child(root, coll);
        dom.set_root(root);
        dom.focus(coll);
        dom.commit();

        let theme = SurfaceTheme::dark(None);
        let area = Rect::new(0, 0, 40, 10);
        let mut layout = SurfaceLayout::default();
        layout.layout_if_needed(&mut dom, area, &theme);
        assert_eq!(layout.rects[&coll].height, 1);

        let toggled = handle_key_event(
            &mut dom,
            &layout,
            &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            "Enter",
            0,
        );
        assert!(
            matches!(toggled, FocusResult::Events(ref e) if matches!(&e[0], super::DomUiEvent::Toggle { id, collapsed: false } if id == "tool-1"))
        );

        layout.layout_if_needed(&mut dom, area, &theme);
        assert_eq!(layout.rects[&coll].height, 2);

        let backend = TestBackend::new(40, 10);
        let mut term = Terminal::new(backend).unwrap();
        let completed = term
            .draw(|f| {
                let _ = paint_surface(&mut dom, &layout, &theme, f.buffer_mut(), area, 0);
            })
            .unwrap();
        let dump: String = (0..10)
            .map(|y| {
                (0..40)
                    .map(|x| completed.buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            dump.contains("▾ Tool") && dump.contains("secret body"),
            "{dump}"
        );
    }

    #[test]
    fn vnode_smoke_renders_with_zero_panics() {
        let backend = TestBackend::new(30, 8);
        let mut term = Terminal::new(backend).unwrap();
        let theme = SurfaceTheme::light(None);
        let tree = col(
            Style::col().w(30).h(8).bg(SurfaceTone::Canvas),
            vec![text("hello", Style::default().fg(Tone::Accent))],
        );
        let completed = term
            .draw(|f| super::vnode::render_vnode(f, f.area(), &theme, tree))
            .unwrap();
        let row0: String = (0..5).map(|x| completed.buffer[(x, 0)].symbol()).collect();
        assert_eq!(row0, "hello");
    }
}
