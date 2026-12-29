use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use ride_kernel::module::{ModuleSource, ModuleView};
use ride_kernel::{CentralEntry, ConnectionState, ModuleSyncState};
use unicode_width::UnicodeWidthStr;

use super::{CentralAction, CentralProbeStatus, CentralScreen, CentralSubView, DetailZone};
use crate::engine::{SurfaceTheme, ThemeBrightness, apply_backdrop_scrim, paint_card_shadow};

pub(super) fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

pub(super) fn ch(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

pub(super) fn buf_to_text(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            let cw = sym.width().max(1) as u16;
            out.push_str(sym);
            x = x.saturating_add(cw);
        }
        out.push('\n');
    }
    out
}

pub(super) fn render_with_theme(
    screen: &CentralScreen,
    w: u16,
    h: u16,
    theme: &SurfaceTheme,
) -> Buffer {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| screen.render(f, f.area(), theme))
        .unwrap()
        .buffer
        .clone()
}

pub(super) fn assert_no_box_borders(text: &str, ctx: &str) {
    for ch in ['┌', '┐', '└', '┘'] {
        assert!(
            !text.contains(ch),
            "found wireframe `{ch}` in {ctx}:\n{text}"
        );
    }
}

pub(super) fn assert_cjk_invariants(buf: &Buffer) {
    for y in 0..buf.area.height {
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            let w = sym.width();
            if w >= 2 {
                assert!(
                    x + 1 < buf.area.width,
                    "wide glyph `{sym}` split on right edge at ({x},{y})"
                );
                assert_eq!(
                    buf[(x + 1, y)].symbol(),
                    " ",
                    "wide glyph `{sym}` at ({x},{y}) missing trailing space, got {:?}",
                    buf[(x + 1, y)].symbol()
                );
                x += 2;
            } else {
                x += 1;
            }
        }
    }
}

pub(super) fn sample_modules() -> Vec<ModuleView> {
    vec![
        ModuleView {
            id: "ghcr.io/acme/tool-runner".to_string(),
            storage_key: ride_kernel::storage_key("ghcr.io/acme/tool-runner"),
            version: "1.2.0".to_string(),
            enabled: false,
            disabled: false,
            explicit: true,
            is_meta: false,
            dependencies: vec![],
            defined_permissions: vec![],
            required_permissions: vec![],
            pending_permissions: vec!["kernel/host/fs".to_string(), "kernel/host/exec".to_string()],
            has_wasm: true,
            has_assets: false,
            essential: false,
            order: 0,
            source: ModuleSource::Oci {
                reference: "ghcr.io/acme/tool-runner:1.2.0".to_string(),
                digest: format!("sha256:{}", &"9f84a123bcdef01234567890".repeat(3)[..64]),
                config_digest: format!("sha256:{}", "abcdef0123456789".repeat(4)),
                metadata_digest: String::new(),
                last_good_digest: None,
            },
            installed_at: "2026-12-09".to_string(),
            warnings: vec![],
            last_error: Some("wasm init trapped: missing kernel/host/exec permission".to_string()),
        },
        ModuleView {
            id: "local/中文扩展包".to_string(),
            storage_key: ride_kernel::storage_key("local/中文扩展包"),
            version: "0.4.2".to_string(),
            enabled: true,
            disabled: false,
            explicit: true,
            is_meta: false,
            dependencies: vec![],
            defined_permissions: vec![],
            required_permissions: vec![],
            pending_permissions: vec![],
            has_wasm: true,
            has_assets: false,
            essential: true,
            order: 1,
            source: ModuleSource::Binary,
            installed_at: String::new(),
            warnings: vec![],
            last_error: None,
        },
    ]
}

fn connect_local(screen: &mut CentralScreen) {
    screen.set_connection(
        "http://127.0.0.1:17433",
        true,
        ConnectionState::Connected { module_count: 11 },
        ModuleSyncState::Ready { module_count: 11 },
        4,
    );
    screen.set_has_available_routes(true);
    screen.set_modules(sample_modules());
}

