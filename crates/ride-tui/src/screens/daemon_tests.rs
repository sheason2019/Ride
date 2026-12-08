use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ride_client::{BundleSyncState, ConnectionState};
use ride_kernel::DaemonEntry;
use ride_kernel::bundle::{BundleSource, BundleView};

use super::{DaemonAction, DaemonScreen, DaemonSubView};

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
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn list_page_renders_centered_and_handles_add_settings_forget() {
    let mut screen = DaemonScreen::default();
    screen.set_paths("/tmp/ride-home", "/tmp/ride-home/logs/tui.log");
    screen.set_saved_daemons(vec![DaemonEntry {
        url: "https://remote.example:17433".to_string(),
        token: "tok".to_string(),
        last_used: "2026-01-01T00:00:00Z".to_string(),
    }]);

    assert_eq!(screen.sub_view(), DaemonSubView::List);
    let text = render_text(&screen, 100, 26);
    assert!(text.contains("Ride · Daemon Manager"), "{text}");
    assert!(text.contains("Local Daemon"), "{text}");
    assert!(text.contains("remote.example:17433"), "{text}");
    assert!(text.contains("+ Add remote daemon"), "{text}");
    let footer = text.lines().last().unwrap_or_default();
    assert!(
        footer.contains("Enter open detail · a add · d remove · s settings · q quit"),
        "{footer}"
    );
    assert!(
        !footer.contains("i install") && !footer.contains("u upgrade"),
        "{footer}"
    );

    // 'd' on Local Daemon refuses removal; 'd' on remote emits ForgetDaemon.
    assert_eq!(screen.handle_key(ch('d'), false), DaemonAction::None);
    screen.handle_key(key(KeyCode::Down), false);
    assert_eq!(
        screen.handle_key(ch('d'), false),
        DaemonAction::ForgetDaemon("https://remote.example:17433".to_string())
    );

    // 's' opens Settings panel and 'Esc' closes it.
    screen.handle_key(ch('s'), false);
    let settings_view = render_text(&screen, 100, 26);
    assert!(
        settings_view.contains("/tmp/ride-home/logs/tui.log"),
        "{settings_view}"
    );
    screen.handle_key(key(KeyCode::Esc), false);

    // 'a' opens Add Remote Daemon panel; enter URL + Tab + secret + Enter.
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
fn detail_page_shows_bundles_cta_and_esc_returns_to_list() {
    let mut screen = DaemonScreen::default();
    let mut counts = HashMap::new();
    counts.insert("ride-std".to_string(), 4);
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
    screen.set_bundles(vec![BundleView {
        name: "ride-std".to_string(),
        version: "0.1.0".to_string(),
        enabled: true,
        declared: vec![],
        approved: vec![],
        pending: vec![],
        modules: vec!["agent".into(), "client".into()],
        essential: true,
        order: 0,
        source: BundleSource::Binary,
        installed_at: String::new(),
        last_error: None,
    }]);

    // Enter from List row 0 (Local Daemon) -> Detail.
    let sel = screen.handle_key(key(KeyCode::Enter), true);
    assert_eq!(
        sel,
        DaemonAction::SelectDaemon {
            url: "http://127.0.0.1:17433".to_string(),
            is_local: true,
        }
    );
    assert_eq!(screen.sub_view(), DaemonSubView::Detail);

    let detail = render_text(&screen, 110, 28);
    assert!(detail.contains("Enter Workspace"), "{detail}");
    assert!(detail.contains("ride-std"), "{detail}");
    assert!(detail.contains("2 mods · 4 TUI"), "{detail}");
    let footer = detail.lines().last().unwrap_or_default();
    assert!(
        footer.contains("Esc list · c/Enter workspace · Space toggle"),
        "{footer}"
    );
    assert!(footer.contains("q quit"), "{footer}");

    // Enter on CTA (cursor 0) enters workspace; Esc returns to List.
    assert_eq!(
        screen.handle_key(key(KeyCode::Enter), true),
        DaemonAction::EnterWorkspace
    );
    assert_eq!(
        screen.handle_key(key(KeyCode::Esc), true),
        DaemonAction::None
    );
    assert_eq!(screen.sub_view(), DaemonSubView::List);
}

#[test]
fn local_daemon_row_uses_restrained_styles_without_highlight_block_or_white_washout() {
    use ratatui::style::{Color, Modifier};
    use ride_tui_widgets::theme::{CODE_FG, MUTED_FG, RIDE_ORANGE, TEXT_FG};

    let mut screen = DaemonScreen::default();
    screen.set_connection(
        "http://127.0.0.1:17433",
        true,
        ConnectionState::Connected {
            module_count: 4,
            client_module_count: 0,
            ui_module_count: 0,
        },
        BundleSyncState::Ready {
            module_count: 4,
            client_module_count: 0,
            ui_module_count: 0,
        },
        0,
        HashMap::new(),
    );

    let backend = TestBackend::new(100, 26);
    let mut term = Terminal::new(backend).unwrap();
    let completed = term.draw(|f| screen.render(f, f.area())).unwrap();
    let buf = completed.buffer;

    let mut local_row = None;
    for y in 0..buf.area.height {
        let row_str: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
        if row_str.contains("Local Daemon") {
            local_row = Some((y, row_str));
            break;
        }
    }
    let (y, row_str) = local_row.expect("Local Daemon row must be rendered");
    let col_of = |needle: &str| -> u16 {
        let byte_idx = row_str
            .find(needle)
            .unwrap_or_else(|| panic!("missing {needle:?} in {row_str:?}"));
        row_str[..byte_idx].chars().count() as u16
    };
    let indicator_x = col_of("▸");
    let label_x = col_of("Local Daemon");
    let url_x = col_of("http://127.0.0.1:17433");
    let badge_x = col_of("●");

    for x in 0..buf.area.width {
        let cell = &buf[(x, y)];
        assert_eq!(
            cell.bg,
            Color::Reset,
            "unexpected non-reset background {:?} at x={x}",
            cell.bg
        );
        assert!(
            !cell.modifier.contains(Modifier::REVERSED),
            "unexpected REVERSED modifier at x={x}"
        );
        assert_ne!(
            cell.fg, TEXT_FG,
            "unexpected hardcoded light-washout TEXT_FG at x={x}"
        );
    }

    assert_eq!(buf[(indicator_x, y)].fg, RIDE_ORANGE);
    assert!(buf[(indicator_x, y)].modifier.contains(Modifier::BOLD));
    assert_eq!(buf[(label_x, y)].fg, Color::Reset);
    assert!(buf[(label_x, y)].modifier.contains(Modifier::BOLD));
    assert_eq!(buf[(url_x, y)].fg, MUTED_FG);
    assert_eq!(buf[(badge_x, y)].fg, CODE_FG);
}
