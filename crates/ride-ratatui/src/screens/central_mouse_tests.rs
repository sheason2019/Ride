use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ride_kernel::module::{ModuleSource, ModuleView};
use ride_kernel::{
    CentralEntry, ConnectionState, ModuleSyncState, PermissionDecision, PermissionGrantView,
};

use super::{CentralAction, CentralScreen, CentralSubView};
use crate::engine::dom::{CollapsibleProps, DomUiEvent, InputProps, NodeKind, SurfaceDom};
use crate::engine::focus::{FocusResult, handle_mouse_event};
use crate::engine::layout::SurfaceLayout;
use crate::engine::render::paint_surface;
use crate::engine::widgets::list::ListItemData;
use crate::engine::{HostHitMap, Overflow, Style, SurfaceTheme, TextAlign, TextWrap, Tone};
use crate::shell::{TabStripProps, render_tab_strip};

fn mouse_move(col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Moved,
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn draw_buf(screen: &CentralScreen, w: u16, h: u16) -> Buffer {
    let theme = SurfaceTheme::dark(None);
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| screen.render(f, f.area(), &theme))
        .unwrap()
        .buffer
        .clone()
}

fn left_click(col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn wheel(up: bool, col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: if up {
            MouseEventKind::ScrollUp
        } else {
            MouseEventKind::ScrollDown
        },
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn draw(screen: &CentralScreen, w: u16, h: u16) {
    let theme = SurfaceTheme::dark(None);
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| screen.render(f, f.area(), &theme)).unwrap();
}

fn target_rect(screen: &CentralScreen, id: &str) -> Rect {
    let hm = screen.hit_map.borrow();
    hm.targets
        .iter()
        .rev()
        .find(|(_, tid)| tid == id)
        .map(|(r, _)| *r)
        .unwrap_or_else(|| panic!("missing target `{id}` in {:?}", hm.targets))
}

fn target_center(screen: &CentralScreen, id: &str) -> (u16, u16) {
    let rect = target_rect(screen, id);
    (rect.x + rect.width / 2, rect.y + rect.height / 2)
}

fn glyph_cell(buf: &Buffer, rect: Rect) -> (u16, u16) {
    for x in rect.left()..rect.right() {
        if buf[(x, rect.y)].symbol() != " " {
            return (x, rect.y);
        }
    }
    (rect.x + rect.width / 2, rect.y)
}

fn sample_screen() -> CentralScreen {
    let mut s = CentralScreen::default();
    s.set_saved_centrals(vec![CentralEntry {
        url: "https://remote.example:17433".into(),
        token: String::new(),
        last_used: "2026-01-01T00:00:00Z".into(),
    }]);
    s.set_connection(
        "http://127.0.0.1:17433",
        true,
        ConnectionState::Connected { module_count: 1 },
        ModuleSyncState::Ready { module_count: 1 },
        1,
    );
    s.set_has_available_routes(true);
    s.set_modules(vec![ModuleView {
        id: "local/demo".into(),
        storage_key: ride_kernel::storage_key("local/demo"),
        version: "1.0.0".into(),
        protocol: ride_kernel::PROTOCOL_VERSION.into(),
        shells: Default::default(),
        enabled: true,
        disabled: false,
        explicit: true,
        is_meta: false,
        dependencies: vec![],
        defined_permissions: vec![],
        required_permissions: vec![PermissionGrantView {
            permission: "kernel/host/fs".into(),
            provider: String::new(),
            description: "fs".into(),
            reason: String::new(),
            default_permission: ride_kernel::DefaultPermission::Approve,
            optional: false,
            in_allow_list: false,
            decision: Some(PermissionDecision::Ask),
            pending: false,
        }],
        pending_permissions: vec![],
        has_wasm: true,
        has_assets: false,
        essential: false,
        order: 0,
        source: ModuleSource::Binary,
        installed_at: String::new(),
        warnings: vec!["schema drift".into()],
        last_error: None,
    }]);
    s
}

#[test]
fn mouse_navigates_central_list_detail_module_permissions_and_modals() {
    let mut s = sample_screen();
    draw(&s, 100, 32);

    // 1. Page 1: wheel selects next Central; click backdrop dismisses Settings modal.
    s.handle_mouse(wheel(false, 50, 15), true);
    assert_eq!(s.list_cursor, 1);
    let (sx, sy) = target_center(&s, "top:settings");
    s.handle_mouse(left_click(sx, sy), true);
    assert!(s.panel.is_some());
    draw(&s, 100, 32);
    s.handle_mouse(left_click(0, 0), true);
    assert!(s.panel.is_none());
    draw(&s, 100, 32);

    // 2. Click local Central card -> Page 2 Detail.
    let (cx, cy) = target_center(&s, "list:central:0");
    let act = s.handle_mouse(left_click(cx, cy), true);
    assert!(matches!(
        act,
        CentralAction::SelectCentral { is_local: true, .. }
    ));
    assert_eq!(s.sub_view(), CentralSubView::Detail);
    draw(&s, 100, 32);

    // 3. Click full-width CTA -> EnterWorkspace.
    let (ex, ey) = target_center(&s, "detail:cta");
    assert_eq!(
        s.handle_mouse(left_click(ex, ey), true),
        CentralAction::EnterWorkspace
    );

    // 4. Click module row -> Page 3 Module Detail.
    let (mx, my) = target_center(&s, "detail:module:0");
    assert_eq!(
        s.handle_mouse(left_click(mx, my), true),
        CentralAction::None
    );
    assert_eq!(s.sub_view(), CentralSubView::Module);
    draw(&s, 100, 32);

    // 5. Click permission [允许] pill -> SetPermissionGrant.
    let (px, py) = target_center(&s, "module:grant:0:allow");
    assert_eq!(
        s.handle_mouse(left_click(px, py), true),
        CentralAction::SetPermissionGrant {
            module: "local/demo".into(),
            permission: "kernel/host/fs".into(),
            decision: PermissionDecision::Allow,
        }
    );
    s.finish_ok("ok");

    // 6. Click lifecycle Disable button (`module:act:0`).
    let (dx, dy) = target_center(&s, "module:act:0");
    assert_eq!(
        s.handle_mouse(left_click(dx, dy), true),
        CentralAction::Disable("local/demo".into())
    );
    s.finish_ok("ok");

    // 7. Click Remove button (`module:act:2`, after Toggle & Upgrade) -> ConfirmRemove modal -> select choice 1 -> submit.
    let (rx, ry) = target_center(&s, "module:act:2");
    s.handle_mouse(left_click(rx, ry), true);
    assert!(s.panel.is_some());
    draw(&s, 100, 32);
    let (c1x, c1y) = target_center(&s, "modal:remove:1");
    s.handle_mouse(left_click(c1x, c1y), true);
    let (okx, oky) = target_center(&s, "modal:btn:submit");
    assert_eq!(
        s.handle_mouse(left_click(okx, oky), true),
        CentralAction::Remove {
            module: "local/demo".into(),
            purge: false,
        }
    );
    s.finish_ok("ok");
    draw(&s, 100, 32);

    // 8. Click `← 模块列表` -> Detail, click `← Central` -> List.
    let (bx, by) = target_center(&s, "module:back");
    s.handle_mouse(left_click(bx, by), true);
    assert_eq!(s.sub_view(), CentralSubView::Detail);
    draw(&s, 100, 32);
    let (bx2, by2) = target_center(&s, "detail:back");
    s.handle_mouse(left_click(bx2, by2), true);
    assert_eq!(s.sub_view(), CentralSubView::List);
}

#[test]
fn engine_list_and_input_handle_mouse_click_and_wheel() {
    let mut dom = SurfaceDom::new();
    let root = dom.create_node(NodeKind::Box, Style::col().w(30).h(6));
    let items: Vec<ListItemData> = (0..4)
        .map(|i| ListItemData {
            id: format!("id-{i}"),
            label: format!("item-{i}"),
            subtitle: None,
            badge: None,
            badge_tone: Tone::Default,
            disabled: false,
        })
        .collect();
    let list_id = dom.create_node(
        NodeKind::List {
            items,
            selected: Some(0),
            empty_text: None,
        },
        Style::col().h(4).with_id("my-list"),
    );
    let inp_id = dom.create_node(
        NodeKind::Input(InputProps {
            value: "abcdef".into(),
            ..InputProps::default()
        }),
        Style::row().h(1).with_id("my-inp"),
    );
    dom.append_child(root, list_id);
    dom.append_child(root, inp_id);
    dom.set_root(root);
    dom.commit();

    let mut layout = SurfaceLayout::default();
    layout.recompute(&mut dom, Rect::new(0, 0, 30, 6), &SurfaceTheme::dark(None));

    // Wheel down moves selection from 0 -> 1.
    let wres = handle_mouse_event(&mut dom, &layout, &wheel(false, 2, 1), 2, 1, 0);
    assert!(
        matches!(wres, FocusResult::Events(ref evs) if matches!(&evs[0], DomUiEvent::Select { id, index: 1 } if id == "my-list"))
    );

    // Clicking row 2 activates item 2.
    let lres = handle_mouse_event(&mut dom, &layout, &left_click(2, 2), 2, 2, 0);
    assert!(
        matches!(lres, FocusResult::Events(ref evs) if matches!(&evs[0], DomUiEvent::ActivateItem { id, index: 2 } if id == "my-list"))
    );

    // Clicking input at column 3 focuses input and sets cursor to 3.
    let _ = handle_mouse_event(&mut dom, &layout, &left_click(3, 4), 3, 4, 0);
    assert_eq!(dom.committed.focused, Some(inp_id));
    assert_eq!(dom.widgets.editors[&inp_id].cursor, 3);
}

#[test]
fn top_bar_mouse_hits_work() {
    let theme = SurfaceTheme::dark(None);
    let area = Rect::new(0, 0, 80, 1);
    let mut hits = HostHitMap::default();
    let conn = ConnectionState::Connected { module_count: 1 };
    let props = TabStripProps {
        central_active: false,
        pending_count: 0,
        tabs: &[],
        split_active: false,
        conn_state: &conn,
    };
    let mut bar_term = Terminal::new(TestBackend::new(80, 1)).unwrap();
    bar_term
        .draw(|f| render_tab_strip(f, area, &props, &theme, (&mut hits, None)))
        .unwrap();
    let (cx, cy) = hits
        .targets
        .iter()
        .find(|(_, id)| id == "chrome:central")
        .map(|(r, _)| (r.x + r.width / 2, r.y))
        .expect("missing chrome:central");
    assert_eq!(
        hits.hit_test(cx, cy),
        crate::engine::HostMouseHit::Target("chrome:central".into())
    );
}

#[test]
fn hover_on_central_card_highlights_both_lines_without_stealing_focus() {
    let theme = SurfaceTheme::dark(None);
    let mut s = sample_screen();
    let _ = draw_buf(&s, 100, 32);
    let rects: Vec<Rect> = s
        .hit_map
        .borrow()
        .targets
        .iter()
        .filter(|(_, id)| id == "list:central:1")
        .map(|(r, _)| *r)
        .collect();
    assert!(
        rects.len() >= 2,
        "expected both lines of 2-line Central card in hit_map: {rects:?}"
    );
    let top_rect = rects[0];
    let bot_rect = rects[1];

    // Move mouse over the first line of the second card.
    assert_eq!(
        s.handle_mouse(mouse_move(top_rect.x + 2, top_rect.y), true),
        CentralAction::None
    );
    assert_eq!(s.list_cursor, 0, "hover must not hijack keyboard focus");
    let buf = draw_buf(&s, 100, 32);
    let expected = theme.hover_bg_for(theme.card_bg);
    assert_eq!(buf[(top_rect.x + 2, top_rect.y)].bg, expected);
    assert_eq!(buf[(bot_rect.x + 2, bot_rect.y)].bg, expected);
}

#[test]
fn detail_hover_respects_disabled_cta_and_passive_keybar_legends() {
    let theme = SurfaceTheme::dark(None);
    let mut s = sample_screen();
    s.open_from_workspace();
    let base = draw_buf(&s, 100, 32);

    // Surface-hover targets: focused Cta & 2-line ListTile change `.bg`.
    for id in ["detail:cta", "detail:module:0"] {
        let (x, y) = target_center(&s, id);
        let before_bg = base[(x, y)].bg;
        assert_eq!(s.handle_mouse(mouse_move(x, y), true), CentralAction::None);
        let after = draw_buf(&s, 100, 32);
        assert_ne!(
            after[(x, y)].bg,
            before_bg,
            "expected hover bg change on `{id}` at ({x}, {y})"
        );
    }

    // Foreground-first targets: Chip (`detail:install`) & Canvas text (`keybar:Esc`) keep `.bg` steady and shift `.fg`.
    for (id, tone) in [
        ("detail:install", Tone::Accent),
        ("keybar:Esc", Tone::Accent),
    ] {
        let (x, y) = glyph_cell(&base, target_rect(&s, id));
        let before_bg = base[(x, y)].bg;
        let before_fg = base[(x, y)].fg;
        assert_eq!(s.handle_mouse(mouse_move(x, y), true), CentralAction::None);
        let after = draw_buf(&s, 100, 32);
        assert_eq!(after[(x, y)].bg, before_bg, "bg must stay steady on `{id}`");
        assert_ne!(after[(x, y)].fg, before_fg, "fg must shift on `{id}`");
        assert_eq!(after[(x, y)].fg, theme.resolve_fg_hover(tone, true));
    }

    // Passive directional keybar legend `↓` and disabled CTA must NOT register as hover targets.
    assert!(
        !s.hit_map
            .borrow()
            .targets
            .iter()
            .any(|(_, id)| id == "keybar:↓" || id == "keybar:↑↓"),
        "passive directional legend must not be a hover target"
    );

    s.set_has_available_routes(false);
    let disabled_buf = draw_buf(&s, 100, 32);
    assert!(
        !s.hit_map
            .borrow()
            .targets
            .iter()
            .any(|(_, id)| id == "detail:cta"),
        "disabled CTA must not be a hover target"
    );
    // Find row containing "无可用路由" on the card and ensure moving over it changes nothing.
    let mut disabled_pos = None;
    for y in 0..disabled_buf.area.height {
        let row: String = (0..disabled_buf.area.width)
            .map(|x| disabled_buf[(x, y)].symbol())
            .collect();
        if row.contains("无") && row.contains("用") && y + 1 < disabled_buf.area.height {
            disabled_pos = Some((50u16, y));
            break;
        }
    }
    let (dx, dy) = disabled_pos.expect("missing disabled CTA row");
    s.handle_mouse(mouse_move(dx, dy), true);
    let after_disabled = draw_buf(&s, 100, 32);
    assert_eq!(after_disabled[(dx, dy)].bg, disabled_buf[(dx, dy)].bg);
}

#[test]
fn module_detail_hover_and_modal_z_index_isolation() {
    let theme = SurfaceTheme::dark(None);
    let mut s = sample_screen();
    s.open_from_workspace();
    draw(&s, 100, 32);
    let (mx, my) = target_center(&s, "detail:module:0");
    assert_eq!(
        s.handle_mouse(left_click(mx, my), true),
        CentralAction::None
    );
    assert_eq!(s.sub_view(), CentralSubView::Module);

    let base = draw_buf(&s, 100, 32);
    // Selected Cta (`module:act:0`) lifts `.bg`.
    let (ax, ay) = target_center(&s, "module:act:0");
    s.handle_mouse(mouse_move(ax, ay), true);
    let after_act0 = draw_buf(&s, 100, 32);
    assert_ne!(after_act0[(ax, ay)].bg, base[(ax, ay)].bg);

    // Unselected red Chip (`module:act:2`) & inactive permission pill (`module:grant:0:allow`) shift `.fg` only.
    for (id, tone) in [
        ("module:act:2", Tone::Error),
        ("module:grant:0:allow", Tone::Muted),
    ] {
        let (x, y) = glyph_cell(&base, target_rect(&s, id));
        s.handle_mouse(mouse_move(x, y), true);
        let after = draw_buf(&s, 100, 32);
        assert_eq!(after[(x, y)].bg, base[(x, y)].bg, "bg steady on `{id}`");
        assert_eq!(base[(x, y)].fg, theme.resolve_fg(tone));
        assert_eq!(after[(x, y)].fg, theme.resolve_fg_hover(tone, true));
    }

    // Open ConfirmRemove modal: background outside modal must NOT hover; modal items use fg-first hover.
    s.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE), true);
    let modal_base = draw_buf(&s, 100, 32);
    let (modal_outer, esc_rect, _) = s.hit_map.borrow().modal.expect("modal hit box");
    let esc_r = esc_rect.expect("dismissible modal Esc rect");

    // Hovering outside modal leaves cell unchanged.
    let out_x = modal_outer.x.saturating_sub(2);
    let out_y = modal_outer.y;
    s.handle_mouse(mouse_move(out_x, out_y), true);
    let after_out = draw_buf(&s, 100, 32);
    assert_eq!(after_out[(out_x, out_y)].bg, modal_base[(out_x, out_y)].bg);

    // Modal secondary cancel button & destructive red choice keep `.bg` steady and shift `.fg`.
    for (id, tone) in [
        ("modal:btn:cancel", Tone::Secondary),
        ("modal:remove:2", Tone::Error),
    ] {
        let (x, y) = glyph_cell(&modal_base, target_rect(&s, id));
        s.handle_mouse(mouse_move(x, y), true);
        let after = draw_buf(&s, 100, 32);
        assert_eq!(
            after[(x, y)].bg,
            modal_base[(x, y)].bg,
            "bg steady on `{id}`"
        );
        assert_eq!(modal_base[(x, y)].fg, theme.resolve_fg(tone));
        assert_eq!(after[(x, y)].fg, theme.resolve_fg_hover(tone, true));
    }

    // Modal header Esc badge keeps card_header_bg steady and shifts `.fg`.
    let (ex, ey) = glyph_cell(&modal_base, esc_r);
    s.handle_mouse(mouse_move(ex, ey), true);
    let after_esc = draw_buf(&s, 100, 32);
    assert_eq!(after_esc[(ex, ey)].bg, theme.card_header_bg);
    assert_eq!(
        after_esc[(ex, ey)].fg,
        theme.resolve_fg_hover(Tone::Muted, true)
    );
}