#[test]
fn page1_cards_scroll_probe_forget_and_add_modal() {
    let mut screen = CentralScreen::default();
    screen.set_paths("/tmp/ride-home", "/tmp/ride-home/logs/tui.log");
    screen.set_saved_centrals(vec![
        CentralEntry {
            url: "https://remote.example:17433".to_string(),
            token: "tok".to_string(),
            last_used: "2026-01-01T00:00:00Z".to_string(),
        },
        CentralEntry {
            url: "http://10.0.2.15:17433".to_string(),
            token: String::new(),
            last_used: "2026-01-01T00:00:00Z".to_string(),
        },
    ]);
    screen.set_probe_status("https://remote.example:17433", CentralProbeStatus::Online);
    screen.set_probe_status("http://10.0.2.15:17433", CentralProbeStatus::Offline);

    let theme = SurfaceTheme::dark(None);
    assert_eq!(screen.sub_view(), CentralSubView::List);
    let text = buf_to_text(&render_with_theme(&screen, 96, 26, &theme));
    assert!(text.contains("Ride · Central"), "{text}");
    assert!(!text.contains("守护进程"), "no legacy daemon text:\n{text}");
    assert_no_box_borders(&text, "page1");
    assert!(text.contains("本机 Central"), "{text}");
    assert!(text.contains("remote.example:17433"), "{text}");
    assert!(text.contains("在线"), "{text}");
    assert!(text.contains("离线"), "{text}");
    assert!(text.contains("+ 添加 Central"), "{text}");
    assert!(text.contains("1/3"), "{text}");
    assert!(
        !text.contains("选择一个"),
        "no instructional prose:\n{text}"
    );

    let footer = text.lines().last().unwrap_or_default();
    assert!(
        footer.contains("↑↓ 选择") && footer.contains("↵ 详情"),
        "{footer}"
    );
    assert!(!footer.contains("i 安装"), "{footer}");

    let probe = screen.handle_key(ch('r'), false);
    assert!(matches!(probe, CentralAction::ProbeCentrals(ref v) if v.len() == 2));

    assert_eq!(screen.handle_key(ch('x'), false), CentralAction::None);
    screen.handle_key(key(KeyCode::Down), false);
    assert_eq!(
        screen.handle_key(ch('x'), false),
        CentralAction::ForgetCentral("https://remote.example:17433".to_string())
    );

    screen.handle_key(ch('s'), false);
    let settings_view = buf_to_text(&render_with_theme(&screen, 96, 26, &theme));
    assert_no_box_borders(&settings_view, "settings modal");
    assert!(settings_view.contains("系统设置"), "{settings_view}");
    assert!(
        settings_view.contains("/tmp/ride-home/logs/tui.log"),
        "{settings_view}"
    );
    screen.handle_key(key(KeyCode::Esc), false);

    screen.handle_key(ch('a'), false);
    for c in "https://other.example:17433".chars() {
        screen.handle_key(ch(c), false);
    }
    screen.handle_key(key(KeyCode::Tab), false);
    for c in "sec".chars() {
        screen.handle_key(ch(c), false);
    }
    let act = screen.handle_key(key(KeyCode::Enter), false);
    assert_eq!(
        act,
        CentralAction::AddCentral {
            url: "https://other.example:17433".to_string(),
            secret: Some("sec".to_string()),
        }
    );
    assert_eq!(screen.sub_view(), CentralSubView::Detail);
}

