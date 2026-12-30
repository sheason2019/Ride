use super::*;
use crate::screens::CentralAction;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ride_kernel::module::{ModuleSource, PackageDependency};
use ride_kernel::{
    ConnectionState, ModuleSyncState, PermissionDefinitionView, PermissionGrantView,
};

fn k(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn wheel(up: bool) -> MouseEvent {
    MouseEvent {
        kind: if up {
            MouseEventKind::ScrollUp
        } else {
            MouseEventKind::ScrollDown
        },
        column: 50,
        row: 15,
        modifiers: KeyModifiers::NONE,
    }
}

fn draw_buf(screen: &CentralScreen, w: u16, h: u16) -> Buffer {
    let theme = SurfaceTheme::dark(None);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| screen.render(f, f.area(), &theme))
        .unwrap()
        .buffer
        .clone()
}

fn row_str(buf: &Buffer, y: u16) -> String {
    let mut out = String::new();
    let mut x = 0u16;
    while x < buf.area.width {
        let sym = buf[(x, y)].symbol();
        out.push_str(sym);
        x = x.saturating_add(sym.width().max(1) as u16);
    }
    out
}

fn rich_module_screen() -> CentralScreen {
    let mut s = CentralScreen::default();
    s.set_connection(
        "http://127.0.0.1:17433",
        true,
        ConnectionState::Connected { module_count: 2 },
        ModuleSyncState::Ready { module_count: 2 },
        1,
    );
    let channels: Vec<PermissionDefinitionView> = (0..8)
        .map(|i| PermissionDefinitionView {
            id: format!("agent/ext/channel-{i}"),
            provider: "local/main".into(),
            mode: OperationMode::Request,
            default_permission: DefaultPermission::Approve,
            allow_list: vec![
                "ghcr.io/sheason2019/ride-std-peer".into(),
                "ghcr.io/sheason2019/ride-std-chat".into(),
            ],
            description: "Receive live streaming tool output events for long channel wrap verification across multiple lines.".into(),
        })
        .collect();
    s.set_modules(vec![
        ModuleView {
            id: "local/main".into(),
            storage_key: ride_kernel::storage_key("local/main"),
            version: "1.0.0".into(),
            protocol: ride_kernel::PROTOCOL_VERSION.into(),
            shells: Default::default(),
            enabled: true,
            disabled: false,
            explicit: true,
            is_meta: false,
            dependencies: vec![PackageDependency {
                package: "local/dep".into(),
                version: Some("0.5.0".into()),
                optional: false,
            }],
            defined_permissions: channels,
            required_permissions: vec![PermissionGrantView {
                permission: "provider/llm/stream".into(),
                provider: String::new(),
                description: "Stream LLM completion deltas".into(),
                reason: String::new(),
                default_permission: DefaultPermission::Approve,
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
            warnings: vec![],
            last_error: None,
        },
        ModuleView {
            id: "local/dep".into(),
            storage_key: ride_kernel::storage_key("local/dep"),
            version: "0.5.0".into(),
            protocol: ride_kernel::PROTOCOL_VERSION.into(),
            shells: Default::default(),
            enabled: true,
            disabled: false,
            explicit: false,
            is_meta: false,
            dependencies: vec![],
            defined_permissions: vec![],
            required_permissions: vec![],
            pending_permissions: vec![],
            has_wasm: true,
            has_assets: false,
            essential: false,
            order: 1,
            source: ModuleSource::Binary,
            installed_at: String::new(),
            warnings: vec![],
            last_error: None,
        },
    ]);
    s.open_from_workspace();
    s.detail_module_id = "local/main".into();
    s.sub_view = super::super::CentralSubView::Module;
    s
}

#[test]
fn module_detail_alignment_wrapping_keyboard_tiles_and_scroll() {
    let mut s = rich_module_screen();
    let buf = draw_buf(&s, 96, 30);
    let lines: Vec<String> = (0..buf.area.height).map(|y| row_str(&buf, y)).collect();
    let col_of = |needle: &str| {
        lines
            .iter()
            .find_map(|l| l.find(needle))
            .unwrap_or_else(|| panic!("missing `{needle}` in:\n{}", lines.join("\n")))
    };

    let dep_t = col_of("local/dep");
    let dep_d = col_of("v0.5.0");
    let perm_t = col_of("provider/llm/stream");
    let perm_d = col_of("Stream LLM completion deltas");
    let ch_t = col_of("agent/ext/channel-0");
    let ch_d = col_of("Receive live streaming");
    let ch_w = col_of("白名单:");
    assert_eq!(dep_t, dep_d, "dep title and version must align");
    assert_eq!(perm_t, perm_d, "permission title and desc must align");
    assert_eq!(ch_t, ch_d, "channel title and desc must align");
    assert_eq!(ch_t, ch_w, "channel whitelist must align with title");
    assert_eq!(dep_t, perm_t, "sections must share left column");
    let text = lines.join("\n");
    assert!(
        text.contains("ghcr.io/sheason2019/ride-std-peer")
            && text.contains("ghcr.io/sheason2019/ride-std-chat"),
        "whitelist must wrap without truncating module IDs:\n{text}"
    );

    // Keyboard traversal: Actions -> Dep(0) -> Permission(0, Ask=1) -> Right (Deny=2) -> Enter.
    assert_eq!(s.module_focus, ModuleDetailFocus::Actions);
    s.handle_key(k(KeyCode::Down), true);
    assert_eq!(s.module_focus, ModuleDetailFocus::Dep(0));
    s.handle_key(k(KeyCode::Down), true);
    assert_eq!(
        s.module_focus,
        ModuleDetailFocus::Permission { idx: 0, choice: 1 }
    );
    s.handle_key(k(KeyCode::Right), true);
    assert_eq!(
        s.module_focus,
        ModuleDetailFocus::Permission { idx: 0, choice: 2 }
    );
    assert_eq!(
        s.handle_key(k(KeyCode::Enter), true),
        CentralAction::SetPermissionGrant {
            module: "local/main".into(),
            permission: "provider/llm/stream".into(),
            decision: PermissionDecision::Deny,
        }
    );
    s.finish_ok("ok");

    // Stepping down to the last channel auto-scrolls the card viewport.
    for _ in 0..8 {
        s.handle_key(k(KeyCode::Down), true);
    }
    assert_eq!(s.module_focus, ModuleDetailFocus::Channel(7));
    let _ = draw_buf(&s, 96, 30);
    let auto_scrolled = s.module_detail_scroll.get();
    assert!(auto_scrolled > 0, "expected auto-scroll on lower channel");

    // Mouse wheel scrolls freely without snapping back to focused tile.
    s.handle_mouse(wheel(true), true);
    let _ = draw_buf(&s, 96, 30);
    assert!(
        s.module_detail_scroll.get() < auto_scrolled,
        "mouse wheel up must move scroll position"
    );
}

#[test]
fn module_detail_keybar_pgup_not_clickable_and_dep_badge_hovers_and_opens() {
    use crate::engine::HostMouseHit;
    use crossterm::event::MouseButton;

    let mut s = rich_module_screen();
    let buf = draw_buf(&s, 96, 30);
    let lines: Vec<String> = (0..buf.area.height).map(|y| row_str(&buf, y)).collect();

    // PgUp/Dn keybar hint must not register a dead clickable hit target.
    let keybar_y = buf.area.height - 1;
    for x in 0..buf.area.width {
        let hit = s.hit_map.borrow().hit_test(x, keybar_y);
        assert_ne!(
            hit,
            HostMouseHit::Target("keybar:PgUp/Dn".into()),
            "PgUp/Dn must not be a clickable target"
        );
    }

    // Hovering and clicking the right-hand status badge on the installed dep row
    // must hit `module:dep:0`, highlight the badge surface, and navigate to local/dep.
    let dep_y = lines
        .iter()
        .position(|l| l.contains("local/dep"))
        .expect("local/dep row") as u16;
    let badge_byte = lines[dep_y as usize]
        .find("已启用")
        .expect("dep status badge");
    let badge_x = lines[dep_y as usize][..badge_byte].width() as u16;
    assert_eq!(
        s.hit_map.borrow().hit_test(badge_x, dep_y),
        HostMouseHit::Target("module:dep:0".into())
    );
    let normal_bg = buf[(badge_x, dep_y)].bg;
    s.hover_pos.set(Some((badge_x, dep_y)));
    let hovered_buf = draw_buf(&s, 96, 30);
    assert_ne!(
        hovered_buf[(badge_x, dep_y)].bg,
        normal_bg,
        "hovering right status badge on dep row must highlight tile surface"
    );
    s.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: badge_x,
            row: dep_y,
            modifiers: KeyModifiers::NONE,
        },
        true,
    );
    assert_eq!(s.detail_module_id, "local/dep");
}