#[test]
fn top_bar_hover_work() {
    let theme = SurfaceTheme::dark(None);
    let bar_area = Rect::new(0, 0, 80, 1);
    let conn = ConnectionState::Connected { module_count: 1 };
    let props = TabStripProps {
        central_active: false,
        pending_count: 0,
        tabs: &[],
        split_active: false,
        conn_state: &conn,
    };
    let mut hits = HostHitMap::default();
    let mut bar_term = Terminal::new(TestBackend::new(80, 1)).unwrap();
    let bar_base = bar_term
        .draw(|f| render_tab_strip(f, bar_area, &props, &theme, (&mut hits, None)))
        .unwrap()
        .buffer
        .clone();
    let (cx, cy) = glyph_cell(
        &bar_base,
        hits.targets
            .iter()
            .find(|(_, id)| id == "chrome:central")
            .map(|(r, _)| *r)
            .expect("missing chrome:central"),
    );
    let bar_hover = bar_term
        .draw(|f| render_tab_strip(f, bar_area, &props, &theme, (&mut hits, Some((cx, cy)))))
        .unwrap()
        .buffer
        .clone();
    assert_eq!(bar_hover[(cx, cy)].bg, bar_base[(cx, cy)].bg);
    assert_eq!(
        bar_hover[(cx, cy)].fg,
        theme.resolve_fg_hover(Tone::Muted, true)
    );
}