#[test]
fn page2_dual_zones_expanded_module_card_filter_and_modals() {
    let mut screen = CentralScreen::default();
    connect_local(&mut screen);
    let theme = SurfaceTheme::light(None);

    let sel = screen.handle_key(key(KeyCode::Enter), true);
    assert!(matches!(
        sel,
        CentralAction::SelectCentral { is_local: true, .. }
    ));
    assert_eq!(screen.sub_view(), CentralSubView::Detail);
    assert_eq!(screen.detail_zone(), DetailZone::Node);

    let zone1_text = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert!(zone1_text.contains("← Central"), "{zone1_text}");
    assert!(
        !zone1_text.contains("守护进程"),
        "no legacy daemon text:\n{zone1_text}"
    );
    assert_no_box_borders(&zone1_text, "page2 zone1");
    assert!(
        !zone1_text.contains("──────"),
        "no ASCII divider:\n{zone1_text}"
    );
    assert!(zone1_text.contains("进入工作区"), "{zone1_text}");
    assert!(zone1_text.contains("模块 (2)"), "{zone1_text}");

    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        CentralAction::EnterWorkspace
    );
    assert_eq!(
        screen.handle_key(ch('w'), true),
        CentralAction::EnterWorkspace
    );
    assert_eq!(
        screen.handle_key(ch('c'), true),
        CentralAction::EnterWorkspace
    );

    // Down steps linearly: Node -> Install -> Filter -> Modules[0], and Up reverses cleanly.
    screen.handle_key(key(KeyCode::Down), true);
    assert_eq!(screen.detail_zone(), DetailZone::Install);
    screen.handle_key(key(KeyCode::Enter), true);
    assert!(screen.panel.is_some(), "Enter on Install must open modal");
    screen.handle_key(key(KeyCode::Esc), true);
    assert!(screen.panel.is_none());

    screen.handle_key(key(KeyCode::Down), true);
    assert_eq!(screen.detail_zone(), DetailZone::Filter);
    screen.handle_key(key(KeyCode::Down), true);
    assert_eq!(screen.detail_zone(), DetailZone::Modules);
    assert_eq!(screen.module_cursor, 0);
    screen.handle_key(key(KeyCode::Up), true);
    assert_eq!(screen.detail_zone(), DetailZone::Filter);
    screen.handle_key(key(KeyCode::Up), true);
    assert_eq!(screen.detail_zone(), DetailZone::Install);
    screen.handle_key(key(KeyCode::Up), true);
    assert_eq!(screen.detail_zone(), DetailZone::Node);

    // Move back to Modules for calm 2-line tile checks.
    for _ in 0..3 {
        screen.handle_key(key(KeyCode::Down), true);
    }
    assert_eq!(screen.detail_zone(), DetailZone::Modules);
    let zone2_text = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    // Page 2 shows calm 2-line module tiles with hover-only `>` and NO inline mutation actions.
    assert!(
        zone2_text.contains("ghcr.io/acme/tool-runner"),
        "{zone2_text}"
    );
    assert!(zone2_text.contains("v1.2.0"), "{zone2_text}");
    assert!(
        !zone2_text.contains("›") && !zone2_text.contains(" >"),
        "chevron must be hidden without hover:\n{zone2_text}"
    );
    assert!(!zone2_text.contains("[p] 审批启用"), "{zone2_text}");
    assert!(!zone2_text.contains("[Space] 停用"), "{zone2_text}");
    assert!(!zone2_text.contains("[x] 卸载"), "{zone2_text}");
    // Mutation shortcuts are disabled on Page 2 module list.
    assert_eq!(screen.handle_key(ch('p'), true), CentralAction::None);
    assert_eq!(screen.handle_key(ch(' '), true), CentralAction::None);
    assert_eq!(screen.handle_key(ch('x'), true), CentralAction::None);
    assert!(screen.panel.is_none());

    // Enter drills into Page 3 Module Detail sub-page.
    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        CentralAction::None
    );
    assert_eq!(screen.sub_view(), CentralSubView::Module);
    let mod_text = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert!(mod_text.contains("← 模块列表"), "{mod_text}");
    assert!(
        mod_text.contains("missing kernel/host/exec permission"),
        "{mod_text}"
    );
    assert!(mod_text.contains("p 审批权限"), "{mod_text}");
    assert!(mod_text.contains("x 卸载模块"), "{mod_text}");

    screen.handle_key(ch('p'), true);
    let approve_view = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert_no_box_borders(&approve_view, "approve modal");
    assert!(
        approve_view.contains("权限审批 · ghcr.io/acme/tool-runner"),
        "{approve_view}"
    );
    assert!(
        approve_view.contains("[✓] kernel/host/fs"),
        "{approve_view}"
    );
    screen.handle_key(ch('a'), true);
    screen.handle_key(key(KeyCode::Enter), true);
    let err_view = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert!(err_view.contains("请至少勾选一项权限"), "{err_view}");
    screen.handle_key(ch('a'), true);
    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        CentralAction::Enable {
            module: "ghcr.io/acme/tool-runner".to_string(),
            approve: vec!["kernel/host/fs".to_string(), "kernel/host/exec".to_string()],
        }
    );

    screen.finish_ok("ok");
    // Esc from Module Detail returns to Central Detail; navigate up to Filter (no `/` shortcut).
    screen.handle_key(key(KeyCode::Esc), true);
    assert_eq!(screen.sub_view(), CentralSubView::Detail);
    assert_eq!(screen.handle_key(ch('/'), true), CentralAction::None);
    assert_eq!(screen.detail_zone(), DetailZone::Modules);
    screen.handle_key(key(KeyCode::Up), true);
    assert_eq!(screen.detail_zone(), DetailZone::Filter);
    for c in "中文".chars() {
        screen.handle_key(ch(c), true);
    }
    let filtered = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert!(filtered.contains("模块 (1/2)"), "{filtered}");
    assert!(filtered.contains("中文扩展包"), "{filtered}");
    assert!(!filtered.contains("tool-runner"), "{filtered}");

    // Enter jumps to Modules[0], Enter drills in, Esc back to Detail, Esc back to List.
    screen.handle_key(key(KeyCode::Enter), true);
    assert_eq!(screen.detail_zone(), DetailZone::Modules);
    screen.handle_key(key(KeyCode::Enter), true);
    assert_eq!(screen.sub_view(), CentralSubView::Module);
    screen.handle_key(key(KeyCode::Esc), true);
    assert_eq!(screen.sub_view(), CentralSubView::Detail);
    // First Esc clears the active filter query; second Esc returns to List.
    screen.handle_key(key(KeyCode::Esc), true);
    assert!(screen.filter_query.input.is_empty());
    assert_eq!(screen.sub_view(), CentralSubView::Detail);
    screen.handle_key(key(KeyCode::Esc), true);
    assert_eq!(screen.sub_view(), CentralSubView::List);
}

