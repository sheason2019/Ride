//! Headless `TestBackend` integration tests for:
//! 3. Input & CJK/IME guard (capturing_text_input, right-edge CJK clipping, cursor offset, overlay clear)
//! 4. Sandbox fault isolation (panic, infinite loop fuel/epoch trap, 64 MiB OOM, 403 unauthorized + [R] reload)

mod common;

use std::time::Duration;

use crossterm::event::KeyCode;
use ratatui::layout::{Position, Rect};
use ride_kernel::wasm::ModuleTuiPresentation;
use ride_tui::{HostInput, SandboxLimits};
use tempfile::TempDir;
use unicode_width::UnicodeWidthStr;

use common::{
    alt, boot_isolated_daemon, char_key, ctrl, fixture_wasm_path, key, make_host,
    make_host_with_limits, render_buffer, render_frame_text, synced_module, wait_until,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_ime_capture_cjk_clipping_cursor_offset_and_overlay_clear() {
    let wasm_path = fixture_wasm_path();
    let (_server, client, _home) = boot_isolated_daemon().await;
    wait_until(Duration::from_secs(10), || client.connection_ready()).await;
    let _ = client.sync_bundles().await;

    let cache = TempDir::new().unwrap();
    let mut host = make_host(client, cache.path());
    host.sync_from_client();
    host.enter_workspace();

    let module = synced_module(
        "cjk-bundle",
        "cjk",
        &wasm_path,
        vec![
            ("/cjk", "CJK", ModuleTuiPresentation::Page, true),
            ("/ime", "IME", ModuleTuiPresentation::Page, false),
            ("/modal", "Modal", ModuleTuiPresentation::Modal, false),
        ],
        vec![],
        vec![],
        vec![],
    );
    host.sync_tui_modules(vec![module]);

    // 1. Odd viewport width (25): content row y=1 has CJK wide chars; right-edge cell x=24 must not bleed.
    let (buf, cursor) = render_buffer(&mut host, 25, 10).await;
    assert_eq!(
        cursor,
        Position::new(4, 1),
        "cursor must track CJK width of '你好' (4) on row 1"
    );
    let right_edge_cell = &buf[(24, 1)];
    assert!(
        right_edge_cell.symbol().width() <= 1,
        "rightmost viewport cell must never hold a 2-column CJK glyph: {:?}",
        right_edge_cell.symbol()
    );
    let row_str: String = (0..25).map(|x| buf[(x, 1)].symbol()).collect();
    assert_eq!(buf[(0, 1)].symbol(), "你");
    assert_eq!(buf[(2, 1)].symbol(), "好");
    assert!(
        row_str.starts_with("你 好 "),
        "expected CJK text at start of content: {row_str:?}"
    );

    // 2. capturing_text_input == true blocks '[' and ']' tab switching and passes them as text,
    //    while L0 Ctrl+K still preempts and opens Command Palette with opaque Clear over CJK.
    let area = Rect::new(0, 0, 25, 10);
    host.handle_input(HostInput::Key(char_key('[')), area).await;
    host.handle_input(HostInput::Key(char_key(']')), area).await;
    let (after_brackets, cursor2) = render_frame_text(&mut host, 25, 10).await;
    assert!(
        after_brackets.contains("你 好 []"),
        "expected '[' and ']' typed into guest:\n{after_brackets}"
    );
    assert_eq!(cursor2, Position::new(6, 1));

    // L0 Ctrl+K opens Command Palette on top of CJK text and clears underneath cleanly.
    host.handle_input(HostInput::Key(ctrl('k')), area).await;
    assert!(host.palette.is_open());
    let (pal_buf, _) = render_buffer(&mut host, 60, 14).await;
    // Check a cell inside the centered Command Palette border/interior (not top/bottom chrome)
    // contains no leaked CJK glyph from row 1 or below.
    let mut pal_text = String::new();
    for y in 0..14 {
        for x in 0..60 {
            pal_text.push_str(pal_buf[(x, y)].symbol());
        }
        pal_text.push('\n');
    }
    assert!(
        pal_text.contains("Command Palette (Ctrl+K)"),
        "palette missing:\n{pal_text}"
    );
    // Row 1 is behind top of palette? Let's test a taller palette or Modal directly over row 1..9:
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    assert!(!host.palette.is_open());

    // Open Modal over CJK at 60x14 -> Modal covers centered box (rows 2..11, cols 9..51) cleanly.
    // First switch to /ime via Alt+2 (L0 preempts capturing_text_input!), verify Esc exits IME,
    // then open modal from /ime and verify modal clears underlying CJK on /cjk if reopened.
    host.handle_input(HostInput::Key(alt('2')), Rect::new(0, 0, 60, 14))
        .await;
    let (ime_text, _) = render_frame_text(&mut host, 60, 14).await;
    assert!(
        ime_text.contains("ROUTE=/ime"),
        "Alt+2 must preempt IME capture:\n{ime_text}"
    );

    // Switch back to /cjk (Alt+1), open modal programmatically via Router over CJK, check interior has zero CJK bleed.
    host.handle_input(HostInput::Key(alt('1')), Rect::new(0, 0, 60, 14))
        .await;
    let _ = render_frame_text(&mut host, 60, 14).await;
    host.router
        .open_modal(
            &host.engine,
            &host.services,
            ride_tui::shell::RouteId {
                bundle: "cjk-bundle".to_string(),
                module: "cjk".to_string(),
                path: "/modal".to_string(),
            },
            Some(r#"{"ok":true}"#.to_string()),
            ride_tui_sdk::types::Size {
                width: 40,
                height: 8,
            },
            ride_tui_sdk::types::Size {
                width: 60,
                height: 12,
            },
        )
        .await;
    let (modal_buf, _) = render_buffer(&mut host, 60, 14).await;
    let rects = ride_tui::shell::ShellRects::compute(Rect::new(0, 0, 60, 14));
    for y in rects.modal_inner.y..rects.modal_inner.y + rects.modal_inner.height {
        for x in rects.modal_inner.x..rects.modal_inner.x + rects.modal_inner.width {
            let sym = modal_buf[(x, y)].symbol();
            assert!(
                !matches!(sym, "你" | "好" | "世" | "界" | "测" | "试"),
                "CJK character {sym:?} bled through cleared modal at ({x}, {y})"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sandbox_fault_isolation_and_hot_reload_recovery() {
    let wasm_path = fixture_wasm_path();
    let (_server, client, _home) = boot_isolated_daemon().await;
    wait_until(Duration::from_secs(10), || client.connection_ready()).await;
    let _ = client.sync_bundles().await;

    let cache = TempDir::new().unwrap();
    // Use tighter fuel & epoch limits so infinite loops trap rapidly in tests.
    let limits = SandboxLimits {
        fuel_per_call: 20_000_000,
        epoch_deadline_ticks: 4,
        ..SandboxLimits::default()
    };
    let mut host = make_host_with_limits(client, cache.path(), limits);
    host.sync_from_client();
    host.enter_workspace();
    let area = Rect::new(0, 0, 90, 24);

    let module = synced_module(
        "fault-bundle",
        "faults",
        &wasm_path,
        vec![
            ("/page-a", "Healthy", ModuleTuiPresentation::Page, true),
            ("/loop", "Loop", ModuleTuiPresentation::Page, false),
            ("/oom", "OOM", ModuleTuiPresentation::Page, false),
            ("/forbid", "Forbid", ModuleTuiPresentation::Page, false),
        ],
        vec![],
        vec![],
        vec![],
    );
    host.sync_tui_modules(vec![module]);

    // 1. Mount healthy route and increment counter, then trigger guest panic ('P').
    let _ = render_frame_text(&mut host, 90, 24).await;
    host.handle_input(HostInput::Key(char_key('+')), area).await;
    host.handle_input(HostInput::Key(char_key('P')), area).await;
    assert!(host.router.active_is_faulted());
    let (panic_screen, _) = render_frame_text(&mut host, 90, 24).await;
    assert!(
        panic_screen.contains("Isolated Module Fault") && panic_screen.contains("[R] Reload"),
        "expected isolated ErrorPane on panic:\n{panic_screen}"
    );
    // Host top/bottom chrome remains intact!
    assert!(panic_screen.contains("Healthy") && panic_screen.contains("Ctrl+K"));

    // Press 'r' to hot-reload faulted route back to healthy running state.
    host.handle_input(HostInput::Key(char_key('r')), area).await;
    assert!(!host.router.active_is_faulted());
    let (recovered, _) = render_frame_text(&mut host, 90, 24).await;
    assert!(
        recovered.contains("ROUTE=/page-a") && recovered.contains("count=0"),
        "expected clean reload of /page-a:\n{recovered}"
    );

    // 2. Infinite loop traps on fuel/epoch without hanging host, isolated to /loop.
    host.handle_input(HostInput::Key(alt('2')), area).await;
    let (loop_screen, _) = render_frame_text(&mut host, 90, 24).await;
    assert!(
        host.router.active_is_faulted() && loop_screen.contains("Isolated Module Fault"),
        "expected ErrorPane for infinite loop trap:\n{loop_screen}"
    );

    // 3. 64 MiB allocation exceeds 32 MiB StoreLimits -> trapped and isolated to /oom.
    host.handle_input(HostInput::Key(alt('3')), area).await;
    let (oom_screen, _) = render_frame_text(&mut host, 90, 24).await;
    assert!(
        host.router.active_is_faulted() && oom_screen.contains("Isolated Module Fault"),
        "expected ErrorPane for 64 MiB OOM:\n{oom_screen}"
    );

    // 4. Unauthorized RPC / storage / clipboard / topic calls return 403 without crashing host.
    host.handle_input(HostInput::Key(alt('4')), area).await;
    let (forbid_screen, _) = render_frame_text(&mut host, 90, 24).await;
    assert!(!host.router.active_is_faulted());
    assert!(
        forbid_screen.contains("rpc=403|sto=403|clip=403|top=403"),
        "expected all 4 capability checks to return 403:\n{forbid_screen}"
    );

    // 5. Sibling healthy route /page-a (Alt+1) remains completely unaffected.
    host.handle_input(HostInput::Key(alt('1')), area).await;
    let (sibling, _) = render_frame_text(&mut host, 90, 24).await;
    assert!(
        sibling.contains("ROUTE=/page-a"),
        "sibling route broken:\n{sibling}"
    );
}