#[test]
fn guest_dom_list_and_collapsible_hover_without_lighting_history() {
    let theme = SurfaceTheme::dark(None);

    // Guest SurfaceDom: List row & Collapsible header hover, while overflow:hidden "history" does NOT.
    let mut dom = SurfaceDom::new();
    let root = dom.create_node(
        NodeKind::Box,
        Style::col()
            .w(30)
            .h(8)
            .overflow(Overflow::Hidden)
            .with_id("history"),
    );
    let plain = dom.create_node(
        NodeKind::Text {
            content: "plain line".into(),
            wrap: TextWrap::NoWrap,
            align: TextAlign::Left,
        },
        Style::col().h(1),
    );
    let coll = dom.create_node(
        NodeKind::Collapsible(CollapsibleProps {
            header: "Tool".into(),
            summary: Some("ok".into()),
            badge: None,
            badge_tone: Tone::Default,
            collapsed: false,
        }),
        Style::col().with_id("tool-1"),
    );
    let coll_body = dom.create_node(
        NodeKind::Text {
            content: "body text".into(),
            wrap: TextWrap::NoWrap,
            align: TextAlign::Left,
        },
        Style::col().h(1),
    );
    let list_id = dom.create_node(
        NodeKind::List {
            items: vec![ListItemData {
                id: "a".into(),
                label: "alpha".into(),
                subtitle: None,
                badge: None,
                badge_tone: Tone::Default,
                disabled: false,
            }],
            selected: None,
            empty_text: None,
        },
        Style::col().h(2),
    );
    dom.append_child(coll, coll_body);
    dom.append_child(root, plain);
    dom.append_child(root, coll);
    dom.append_child(root, list_id);
    dom.set_root(root);
    dom.commit();

    let vp = Rect::new(0, 0, 30, 8);
    let mut layout = SurfaceLayout::default();
    layout.recompute(&mut dom, vp, &theme);
    let mut dom_term = Terminal::new(TestBackend::new(30, 8)).unwrap();

    // Moving over plain line inside overflow:hidden "history" returns ConsumedNoEvent and keeps bg untouched.
    assert_eq!(
        handle_mouse_event(&mut dom, &layout, &mouse_move(2, 0), 2, 0, 0),
        FocusResult::ConsumedNoEvent
    );
    let buf_plain = dom_term
        .draw(|f| {
            let _ = paint_surface(&mut dom, &layout, &theme, f.buffer_mut(), vp, 0);
        })
        .unwrap()
        .buffer
        .clone();
    assert_eq!(buf_plain[(2, 0)].bg, theme.canvas_bg());

    // Moving over Collapsible header modulates fg without lighting bg (or body row 2).
    assert_eq!(
        handle_mouse_event(&mut dom, &layout, &mouse_move(2, 1), 2, 1, 0),
        FocusResult::ConsumedNoEvent
    );
    let buf_coll = dom_term
        .draw(|f| {
            let _ = paint_surface(&mut dom, &layout, &theme, f.buffer_mut(), vp, 0);
        })
        .unwrap()
        .buffer
        .clone();
    assert_eq!(buf_coll[(2, 1)].bg, theme.canvas_bg());
    assert_ne!(buf_coll[(2, 1)].fg, buf_plain[(2, 1)].fg);
    assert_eq!(buf_coll[(2, 2)].bg, theme.canvas_bg());

    // Moving over List row 0 (y=3) highlights row 3.
    assert_eq!(
        handle_mouse_event(&mut dom, &layout, &mouse_move(2, 3), 2, 3, 0),
        FocusResult::ConsumedNoEvent
    );
    let buf_list = dom_term
        .draw(|f| {
            let _ = paint_surface(&mut dom, &layout, &theme, f.buffer_mut(), vp, 0);
        })
        .unwrap()
        .buffer
        .clone();
    assert_eq!(buf_list[(2, 3)].bg, theme.hover_bg_for(theme.canvas_bg()));
}