#[test]
fn connected_without_routes_disables_enter_without_reconnect_fallback() {
    let mut screen = CentralScreen::default();
    connect_local(&mut screen);
    screen.set_has_available_routes(false);
    let theme = SurfaceTheme::light(None);

    let sel = screen.handle_key(key(KeyCode::Enter), true);
    assert!(matches!(
        sel,
        CentralAction::SelectCentral { is_local: true, .. }
    ));
    assert_eq!(screen.sub_view(), CentralSubView::Detail);

    let text = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert!(text.contains("进入工作区（无可用路由）"), "{text}");
    let cta_line = text
        .lines()
        .find(|l| l.contains("进入工作区（无可用路由）") && !l.contains("Esc 返回"))
        .expect("missing disabled CTA row");
    assert!(
        !cta_line.contains('↵'),
        "CTA row must not contain return glyph:\n{cta_line}"
    );
    assert!(!text.contains("连接节点"), "{text}");
    assert!(!text.contains("重连"), "{text}");

    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        CentralAction::None
    );
    assert_eq!(screen.handle_key(ch('c'), true), CentralAction::None);
    assert_eq!(screen.handle_key(ch('w'), true), CentralAction::None);
    assert!(screen.panel.is_none() && screen.busy.is_none());
    assert!(!text.contains("刷新"), "{text}");
    assert_eq!(screen.handle_key(ch('r'), true), CentralAction::None);
}

