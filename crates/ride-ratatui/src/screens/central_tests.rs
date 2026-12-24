use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use ride_kernel::module::{ModuleSource, ModuleView};
use ride_kernel::wasm::DangerousPermission;
use ride_kernel::{CentralEntry, ConnectionState, ModuleSyncState};
use unicode_width::UnicodeWidthStr;

use super::{CentralAction, CentralProbeStatus, CentralScreen, CentralSubView, DetailZone};
use crate::engine::{SurfaceTheme, ThemeBrightness, apply_backdrop_scrim, paint_card_shadow};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ch(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

fn buf_to_text(buf: &Buffer) -> String {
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

fn render_with_theme(screen: &CentralScreen, w: u16, h: u16, theme: &SurfaceTheme) -> Buffer {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| screen.render(f, f.area(), theme))
        .unwrap()
        .buffer
        .clone()
}

fn assert_no_box_borders(text: &str, ctx: &str) {
    for ch in ['┌', '┐', '└', '┘'] {
        assert!(
            !text.contains(ch),
            "found wireframe `{ch}` in {ctx}:\n{text}"
        );
    }
}

fn assert_cjk_invariants(buf: &Buffer) {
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

fn sample_modules() -> Vec<ModuleView> {
    vec![
        ModuleView {
            id: "ghcr.io/acme/tool-runner".to_string(),
            storage_key: ride_kernel::storage_key("ghcr.io/acme/tool-runner"),
            version: "1.2.0".to_string(),
            enabled: false,
            disabled: false,
            explicit: true,
            is_meta: false,
            provides: vec!["ghcr.io/acme/api/tool-runner@0.1.0".to_string()],
            dependencies: vec![],
            declared_permissions: vec![DangerousPermission::HostFs, DangerousPermission::HostExec],
            approved_permissions: vec![],
            pending_permissions: vec![DangerousPermission::HostFs, DangerousPermission::HostExec],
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
            last_error: Some("wasm init trapped: missing host_exec capability".to_string()),
        },
        ModuleView {
            id: "local/中文扩展包".to_string(),
            storage_key: ride_kernel::storage_key("local/中文扩展包"),
            version: "0.4.2".to_string(),
            enabled: true,
            disabled: false,
            explicit: true,
            is_meta: false,
            provides: vec!["ghcr.io/ride/api/chat@0.1.0".to_string()],
            dependencies: vec![],
            declared_permissions: vec![],
            approved_permissions: vec![],
            pending_permissions: vec![],
            has_wasm: true,
            has_assets: false,
            essential: true,
            order: 1,
            source: ModuleSource::Binary,
            installed_at: String::new(),
            last_error: None,
        },
    ]
}

fn connect_local(screen: &mut CentralScreen) {
    let mut counts = HashMap::new();
    counts.insert("local/中文扩展包".to_string(), 4);
    screen.set_connection(
        "http://127.0.0.1:17433",
        true,
        ConnectionState::Connected { module_count: 11 },
        ModuleSyncState::Ready { module_count: 11 },
        4,
        counts,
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

    screen.handle_key(key(KeyCode::Down), true);
    assert_eq!(screen.detail_zone(), DetailZone::Modules);
    let zone2_text = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert!(
        zone2_text.contains("ghcr.io/acme/api/tool-runner@0.1.0"),
        "{zone2_text}"
    );
    assert!(
        zone2_text.contains("待审：host_fs · host_exec"),
        "{zone2_text}"
    );
    assert!(
        zone2_text.contains("missing host_exec capability"),
        "{zone2_text}"
    );
    assert!(zone2_text.contains("[p] 审批启用"), "{zone2_text}");

    screen.handle_key(ch('p'), true);
    let approve_view = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert_no_box_borders(&approve_view, "approve modal");
    assert!(
        approve_view.contains("权限审批 · ghcr.io/acme/tool-runner"),
        "{approve_view}"
    );
    assert!(approve_view.contains("[✓] host_fs"), "{approve_view}");
    screen.handle_key(ch('a'), true);
    screen.handle_key(key(KeyCode::Enter), true);
    let err_view = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert!(err_view.contains("请至少勾选一项权限"), "{err_view}");
    screen.handle_key(ch('a'), true);
    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        CentralAction::Enable {
            module: "ghcr.io/acme/tool-runner".to_string(),
            approve: vec!["host_fs".to_string(), "host_exec".to_string()],
        }
    );

    screen.finish_ok("ok");
    screen.handle_key(ch('/'), true);
    for c in "中文".chars() {
        screen.handle_key(ch(c), true);
    }
    let filtered = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert!(filtered.contains("模块 (1/2)"), "{filtered}");
    assert!(filtered.contains("中文扩展包"), "{filtered}");
    assert!(!filtered.contains("tool-runner"), "{filtered}");

    screen.handle_key(key(KeyCode::Enter), true);
    screen.handle_key(key(KeyCode::Esc), true);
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
    assert!(!text.contains("连接节点"), "{text}");
    assert!(!text.contains("重连"), "{text}");

    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        CentralAction::None
    );
    assert_eq!(screen.handle_key(ch('c'), true), CentralAction::None);
    assert_eq!(screen.handle_key(ch('w'), true), CentralAction::None);
    assert!(screen.panel.is_none() && screen.busy.is_none());
    assert_eq!(
        screen.handle_key(ch('r'), true),
        CentralAction::RefreshModules
    );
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
        provides: vec![],
        dependencies: vec![],
        declared_permissions: vec![],
        approved_permissions: vec![],
        pending_permissions: vec![],
        has_wasm: true,
        has_assets: false,
        essential: true,
        order: 0,
        source: ModuleSource::Binary,
        installed_at: String::new(),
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
        provides: vec![],
        dependencies: vec![],
        declared_permissions: vec![DangerousPermission::HostFs, DangerousPermission::HostExec],
        approved_permissions: vec![],
        pending_permissions: vec![DangerousPermission::HostFs, DangerousPermission::HostExec],
        has_wasm: true,
        has_assets: false,
        essential: false,
        order: 0,
        source: ModuleSource::Binary,
        installed_at: String::new(),
        last_error: None,
    }]);
    screen.sub_view = super::central::CentralSubView::Detail;
    screen.detail_zone = super::central::DetailZone::Modules;

    // Press `p` -> open approval modal and uncheck `host_exec` (2nd item).
    assert!(matches!(
        screen.handle_key(ch('p'), true),
        super::central::CentralAction::None
    ));
    assert!(matches!(
        screen.handle_key(key(KeyCode::Down), true),
        super::central::CentralAction::None
    ));
    assert!(matches!(
        screen.handle_key(ch(' '), true),
        super::central::CentralAction::None
    ));
    let action = screen.handle_key(key(KeyCode::Enter), true);
    match action {
        super::central::CentralAction::Enable { module, approve } => {
            assert_eq!(module, "local/risky-mod");
            assert_eq!(approve, vec!["host_fs".to_string()]);
        }
        other => panic!("expected selective Enable action, got {other:?}"),
    }

    // Re-open ModuleInspect via `v`, press Enter to approve inline.
    screen.finish_ok("ok");
    assert!(matches!(
        screen.handle_key(ch('v'), true),
        super::central::CentralAction::None
    ));
    assert!(matches!(
        screen.handle_key(key(KeyCode::Enter), true),
        super::central::CentralAction::None
    ));
    let inline = screen.handle_key(key(KeyCode::Enter), true);
    match inline {
        super::central::CentralAction::Enable { module, approve } => {
            assert_eq!(module, "local/risky-mod");
            assert_eq!(
                approve,
                vec!["host_fs".to_string(), "host_exec".to_string()]
            );
        }
        other => panic!("expected inline Enable action, got {other:?}"),
    }
}

#[test]
fn install_modal_prompts_for_oci_spec_without_alias_mentions() {
    let mut screen = CentralScreen::default();
    let theme = SurfaceTheme::dark(None);
    screen.open_from_workspace();
    assert_eq!(screen.handle_key(ch('i'), true), CentralAction::None);
    let text = buf_to_text(&render_with_theme(&screen, 100, 32, &theme));
    assert!(text.contains("ghcr.io/org/module"), "{text}");
    assert!(!text.contains("别名"), "{text}");
}