#[test]
fn module_list_tile_uses_two_lines_and_shows_bottom_right_chevron_only_on_hover() {
    let theme = SurfaceTheme::dark(None);
    let mut s = sample_screen();
    s.open_from_workspace();

    // Unhovered Page 2: even when DetailZone::Modules is keyboard-focused, `>` stays hidden.
    s.detail_zone = super::DetailZone::Modules;
    let buf_unhovered = draw_buf(&s, 100, 32);
    let rects: Vec<Rect> = s
        .hit_map
        .borrow()
        .targets
        .iter()
        .filter(|(_, id)| id == "detail:module:0")
        .map(|(r, _)| *r)
        .collect();
    assert!(
        rects.len() >= 2,
        "expected 2-line module tile rects in hit_map: {rects:?}"
    );
    let top_r = rects[0];
    let bot_r = rects[1];
    assert_eq!(bot_r.y, top_r.y + 1);

    let row_str = |b: &Buffer, y: u16| -> String {
        use unicode_width::UnicodeWidthStr;
        let mut out = String::new();
        let mut x = 0u16;
        while x < b.area.width {
            let sym = b[(x, y)].symbol();
            out.push_str(sym);
            x = x.saturating_add(sym.width().max(1) as u16);
        }
        out
    };
    let top_line = row_str(&buf_unhovered, top_r.y);
    let bot_line = row_str(&buf_unhovered, bot_r.y);
    assert!(
        top_line.contains("local/demo") && top_line.contains("契约警告"),
        "expected module id & status on top row:\n{top_line}"
    );
    assert!(
        bot_line.contains("v1.0.0"),
        "expected version on bottom row:\n{bot_line}"
    );
    assert_eq!(buf_unhovered[(bot_r.right() - 1, bot_r.y)].symbol(), " ");

    // Hovering top line highlights both lines together and reveals `>` on the bottom-right.
    assert_eq!(
        s.handle_mouse(mouse_move(top_r.x + 2, top_r.y), true),
        CentralAction::None
    );
    let buf_hover = draw_buf(&s, 100, 32);
    let expected_bg = theme.hover_bg_for(theme.row_focus_bg);
    assert_eq!(buf_hover[(top_r.x + 2, top_r.y)].bg, expected_bg);
    assert_eq!(buf_hover[(bot_r.x + 2, bot_r.y)].bg, expected_bg);
    assert_eq!(buf_hover[(bot_r.right() - 1, bot_r.y)].symbol(), ">");

    // Moving mouse away hides `>` again.
    s.handle_mouse(mouse_move(0, 0), true);
    let buf_away = draw_buf(&s, 100, 32);
    assert_eq!(buf_away[(bot_r.right() - 1, bot_r.y)].symbol(), " ");
}