#[test]
fn light_and_dark_surfaces_shadows_scrim_and_cjk_safety() {
    for theme in [
        SurfaceTheme::dark(None),
        SurfaceTheme::dark(Some((40, 44, 52))),
        SurfaceTheme::dark(Some((22, 24, 31))),
        SurfaceTheme::light(None),
        SurfaceTheme::light(Some((255, 255, 255))),
        SurfaceTheme::light(Some((242, 244, 248))),
        SurfaceTheme::light(Some((253, 246, 227))),
    ] {
        let mut screen = CentralScreen::default();
        connect_local(&mut screen);
        screen.set_saved_centrals(vec![CentralEntry {
            url: "https://节点.example:17433".to_string(),
            token: "tok".to_string(),
            last_used: "2026-01-01T00:00:00Z".to_string(),
        }]);

        let buf = render_with_theme(&screen, 96, 26, &theme);
        let text = buf_to_text(&buf);
        assert_no_box_borders(&text, "page1 adaptive");
        assert_cjk_invariants(&buf);

        // Outside-card canvas keeps Color::Reset to preserve native terminal transparency.
        assert_eq!(buf[(0, 0)].bg, Color::Reset);
        assert_eq!(buf[(0, 25)].bg, Color::Reset);

        // Locate header band, focused row (`row_focus_bg`), unfocused row (`card_bg`), and shadow (`▀`).
        let mut has_header_bg = false;
        let mut has_focus_bg = false;
        let mut has_card_bg = false;
        let mut has_half_shadow = false;
        let mut rail_cell = None;
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let cell = &buf[(x, y)];
                assert!(!cell.modifier.contains(Modifier::REVERSED));
                if cell.bg == theme.card_header_bg {
                    has_header_bg = true;
                }
                if cell.bg == theme.row_focus_bg {
                    has_focus_bg = true;
                }
                if cell.bg == theme.card_bg {
                    has_card_bg = true;
                }
                if cell.symbol() == "┃" && cell.fg == theme.accent {
                    rail_cell = Some((x, y));
                }
                if cell.symbol() == "▀" {
                    has_half_shadow = true;
                }
            }
        }
        assert!(has_header_bg, "missing card_header_bg fill");
        assert!(has_focus_bg, "missing row_focus_bg fill");
        assert!(has_card_bg, "missing card_bg fill");
        assert!(has_half_shadow, "missing bottom half-block shadow `▀`");
        let (rx, ry) = rail_cell.expect("missing focused `┃` accent rail");
        assert_eq!(buf[(rx, ry)].bg, theme.row_focus_bg);
        assert!(buf[(rx, ry)].modifier.contains(Modifier::BOLD));

        // Verify 2-col uniform single-color right shadow beside the card.
        let card_right = (rx..buf.area.width)
            .find(|&x| buf[(x, ry)].bg != theme.row_focus_bg && buf[(x, ry)].bg != theme.card_bg)
            .expect("card right edge");
        assert_eq!(buf[(card_right, ry)].bg, theme.shadow_color());
        assert_eq!(buf[(card_right + 1, ry)].bg, theme.shadow_color());
        assert_eq!(theme.card_bg, theme.card_header_bg);
        assert_eq!(theme.card_bg, theme.modal_bg);

        // Page 2 seamless two-tone Stained-Glass card + solid CTA button.
        screen.handle_key(key(KeyCode::Enter), true);
        let p2_buf = render_with_theme(&screen, 100, 32, &theme);
        let p2_text = buf_to_text(&p2_buf);
        assert_no_box_borders(&p2_text, "page2");
        assert_cjk_invariants(&p2_buf);
        let has_solid_cta = (0..p2_buf.area.height).any(|y| {
            (0..p2_buf.area.width)
                .any(|x| p2_buf[(x, y)].bg == theme.cta_bg && p2_buf[(x, y)].fg == theme.cta_fg)
        });
        assert!(has_solid_cta, "missing solid accent CTA button on Page 2");

        // Layer 3 AddCentral modal: backdrop scrim + modal_bg + input_bg + solid primary CTA.
        screen.handle_key(key(KeyCode::Esc), true);
        screen.handle_key(ch('a'), true);
        let m_buf = render_with_theme(&screen, 96, 26, &theme);
        let m_text = buf_to_text(&m_buf);
        assert_no_box_borders(&m_text, "add central modal");
        assert_cjk_invariants(&m_buf);
        assert_ne!(
            m_buf[(0, 0)].bg,
            Color::Reset,
            "backdrop scrim must tint outside modal"
        );
        if theme.brightness == ThemeBrightness::Light {
            assert_ne!(
                m_buf[(0, 0)].bg,
                Color::Rgb(0, 0, 0),
                "light scrim must tint toward cool slate, never black"
            );
        }
        let has_modal_bg = (0..m_buf.area.height)
            .any(|y| (0..m_buf.area.width).any(|x| m_buf[(x, y)].bg == theme.modal_bg));
        let has_input_bg = (0..m_buf.area.height)
            .any(|y| (0..m_buf.area.width).any(|x| m_buf[(x, y)].bg == theme.input_bg));
        assert!(has_modal_bg, "missing modal_bg fill");
        assert!(has_input_bg, "missing input_bg field slot");

        // Narrow & short viewports never panic or split wide CJK glyphs.
        for (w, h) in [(32u16, 10u16), (39, 20), (45, 22), (76, 20), (72, 16)] {
            let nb = render_with_theme(&screen, w, h, &theme);
            assert_cjk_invariants(&nb);
        }
    }
}

#[test]
fn shadow_and_scrim_preserve_cjk_width_invariants() {
    let mut buf = Buffer::empty(Rect::new(0, 0, 30, 8));
    for y in 0..8 {
        buf.set_string(
            0,
            y,
            "中文背景测试文字排满整行对齐",
            ratatui::style::Style::default(),
        );
    }
    let theme = SurfaceTheme::light(None);
    let area = buf.area;
    apply_backdrop_scrim(&mut buf, area, &theme);
    paint_card_shadow(&mut buf, Rect::new(5, 1, 14, 4), &theme);
    assert_cjk_invariants(&buf);
}

#[test]
fn forced_theme_override_paints_full_screen_canvas_instead_of_reset() {
    let mut screen = CentralScreen::default();
    connect_local(&mut screen);
    let forced = SurfaceTheme::light(None).with_forced_canvas(true);
    let buf = render_with_theme(&screen, 96, 26, &forced);
    let expected = forced.canvas_bg();
    assert!(matches!(expected, Color::Rgb(242, 244, 248)));
    assert_eq!(buf[(0, 0)].bg, expected);
    assert_eq!(buf[(0, 25)].bg, expected);
    let half_shadow = buf
        .content
        .iter()
        .find(|cell| cell.symbol() == "▀")
        .expect("missing bottom shadow");
    assert_eq!(half_shadow.bg, expected);
}

