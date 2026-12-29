//! Host Ink.js-style declarative Terminal DOM engine (`SurfaceDom`, `taffy` Flexbox
//! layout, CJK-safe buffer painter, focus arbitration, and native widgets).

pub mod dom;
pub mod focus;
pub mod layout;
pub mod render;
pub mod render_card;
pub mod style;
pub mod theme;
pub mod vnode;
pub mod widgets;

pub use dom::{DomUiEvent, InputProps, ModalProps, NodeId, NodeKind, SurfaceDom};
pub use focus::{
    FocusResult, HoverTarget, handle_key_event, handle_mouse_event, handle_paste_event,
    resolve_hover_target,
};
pub use layout::{LayoutRect, SurfaceLayout, measure_client_size, measure_node};
pub use render::{
    RenderOutput, apply_backdrop_scrim, blit_safe, guard_rect_edges, guard_wide_glyph_at,
    paint_card_shadow, paint_surface, paint_two_tone_card,
};
pub use style::{
    Align, BorderStyle, Dimension, FlexDirection, Justify, Overflow, Spacing, Style, SurfaceTone,
    TextAlign, TextSpan, TextWrap, Tone,
};
pub use theme::{SurfaceTheme, ThemeBrightness};
pub use vnode::{HostHitMap, HostMouseHit, HostVNode, render_vnode, render_vnode_interactive};

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::{Position, Rect};
    use unicode_width::UnicodeWidthStr;

    use super::dom::{CollapsibleProps, InputProps, NodeKind, SurfaceDom};
    use super::focus::{
        FocusResult, HoverTarget, handle_key_event, handle_mouse_event, resolve_hover_target,
    };
    use super::layout::{SurfaceLayout, measure_client_size, measure_node};
    use super::render::paint_surface;
    use super::style::{Overflow, Style, SurfaceTone, TextAlign, TextWrap, Tone};
    use super::theme::SurfaceTheme;
    use super::vnode::{col, text};

    #[test]
    fn engine_layout_focus_input_cjk_and_scroll_clip_contract() {
        let mut dom = SurfaceDom::new();
        dom.viewport = Rect::new(0, 0, 25, 10);
        let root = dom.create_node(NodeKind::Box, Style::col().w(25).h(10));
        let main_slot = dom.create_node(NodeKind::Box, Style::col().grow(1.0));
        let scroll_box = dom.create_node(
            NodeKind::Box,
            Style::col()
                .grow(1.0)
                .overflow(Overflow::Hidden)
                .with_id("history"),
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
        for i in 0..12 {
            let line = dom.create_node(
                NodeKind::Text {
                    content: format!("msg-{i}"),
                    wrap: TextWrap::NoWrap,
                    align: TextAlign::Left,
                },
                Style::default().h(1),
            );
            dom.append_child(scroll_box, line);
        }
        dom.append_child(main_slot, scroll_box);
        dom.append_child(root, main_slot);
        dom.append_child(root, input_id);
        dom.set_root(root);
        dom.focus(input_id);

        // Staging client_size must return exact inner viewport (25x9) without pushing footer off.
        assert_eq!(measure_client_size(&mut dom, scroll_box), (25, 9));
        // Scroll to bottom: 12 items in 9-row viewport => offset 3 shows msg-3..msg-11.
        dom.set_scroll_offset(scroll_box, 0, 3);
        dom.commit();
        assert!(dom.is_input_focused());

        let theme = SurfaceTheme::dark(None);
        let area = Rect::new(0, 0, 25, 10);
        let mut layout = SurfaceLayout::default();
        layout.layout_if_needed(&mut dom, area, &theme);
        assert_eq!(layout.rects[&input_id], Rect::new(0, 9, 25, 1));
        assert_eq!(layout.rects[&scroll_box], Rect::new(0, 0, 25, 9));

        let backend = TestBackend::new(25, 10);
        let mut term = Terminal::new(backend).unwrap();
        let completed = term
            .draw(|f| {
                let out = paint_surface(&mut dom, &layout, &theme, f.buffer_mut(), area, 0);
                assert_eq!(out.cursor, Some((4, 9)));
                f.set_cursor_position(Position::new(4, 9));
            })
            .unwrap();
        let row0: String = (0..25).map(|x| completed.buffer[(x, 0)].symbol()).collect();
        let row8: String = (0..25).map(|x| completed.buffer[(x, 8)].symbol()).collect();
        let last_row: String = (0..25).map(|x| completed.buffer[(x, 9)].symbol()).collect();
        assert!(row0.starts_with("msg-3"), "{row0:?}");
        assert!(row8.starts_with("msg-11"), "{row8:?}");
        assert!(last_row.contains("你 好"), "{last_row:?}");
        assert!(completed.buffer[(24, 9)].symbol().width() <= 1);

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
    fn overflow_hidden_clips_partial_multiline_text_and_resolves_mouse_target() {
        let mut dom = SurfaceDom::new();
        dom.viewport = Rect::new(0, 0, 20, 4);
        let root = dom.create_node(
            NodeKind::Box,
            Style::col()
                .w(20)
                .h(4)
                .overflow(Overflow::Hidden)
                .with_id("history"),
        );
        let msg = dom.create_node(
            NodeKind::Text {
                content: "L0\nL1\nL2\nL3\nL4\nL5".into(),
                wrap: TextWrap::Wrap,
                align: TextAlign::Left,
            },
            Style::default(),
        );
        let coll = dom.create_node(
            NodeKind::Collapsible(CollapsibleProps {
                header: "Tool".into(),
                summary: None,
                badge: None,
                badge_tone: Tone::Default,
                collapsed: true,
            }),
            Style::col().with_id("tool-row"),
        );
        assert_eq!(measure_node(&mut dom, msg, 20), (2, 6));
        dom.append_child(root, msg);
        dom.append_child(root, coll);
        dom.set_root(root);
        // Scroll down 3 rows: visible rows are L3, L4, L5, and `coll` at y=3.
        dom.set_scroll_offset(root, 0, 3);
        dom.commit();

        let theme = SurfaceTheme::dark(None);
        let area = Rect::new(0, 0, 20, 4);
        let mut layout = SurfaceLayout::default();
        layout.layout_if_needed(&mut dom, area, &theme);

        let backend = TestBackend::new(20, 4);
        let mut term = Terminal::new(backend).unwrap();
        let completed = term
            .draw(|f| {
                let _ = paint_surface(&mut dom, &layout, &theme, f.buffer_mut(), area, 0);
            })
            .unwrap();
        let lines: Vec<String> = (0..4)
            .map(|y| {
                (0..20)
                    .map(|x| completed.buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect();
        assert_eq!(lines[0], "L3");
        assert_eq!(lines[1], "L4");
        assert_eq!(lines[2], "L5");
        assert!(lines[3].contains("▸ Tool"), "{:?}", lines[3]);

        // Scroll wheel over collapsible bubbles up to overflow:hidden ancestor "history".
        let wheel = MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 2,
            row: 3,
            modifiers: KeyModifiers::NONE,
        };
        let res_wheel = handle_mouse_event(&mut dom, &layout, &wheel, 2, 3, 0);
        assert!(
            matches!(res_wheel, FocusResult::Events(ref e) if matches!(&e[0], super::DomUiEvent::Mouse { kind, target: Some(t), .. } if kind == "scroll-up" && t == "history"))
        );

        // Left-click over collapsible resolves to "tool-row" and toggles it.
        let click = MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 2,
            row: 3,
            modifiers: KeyModifiers::NONE,
        };
        let res_click = handle_mouse_event(&mut dom, &layout, &click, 2, 3, 0);
        assert!(
            matches!(res_click, FocusResult::Events(ref e) if matches!(&e[0], super::DomUiEvent::Toggle { id, .. } if id == "tool-row") && matches!(&e[1], super::DomUiEvent::Mouse { target: Some(t), .. } if t == "tool-row"))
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
    fn guest_auto_root_pins_footer_to_bottom_and_measures_empty_scroll_viewport() {
        let mut dom = SurfaceDom::new();
        dom.viewport = Rect::new(0, 0, 80, 24);
        let root = dom.create_node(NodeKind::Box, Style::col().grow(1.0));
        let main_slot = dom.create_node(
            NodeKind::Box,
            Style::col().grow(1.0).overflow(Overflow::Hidden),
        );
        let history_box = dom.create_node(
            NodeKind::Box,
            Style::col()
                .grow(1.0)
                .overflow(Overflow::Hidden)
                .with_id("history"),
        );
        let divider = dom.create_node(
            NodeKind::Divider {
                label: Some("⠋ 正在回复…".into()),
                vertical: false,
            },
            Style::col().fg(Tone::Secondary),
        );
        let composer = dom.create_node(NodeKind::Box, Style::col().h(3));
        let status = dom.create_node(NodeKind::Box, Style::col().h(2));
        dom.append_child(main_slot, history_box);
        dom.append_child(composer, divider);
        dom.append_child(root, main_slot);
        dom.append_child(root, composer);
        dom.append_child(root, status);
        dom.set_root(root);

        assert_eq!(measure_client_size(&mut dom, history_box), (80, 19));
        dom.commit();

        let theme = SurfaceTheme::dark(None);
        let area = Rect::new(0, 0, 80, 24);
        let mut layout = SurfaceLayout::default();
        layout.layout_if_needed(&mut dom, area, &theme);
        assert_eq!(layout.rects[&history_box], Rect::new(0, 0, 80, 19));
        assert_eq!(layout.rects[&composer], Rect::new(0, 19, 80, 3));
        assert_eq!(layout.rects[&status], Rect::new(0, 22, 80, 2));

        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let row_at = |t: &mut Terminal<TestBackend>, d: &mut SurfaceDom, tick_ms: u64| -> String {
            let done = t
                .draw(|f| {
                    let _ = paint_surface(d, &layout, &theme, f.buffer_mut(), area, tick_ms);
                })
                .unwrap();
            let mut out = String::new();
            let mut x = 0;
            while x < 30 {
                let sym = done.buffer[(x, 19)].symbol();
                out.push_str(sym);
                x += sym.width().max(1) as u16;
            }
            out
        };
        let f0 = row_at(&mut term, &mut dom, 0);
        let f1 = row_at(&mut term, &mut dom, 80);
        assert!(f0.starts_with("── ⠋ 正在回复… ─"), "{f0:?}");
        assert!(f1.starts_with("── ⠙ 正在回复… ─"), "{f1:?}");
    }

    #[test]
    fn guest_text_with_semantic_id_hovers_without_lighting_box_containers() {
        let mut dom = SurfaceDom::new();
        let root = dom.create_node(NodeKind::Box, Style::col().w(40).h(6).with_id("history"));
        let btn = dom.create_node(
            NodeKind::Text {
                content: " 返回对话 ".into(),
                wrap: TextWrap::NoWrap,
                align: TextAlign::Left,
            },
            Style::default().h(1).with_id("agents-back"),
        );
        dom.append_child(root, btn);
        dom.set_root(root);
        dom.commit();

        let theme = SurfaceTheme::dark(None);
        let mut layout = SurfaceLayout::default();
        layout.layout_if_needed(&mut dom, Rect::new(0, 0, 40, 6), &theme);

        dom.hover_pos = Some((2, 0));
        assert_eq!(resolve_hover_target(&dom, &layout), HoverTarget::Node(btn));

        dom.hover_pos = Some((2, 3));
        assert_eq!(resolve_hover_target(&dom, &layout), HoverTarget::None);
    }

    #[test]
    fn measure_node_matches_laid_out_row_heights_on_wide_viewport() {
        let mut dom = SurfaceDom::new();
        dom.viewport = Rect::new(0, 0, 200, 40);
        let root = dom.create_node(NodeKind::Box, Style::col().w(200).h(40));
        let history_box = dom.create_node(
            NodeKind::Box,
            Style::col()
                .grow(1.0)
                .overflow(Overflow::Hidden)
                .with_id("history"),
        );

        let user_row = dom.create_node(NodeKind::Box, Style::col().pad_hv(0, 1));
        let user_line = dom.create_node(NodeKind::Box, Style::row().gap(1).pad_hv(1, 0));
        let user_glyph = dom.create_node(
            NodeKind::Text {
                content: "◆".into(),
                wrap: TextWrap::NoWrap,
                align: TextAlign::Left,
            },
            Style::default(),
        );
        let user_text = dom.create_node(
            NodeKind::Text {
                content: "你好世界".repeat(30),
                wrap: TextWrap::Wrap,
                align: TextAlign::Left,
            },
            Style::col().grow(1.0),
        );
        dom.append_child(user_line, user_glyph);
        dom.append_child(user_line, user_text);
        dom.append_child(user_row, user_line);

        let assistant_row = dom.create_node(NodeKind::Box, Style::col().pad_hv(0, 1));
        let assistant_line = dom.create_node(NodeKind::Box, Style::row().gap(1).pad_hv(1, 0));
        let assistant_glyph = dom.create_node(
            NodeKind::Text {
                content: "●".into(),
                wrap: TextWrap::NoWrap,
                align: TextAlign::Left,
            },
            Style::default(),
        );
        let assistant_md = dom.create_node(
            NodeKind::Markdown {
                content: "word ".repeat(32).trim().to_string(),
                streaming: false,
                dimmed: false,
            },
            Style::col().grow(1.0),
        );
        dom.append_child(assistant_line, assistant_glyph);
        dom.append_child(assistant_line, assistant_md);
        dom.append_child(assistant_row, assistant_line);

        let measured_user_h = measure_node(&mut dom, user_row, 200).1;
        let measured_assistant_h = measure_node(&mut dom, assistant_row, 200).1;

        dom.append_child(history_box, user_row);
        dom.append_child(history_box, assistant_row);
        dom.append_child(root, history_box);
        dom.set_root(root);
        dom.commit();

        let theme = SurfaceTheme::dark(None);
        let mut layout = SurfaceLayout::default();
        layout.layout_if_needed(&mut dom, Rect::new(0, 0, 200, 40), &theme);

        assert_eq!(layout.layout_rects[&user_row].height, measured_user_h);
        assert_eq!(
            layout.layout_rects[&assistant_row].height,
            measured_assistant_h
        );
        // 240-col CJK text fits in 2 lines at 200 cols (+2 pad_hv), not 4 lines at 80 cols.
        assert_eq!(measured_user_h, 4);
        // 160-col Markdown text fits in 1 line at 200 cols (+2 pad_hv), not 3 lines at 80 cols.
        assert_eq!(measured_assistant_h, 3);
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
