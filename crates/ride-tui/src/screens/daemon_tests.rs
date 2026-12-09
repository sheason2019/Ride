use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ride_client::{BundleSyncState, ConnectionState};
use ride_kernel::DaemonEntry;
use ride_kernel::bundle::{BundleSource, BundleView};
use ride_kernel::wasm::DangerousPermission;
use unicode_width::UnicodeWidthStr;

use super::{DaemonAction, DaemonProbeStatus, DaemonScreen, DaemonSubView, DetailZone};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ch(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

fn render_text(screen: &DaemonScreen, w: u16, h: u16) -> String {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    let completed = term.draw(|f| screen.render(f, f.area())).unwrap();
    let buf = completed.buffer;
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

fn sample_bundles() -> Vec<BundleView> {
    vec![
        BundleView {
            name: "acme-tools".to_string(),
            version: "1.2.0".to_string(),
            enabled: false,
            declared: vec![DangerousPermission::HostFs, DangerousPermission::HostNet],
            approved: vec![],
            pending: vec![DangerousPermission::HostFs, DangerousPermission::HostNet],
            modules: vec!["tool-runner".into(), "tool-viewer-tui".into()],
            essential: false,
            order: 0,
            source: BundleSource::Remote {
                spec: "acme/tools".to_string(),
                url: "https://example.invalid/acme.zip".to_string(),
                tag: Some("v1.2.0".to_string()),
                sha256: "9f84a123bcdef01234567890".to_string(),
            },
            installed_at: "2026-12-09".to_string(),
            last_error: Some("wasm init trapped: missing host_net capability".to_string()),
        },
        BundleView {
            name: "中文扩展包".to_string(),
            version: "0.4.2".to_string(),
            enabled: true,
            declared: vec![],
            approved: vec![],
            pending: vec![],
            modules: vec!["chat".into(), "workspace".into()],
            essential: true,
            order: 1,
            source: BundleSource::Binary,
            installed_at: String::new(),
            last_error: None,
        },
    ]
}

fn connect_local(screen: &mut DaemonScreen) {
    let mut counts = HashMap::new();
    counts.insert("中文扩展包".to_string(), 4);
    screen.set_connection(
        "http://127.0.0.1:17433",
        true,
        ConnectionState::Connected {
            module_count: 11,
            client_module_count: 2,
            ui_module_count: 1,
        },
        BundleSyncState::Ready {
            module_count: 11,
            client_module_count: 2,
            ui_module_count: 1,
        },
        4,
        counts,
    );
    screen.set_bundles(sample_bundles());
}

#[test]
fn page1_cards_scroll_probe_forget_and_add_modal() {
    let mut screen = DaemonScreen::default();
    screen.set_paths("/tmp/ride-home", "/tmp/ride-home/logs/tui.log");
    screen.set_saved_daemons(vec![
        DaemonEntry {
            url: "https://remote.example:17433".to_string(),
            token: "tok".to_string(),
            last_used: "2026-01-01T00:00:00Z".to_string(),
        },
        DaemonEntry {
            url: "http://10.0.2.15:17433".to_string(),
            token: String::new(),
            last_used: "2026-01-01T00:00:00Z".to_string(),
        },
    ]);
    screen.set_probe_status("https://remote.example:17433", DaemonProbeStatus::Online);
    screen.set_probe_status("http://10.0.2.15:17433", DaemonProbeStatus::Offline);

    assert_eq!(screen.sub_view(), DaemonSubView::List);
    let text = render_text(&screen, 96, 26);
    assert!(text.contains("Ride · 守护进程"), "{text}");
    assert!(text.contains("┌") && text.contains("┘"), "{text}");
    assert!(text.contains("本地守护进程"), "{text}");
    assert!(text.contains("remote.example:17433"), "{text}");
    assert!(text.contains("在线"), "{text}");
    assert!(text.contains("离线"), "{text}");
    assert!(text.contains("+ 添加守护进程"), "{text}");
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

    // 'r' emits ProbeDaemons for inactive nodes.
    let probe = screen.handle_key(ch('r'), false);
    assert!(matches!(probe, DaemonAction::ProbeDaemons(ref v) if v.len() == 2));

    // 'x' on local node refuses removal; on remote node emits ForgetDaemon.
    assert_eq!(screen.handle_key(ch('x'), false), DaemonAction::None);
    screen.handle_key(key(KeyCode::Down), false);
    assert_eq!(
        screen.handle_key(ch('x'), false),
        DaemonAction::ForgetDaemon("https://remote.example:17433".to_string())
    );

    // 's' opens Settings modal, 'Esc' closes.
    screen.handle_key(ch('s'), false);
    let settings_view = render_text(&screen, 96, 26);
    assert!(settings_view.contains("系统设置"), "{settings_view}");
    assert!(
        settings_view.contains("/tmp/ride-home/logs/tui.log"),
        "{settings_view}"
    );
    screen.handle_key(key(KeyCode::Esc), false);

    // 'a' opens AddDaemon modal (borderless left-rail inputs); Tab switches field, Enter submits.
    screen.handle_key(ch('a'), false);
    for c in "https://other.example".chars() {
        screen.handle_key(ch(c), false);
    }
    screen.handle_key(key(KeyCode::Tab), false);
    for c in "sec".chars() {
        screen.handle_key(ch(c), false);
    }
    let act = screen.handle_key(key(KeyCode::Enter), false);
    assert_eq!(
        act,
        DaemonAction::AddDaemon {
            url: "https://other.example".to_string(),
            secret: Some("sec".to_string()),
        }
    );
    assert_eq!(screen.sub_view(), DaemonSubView::Detail);
}

#[test]
fn page2_dual_zones_expanded_bundle_card_filter_and_modals() {
    let mut screen = DaemonScreen::default();
    connect_local(&mut screen);

    // Drill into Page 2 -> starts in Zone 1 (Primary CTA focused).
    let sel = screen.handle_key(key(KeyCode::Enter), true);
    assert!(matches!(
        sel,
        DaemonAction::SelectDaemon { is_local: true, .. }
    ));
    assert_eq!(screen.sub_view(), DaemonSubView::Detail);
    assert_eq!(screen.detail_zone(), DetailZone::Node);

    let zone1_text = render_text(&screen, 100, 32);
    assert!(zone1_text.contains("← 守护进程"), "{zone1_text}");
    assert!(
        zone1_text.contains("┌") && zone1_text.contains("┘"),
        "{zone1_text}"
    );
    assert!(zone1_text.contains("进入工作区"), "{zone1_text}");
    assert!(zone1_text.contains("扩展包 (2)"), "{zone1_text}");

    // Enter in Zone 1 CTA enters workspace directly.
    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        DaemonAction::EnterWorkspace
    );

    // Down enters Zone 2 (Bundles): first bundle expands with modules, pending, error, actions.
    screen.handle_key(key(KeyCode::Down), true);
    assert_eq!(screen.detail_zone(), DetailZone::Bundles);
    let zone2_text = render_text(&screen, 100, 32);
    assert!(
        zone2_text.contains("tool-runner, tool-viewer-tui"),
        "{zone2_text}"
    );
    assert!(
        zone2_text.contains("待审：host_fs · host_net"),
        "{zone2_text}"
    );
    assert!(
        zone2_text.contains("missing host_net capability"),
        "{zone2_text}"
    );
    assert!(zone2_text.contains("[p] 审批启用"), "{zone2_text}");

    // 'p' opens Approve checklist; 'a' toggles all, Enter approves.
    screen.handle_key(ch('p'), true);
    let approve_view = render_text(&screen, 100, 32);
    assert!(
        approve_view.contains("权限审批 · acme-tools"),
        "{approve_view}"
    );
    assert!(approve_view.contains("[✓] host_fs"), "{approve_view}");
    screen.handle_key(ch('a'), true); // uncheck all
    screen.handle_key(key(KeyCode::Enter), true);
    let err_view = render_text(&screen, 100, 32);
    assert!(err_view.contains("需勾选全部权限"), "{err_view}");
    screen.handle_key(ch('a'), true); // check all
    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        DaemonAction::Enable {
            bundle: "acme-tools".to_string(),
            approve: vec!["host_fs".to_string(), "host_net".to_string()],
        }
    );

    // '/' filters bundles; Esc clears filter; another Esc returns to Page 1.
    screen.finish_ok("ok");
    screen.handle_key(ch('/'), true);
    for c in "中文".chars() {
        screen.handle_key(ch(c), true);
    }
    let filtered = render_text(&screen, 100, 32);
    assert!(filtered.contains("扩展包 (1/2)"), "{filtered}");
    assert!(filtered.contains("中文扩展包"), "{filtered}");
    assert!(!filtered.contains("tool-runner"), "{filtered}");

    screen.handle_key(key(KeyCode::Enter), true); // lock filter
    screen.handle_key(key(KeyCode::Esc), true); // clear filter
    assert_eq!(screen.sub_view(), DaemonSubView::Detail);
    screen.handle_key(key(KeyCode::Esc), true); // return to Page 1
    assert_eq!(screen.sub_view(), DaemonSubView::List);
}