#[test]
fn enabled_module_with_last_error_renders_error_badge_instead_of_enabled() {
    let mut screen = CentralScreen::default();
    connect_local(&mut screen);
    screen.set_modules(vec![ModuleView {
        id: "ghcr.io/sheason2019/ride-std-sources".to_string(),
        storage_key: ride_kernel::storage_key("ghcr.io/sheason2019/ride-std-sources"),
        version: "0.1.0".to_string(),
        enabled: true,
        disabled: false,
        explicit: true,
        is_meta: false,
        dependencies: vec![],
        defined_permissions: vec![],
        required_permissions: vec![],
        pending_permissions: vec![],
        has_wasm: true,
        has_assets: false,
        essential: true,
        order: 0,
        source: ModuleSource::Binary,
        installed_at: String::new(),
        warnings: vec![],
        last_error: Some("module init failed: acl denied".to_string()),
    }]);
    screen.sub_view = super::central::CentralSubView::Detail;

    let buf = render_with_theme(&screen, 96, 28, &SurfaceTheme::dark(None));
    let text = buf_to_text(&buf);
    assert!(text.contains("运行异常"), "expected error badge:\n{text}");
    assert!(!text.contains("已启用"), "must not show enabled:\n{text}");
}

#[test]
fn approve_modal_allows_selecting_subset_of_permissions_and_inspect_approves_inline() {
    let mut screen = CentralScreen::default();
    connect_local(&mut screen);
    screen.set_modules(vec![ModuleView {
        id: "local/risky-mod".to_string(),
        storage_key: ride_kernel::storage_key("local/risky-mod"),
        version: "1.0.0".to_string(),
        enabled: false,
        disabled: false,
        explicit: true,
        is_meta: false,
        dependencies: vec![],
        defined_permissions: vec![],
        required_permissions: vec![],
        pending_permissions: vec!["kernel/host/fs".to_string(), "kernel/host/exec".to_string()],
        has_wasm: true,
        has_assets: false,
        essential: false,
        order: 0,
        source: ModuleSource::Binary,
        installed_at: String::new(),
        warnings: vec![],
        last_error: None,
    }]);
    screen.sub_view = super::central::CentralSubView::Detail;
    screen.detail_zone = super::central::DetailZone::Modules;

    // Enter Module Detail sub-page first (Page 2 forbids inline mutation).
    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        CentralAction::None
    );
    assert_eq!(screen.sub_view(), CentralSubView::Module);

    // Press `p` -> open approval modal and uncheck `kernel/host/exec` (2nd item).
    assert_eq!(screen.handle_key(ch('p'), true), CentralAction::None);
    assert_eq!(
        screen.handle_key(key(KeyCode::Down), true),
        CentralAction::None
    );
    assert_eq!(screen.handle_key(ch(' '), true), CentralAction::None);
    let action = screen.handle_key(key(KeyCode::Enter), true);
    match action {
        CentralAction::Enable { module, approve } => {
            assert_eq!(module, "local/risky-mod");
            assert_eq!(approve, vec!["kernel/host/fs".to_string()]);
        }
        other => panic!("expected selective Enable action, got {other:?}"),
    }

    // Back in Module Detail, pressing Enter on primary action approves all pending perms.
    screen.finish_ok("ok");
    assert_eq!(screen.sub_view(), CentralSubView::Module);
    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        CentralAction::None
    );
    let all_perms = screen.handle_key(key(KeyCode::Enter), true);
    match all_perms {
        CentralAction::Enable { module, approve } => {
            assert_eq!(module, "local/risky-mod");
            assert_eq!(
                approve,
                vec!["kernel/host/fs".to_string(), "kernel/host/exec".to_string()]
            );
        }
        other => panic!("expected full Enable action, got {other:?}"),
    }
}

#[test]
fn install_modal_prompts_for_oci_spec_without_alias_mentions() {
    let mut screen = CentralScreen::default();
    let theme = SurfaceTheme::dark(None);
    screen.open_from_workspace();
    assert_eq!(screen.handle_key(ch('i'), true), CentralAction::None);
    let backend = TestBackend::new(100, 32);
    let mut term = Terminal::new(backend).unwrap();
    let buf = term
        .draw(|f| screen.render(f, f.area(), &theme))
        .unwrap()
        .buffer
        .clone();
    let text = buf_to_text(&buf);
    assert!(text.contains("ghcr.io/org/module"), "{text}");
    assert!(!text.contains("别名"), "{text}");
    assert!(
        text.contains('╭') && text.contains('╰'),
        "expected rounded input border:\n{text}"
    );
    assert!(
        !text.contains('┃') && !text.contains('▏'),
        "modal input must not render double pipe or fake cursor:\n{text}"
    );
    assert!(
        text.contains("  ↵ 安装  ") && text.contains(" Esc 取消 "),
        "expected bracketless pill buttons:\n{text}"
    );
    let cursor = term.get_cursor_position().expect("cursor position");
    assert!(
        cursor.x > 0 && cursor.y > 0,
        "expected native terminal cursor inside focused modal input, got {cursor:?}"
    );
}