#[test]
fn modern_filter_input_and_module_detail_upgrade_work() {
    let mut s = sample_screen();
    s.open_from_workspace();

    let row_str = |b: &Buffer, y: u16| -> String {
        use unicode_width::UnicodeWidthStr;
        let mut out = String::new();
        let mut x = 0u16;
        while x < b.area.width {
            let sym = b[(x, y)].symbol();
            out.push_str(sym);
            x = x.saturating_add(sym.width().max(1) as u16);
        }
        out
    };

    // Page 2 renders modern `+ 安装模块` pill and padded filter input (no icon, no `/`, no `detail:upgrade`).
    let buf = draw_buf(&s, 100, 32);
    let full_text: String = (0..buf.area.height)
        .map(|y| row_str(&buf, y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(full_text.contains("+ 安装模块"), "{full_text}");
    assert!(full_text.contains("搜索模块"), "{full_text}");
    assert!(
        !full_text.contains('⌕') && !full_text.contains("/ 过滤"),
        "filter box must omit search icon and `/` shortcut:\n{full_text}"
    );
    let filter_rect = s
        .hit_map
        .borrow()
        .targets
        .iter()
        .find(|(_, id)| id == "detail:filter")
        .map(|(r, _)| *r)
        .expect("missing detail:filter rect");
    assert_eq!(filter_rect.height, 3, "filter input must have 1-row v_pad");
    let theme = SurfaceTheme::dark(None);
    assert_eq!(
        buf[(filter_rect.x + 1, filter_rect.y - 1)].bg,
        theme.card_bg,
        "expected 1 blank margin row above filter input"
    );
    assert_eq!(
        buf[(filter_rect.x + 1, filter_rect.bottom())].bg,
        theme.card_bg,
        "expected 1 blank margin row below filter input"
    );
    assert_eq!(
        buf[(filter_rect.x + 1, filter_rect.y)].bg,
        theme.input_bg,
        "expected 1-row top padding filled with input_bg"
    );
    assert_eq!(
        buf[(filter_rect.x + 1, filter_rect.y + 2)].bg,
        theme.input_bg,
        "expected 1-row bottom padding filled with input_bg"
    );
    assert!(
        !s.hit_map
            .borrow()
            .targets
            .iter()
            .any(|(_, id)| id == "detail:upgrade"),
        "upgrade button must live on Module Detail page, not Central Detail"
    );

    // Click filter input, type `x` -> shows `无匹配项` and clear button; click clear -> restores list.
    let (fx, fy) = target_center(&s, "detail:filter");
    assert_eq!(
        s.handle_mouse(left_click(fx, fy), true),
        CentralAction::None
    );
    assert_eq!(s.detail_zone(), super::DetailZone::Filter);
    s.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE), true);
    let filtered_buf = draw_buf(&s, 100, 32);
    let filtered_text: String = (0..filtered_buf.area.height)
        .map(|y| row_str(&filtered_buf, y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(filtered_text.contains("无匹配项"), "{filtered_text}");
    let (cx, cy) = target_center(&s, "detail:filter:clear");
    assert_eq!(
        s.handle_mouse(left_click(cx, cy), true),
        CentralAction::None
    );
    assert!(s.filter_query.input.is_empty());

    // Enter Module Detail (exits Filter zone), verify `u 升级模块` and UpgradeModule action.
    draw(&s, 100, 32);
    let (mx, my) = target_center(&s, "detail:module:0");
    assert_eq!(
        s.handle_mouse(left_click(mx, my), true),
        CentralAction::None
    );
    assert_eq!(s.sub_view(), CentralSubView::Module);
    assert_ne!(s.detail_zone(), super::DetailZone::Filter);
    let mod_buf = draw_buf(&s, 100, 32);
    let mod_text: String = (0..mod_buf.area.height)
        .map(|y| row_str(&mod_buf, y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(mod_text.contains("u 升级模块"), "{mod_text}");
    assert!(mod_text.contains("v1.0.0"), "{mod_text}");
    assert!(
        !mod_text.contains("OCI")
            && !mod_text.contains("本地安装")
            && !mod_text.contains("个 TUI 视图"),
        "Module detail header must show version only:\n{mod_text}"
    );
    let perm_lines: Vec<&str> = mod_text.lines().collect();
    let perm_idx = perm_lines
        .iter()
        .position(|l| l.contains("kernel/host/fs"))
        .expect("missing permission row");
    assert!(
        perm_lines[perm_idx].contains("允许")
            && perm_lines[perm_idx].contains("询问")
            && perm_lines[perm_idx].contains("拒绝"),
        "permission grant pills must sit on line 1:\n{}",
        perm_lines[perm_idx]
    );
    assert!(
        perm_lines[perm_idx + 1].trim() == "fs",
        "permission description must sit on line 2:\n{}",
        perm_lines[perm_idx + 1]
    );
    assert_eq!(
        s.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE), true),
        CentralAction::UpgradeModule {
            module: "local/demo".into(),
            source_ref: None,
        }
    );
}