#[test]
fn adaptive_colors_cjk_alignment_and_narrow_fallback() {
    use ratatui::style::{Color, Modifier};
    use ride_tui_widgets::theme::{BORDER_FG, CODE_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG};

    let mut screen = DaemonScreen::default();
    connect_local(&mut screen);
    screen.set_saved_daemons(vec![DaemonEntry {
        url: "https://节点.example:17433".to_string(),
        token: "tok".to_string(),
        last_used: "2026-01-01T00:00:00Z".to_string(),
    }]);

    let backend = TestBackend::new(96, 26);
    let mut term = Terminal::new(backend).unwrap();
    let buf = term.draw(|f| screen.render(f, f.area())).unwrap().buffer;

    // Verify zero non-reset backgrounds, zero REVERSED, zero white-on-light TEXT_FG anywhere.
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            assert_eq!(cell.bg, Color::Reset, "non-reset bg at ({x},{y})");
            assert!(!cell.modifier.contains(Modifier::REVERSED));
            assert_ne!(cell.fg, TEXT_FG, "hardcoded TEXT_FG at ({x},{y})");
        }
    }

    // Verify Page 1 floating card uses centered BORDER_FG border with outer breathing margin.
    let card_tl = (0..buf.area.height)
        .find_map(|y| {
            (0..buf.area.width)
                .find(|&x| buf[(x, y)].symbol() == "┌")
                .map(|x| (x, y))
        })
        .expect("Page 1 floating card border must render");
    assert!(card_tl.0 >= 8, "card should be centered: {card_tl:?}");
    assert!(card_tl.1 >= 2, "card should float vertically: {card_tl:?}");
    assert_eq!(buf[card_tl].fg, BORDER_FG);

    // Verify local daemon rail uses RIDE_ORANGE + BOLD, title uses Reset + BOLD, status uses CODE_FG.
    let mut title_row = None;
    for y in 0..buf.area.height {
        let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
        if row.contains("┃") && row.contains("本") {
            title_row = Some((y, row));
            break;
        }
    }
    let (y, row) = title_row.expect("focused card line must render");
    let col_of = |needle: &str| -> u16 {
        let idx = row.find(needle).unwrap();
        row[..idx]
            .chars()
            .map(|c| c.to_string().width().max(1))
            .sum::<usize>() as u16
    };
    let rail_x = col_of("┃");
    let dot_x = col_of("●");
    assert_eq!(buf[(rail_x, y)].fg, RIDE_ORANGE);
    assert!(buf[(rail_x, y)].modifier.contains(Modifier::BOLD));
    assert_eq!(buf[(dot_x, y)].fg, CODE_FG);
    let _ = MUTED_FG;

    // Page 2 card + active modal layer: Page 2 card keeps BORDER_FG while modal uses RIDE_ORANGE.
    screen.handle_key(key(KeyCode::Enter), true);
    screen.handle_key(key(KeyCode::Down), true);
    screen.handle_key(ch('?'), true);
    let modal_buf = term.draw(|f| screen.render(f, f.area())).unwrap().buffer;
    let orange_tl = (0..modal_buf.area.height).any(|row_y| {
        (0..modal_buf.area.width).any(|x| {
            modal_buf[(x, row_y)].symbol() == "┌" && modal_buf[(x, row_y)].fg == RIDE_ORANGE
        })
    });
    assert!(orange_tl, "active modal border must use RIDE_ORANGE");

    // Narrow, odd & short widths in Detail + Modals must never panic or split CJK glyphs on right edge.
    for (w, h) in [(32u16, 10u16), (39, 20), (45, 22), (76, 20), (72, 16)] {
        let b = TestBackend::new(w, h);
        let mut t = Terminal::new(b).unwrap();
        let completed = t.draw(|f| screen.render(f, f.area())).unwrap();
        for row_y in 0..h {
            assert!(
                completed.buffer[(w - 1, row_y)].symbol().width() <= 1,
                "wide glyph split at width={w}, y={row_y}"
            );
        }
    }
}