#[test]
fn detail_removes_change_address_uses_full_width_block_cta_and_inline_settings() {
    let mut screen = CentralScreen::default();
    screen.set_paths("/tmp/ride-home", "/tmp/ride-home/logs/tui.log");
    connect_local(&mut screen);
    let theme = SurfaceTheme::dark(None);

    screen.handle_key(key(KeyCode::Enter), true);
    assert_eq!(screen.sub_view(), CentralSubView::Detail);
    assert_eq!(screen.detail_zone(), DetailZone::Node);

    let buf = render_with_theme(&screen, 100, 36, &theme);
    let text = buf_to_text(&buf);
    assert_cjk_invariants(&buf);

    // No change-address action on detail view or help modal.
    assert!(!text.contains("e 地址"), "{text}");
    assert!(!text.contains("修改节点地址"), "{text}");
    assert_eq!(screen.handle_key(ch('e'), true), CentralAction::None);
    assert!(screen.panel.is_none());

    assert_eq!(screen.handle_key(ch('?'), true), CentralAction::None);
    assert!(screen.panel.is_none());
    assert!(!text.contains(" ?"), "{text}");

    // Full-width block CTA spans every cell across the inner card width w.
    let body_h = 36u16 - 1;
    let (card_w, h_pad, w, _) = super::meta_ui::card_dims(100, body_h, 90);
    let expected_inner_w = card_w - 2 * h_pad;
    assert_eq!(expected_inner_w as usize, w);
    let cta_row = text
        .lines()
        .position(|line| line.contains("进入工作区 →"))
        .expect("missing block CTA row") as u16;
    assert!(
        !text.lines().nth(cta_row as usize).unwrap().contains('↵'),
        "CTA button must not contain return glyph:\n{text}"
    );
    let cta_cells = (0..buf.area.width)
        .filter(|&x| buf[(x, cta_row)].bg == theme.cta_bg)
        .count();
    assert_eq!(
        cta_cells, w,
        "block CTA must fill full inner card width {w}, got {cta_cells} on row:\n{text}"
    );

    // Local Central must hide the entire inline settings section.
    assert!(!text.contains("设置"), "{text}");
    assert!(!text.contains("Ride 目录"), "{text}");
    assert!(!text.contains("TUI 日志"), "{text}");
    assert!(!text.contains("默认端口"), "{text}");
    assert!(!text.contains("移除 Central"), "{text}");
    assert!(!text.contains("鉴权"), "{text}");

    // Pressing `s` or `Down` past last module on local Central does not enter Settings.
    assert_eq!(screen.handle_key(ch('s'), true), CentralAction::None);
    assert_eq!(screen.detail_zone(), DetailZone::Node);
    assert!(screen.panel.is_none());
    screen.handle_key(key(KeyCode::Down), true);
    assert_eq!(screen.detail_zone(), DetailZone::Install);
    screen.handle_key(key(KeyCode::Down), true);
    assert_eq!(screen.detail_zone(), DetailZone::Filter);
    screen.handle_key(key(KeyCode::Down), true);
    assert_eq!(screen.detail_zone(), DetailZone::Modules);
    let mod_count = screen.filtered_modules().len();
    for _ in 0..=mod_count {
        screen.handle_key(key(KeyCode::Down), true);
    }
    assert_eq!(screen.detail_zone(), DetailZone::Modules);

    // Connected state must NOT respond to `t`.
    assert_eq!(screen.handle_key(ch('t'), true), CentralAction::None);
    assert!(screen.panel.is_none());
}

#[test]
fn settings_section_shows_auth_only_on_auth_failure_and_forget_for_remote() {
    let mut screen = CentralScreen::default();
    screen.set_paths("/tmp/ride-home", "/tmp/ride-home/logs/tui.log");
    let remote_url = "https://remote.example:17433";
    screen.set_saved_centrals(vec![CentralEntry {
        url: remote_url.to_string(),
        token: String::new(),
        last_used: "2026-01-01T00:00:00Z".to_string(),
    }]);
    let theme = SurfaceTheme::dark(None);

    // 1. Non-auth network error: `鉴权` must NOT appear, no static kv rows, only `移除 Central`.
    screen.set_connection(
        remote_url,
        false,
        ConnectionState::Error {
            message: "connection refused".to_string(),
        },
        ModuleSyncState::Error {
            message: "connection refused".to_string(),
        },
        0,
    );
    screen.open_from_workspace();
    let offline_buf = render_with_theme(&screen, 100, 36, &theme);
    let offline_text = buf_to_text(&offline_buf);
    assert!(!offline_text.contains("鉴权"), "{offline_text}");
    assert!(!offline_text.contains("Ride 目录"), "{offline_text}");
    assert!(!offline_text.contains("TUI 日志"), "{offline_text}");
    assert!(!offline_text.contains("默认端口"), "{offline_text}");
    let modules_line = offline_text
        .lines()
        .position(|l| l.contains("模块 ("))
        .expect("missing modules section");
    let settings_line = offline_text
        .lines()
        .position(|l| l.trim() == "设置")
        .expect("missing settings header");
    assert!(
        settings_line > modules_line,
        "settings must appear below modules:\n{offline_text}"
    );
    assert!(offline_text.contains("x 移除 Central"), "{offline_text}");
    assert_eq!(screen.handle_key(ch('t'), false), CentralAction::None);
    assert!(screen.panel.is_none());

    // 2. Active auth failure: `鉴权` and `移除 Central` render as full-width buttons in `设置`.
    screen.set_connection(
        remote_url,
        false,
        ConnectionState::Error {
            message: "unauthorized: bad token".to_string(),
        },
        ModuleSyncState::Error {
            message: "unauthorized: bad token".to_string(),
        },
        0,
    );
    let auth_buf = render_with_theme(&screen, 100, 36, &theme);
    let auth_text = buf_to_text(&auth_buf);
    assert!(!auth_text.contains("Ride 目录"), "{auth_text}");
    assert!(!auth_text.contains("TUI 日志"), "{auth_text}");
    assert!(!auth_text.contains("默认端口"), "{auth_text}");
    let settings_line = auth_text
        .lines()
        .position(|l| l.trim() == "设置")
        .expect("missing settings header");
    let auth_line = auth_text
        .lines()
        .position(|l| l.contains("t 鉴权"))
        .expect("missing auth action in settings");
    let forget_line = auth_text
        .lines()
        .position(|l| l.contains("x 移除 Central"))
        .expect("missing remove action in settings");
    assert!(
        auth_line > settings_line && forget_line > auth_line,
        "auth and remove buttons must sit inside settings section:\n{auth_text}"
    );

    // Focus settings and press Enter on `t 鉴权` -> opens AuthSecret modal.
    screen.handle_key(ch('s'), false);
    assert_eq!(screen.detail_zone(), DetailZone::Settings);
    let focused_buf = render_with_theme(&screen, 100, 36, &theme);
    let (_, _, w, _) = super::meta_ui::card_dims(100, 35, 90);
    let auth_row_cells = (0..focused_buf.area.width)
        .filter(|&x| focused_buf[(x, auth_line as u16)].bg == theme.cta_bg)
        .count();
    assert_eq!(
        auth_row_cells, w,
        "focused auth button must span full inner width {w}"
    );
    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), false),
        CentralAction::None
    );
    let modal_text = buf_to_text(&render_with_theme(&screen, 100, 36, &theme));
    assert!(modal_text.contains("节点鉴权"), "{modal_text}");
    screen.handle_key(key(KeyCode::Esc), false);
    assert!(screen.panel.is_none());

    // `t` shortcut works when auth failed.
    assert_eq!(screen.handle_key(ch('t'), false), CentralAction::None);
    assert!(screen.panel.is_some());
    screen.handle_key(key(KeyCode::Esc), false);

    // 3. Move down to `移除 Central` in Settings and press Enter -> ForgetCentral.
    screen.handle_key(key(KeyCode::Down), false);
    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), false),
        CentralAction::ForgetCentral(remote_url.to_string())
    );

    // 4. prompt_secret sets AuthRequired cache so dismissing modal keeps `t 鉴权` visible.
    screen.set_connection(
        "http://127.0.0.1:17433",
        true,
        ConnectionState::Connected { module_count: 1 },
        ModuleSyncState::Ready { module_count: 1 },
        1,
    );
    screen.prompt_secret(remote_url.to_string(), Some("401 unauthorized".to_string()));
    screen.handle_key(key(KeyCode::Esc), false);
    assert!(screen.detail_auth_failed());
    let prompt_text = buf_to_text(&render_with_theme(&screen, 100, 36, &theme));
    assert!(prompt_text.contains("t 鉴权"), "{prompt_text}");

    // 5. After connecting back to local, entire settings section disappears.
    connect_local(&mut screen);
    screen.open_from_workspace();
    assert!(!screen.detail_auth_failed());
    let connected_text = buf_to_text(&render_with_theme(&screen, 100, 36, &theme));
    assert!(!connected_text.contains("设置"), "{connected_text}");
    assert!(!connected_text.contains("鉴权"), "{connected_text}");
    assert!(!connected_text.contains("移除 Central"), "{connected_text}");
}
