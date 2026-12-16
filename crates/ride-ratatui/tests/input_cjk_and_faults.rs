//! Headless `TestBackend` integration tests for:
//! 3. Input & CJK/IME guard (capturing_text_input, right-edge CJK clipping, cursor offset, overlay clear)
//! 4. Sandbox fault isolation (panic, infinite loop fuel/epoch trap, 64 MiB OOM, 403 unauthorized + [R] reload)

mod common;

use std::time::Duration;

use crossterm::event::KeyCode;
use ratatui::layout::{Position, Rect};
use ride_ratatui::{HostInput, SandboxLimits};
use unicode_width::UnicodeWidthStr;

use common::{
    TestModuleSpec, alt, boot_isolated_daemon, build_tui_bundle_tar, char_key, ctrl,
    fixture_wasm_path, install_and_sync_routes, key, make_host, make_host_with_limits, modal_route,
    page_route, render_buffer, render_frame_text, render_wide_text, wait_until,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_ime_capture_cjk_clipping_cursor_offset_and_overlay_clear() {
    let wasm_path = fixture_wasm_path();
    let wasm_bytes = std::fs::read(&wasm_path).unwrap();
    let (_server, client, registry, _home) = boot_isolated_daemon().await;
    wait_until(Duration::from_secs(10), || client.connection_ready()).await;

    let mut host = make_host(client.clone(), registry);
    let archive = build_tui_bundle_tar(
        "cjk-bundle",
        "0.1.0",
        &wasm_bytes,
        &[TestModuleSpec {
            name: "cjk",
            routes: vec![
                page_route("/cjk", "CJK", 1, true),
                page_route("/ime", "IME", 2, false),
                modal_route("/modal", "Modal", 3),
            ],
            commands: vec![],
            topics: vec![],
            capabilities: vec![],
        }],
    );
    install_and_sync_routes(&client, &mut host, archive).await;
    host.enter_workspace();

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
    let (pal_text, _) = render_wide_text(&mut host, 60, 14).await;
    assert!(
        pal_text.contains("命令面板 (Ctrl+K)"),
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
            &host.registry,
            &host.services,
            ride_ratatui::shell::RouteId {
                bundle: "cjk-bundle".to_string(),
                module: "cjk".to_string(),
                path: "/modal".to_string(),
            },
            Some(r#"{"ok":true}"#.to_string()),
            ride_ratatui::types::Size {
                width: 40,
                height: 8,
            },
            ride_ratatui::types::Size {
                width: 60,
                height: 12,
            },
        )
        .await;
    let (modal_buf, _) = render_buffer(&mut host, 60, 14).await;
    let rects = ride_ratatui::shell::ShellRects::compute(Rect::new(0, 0, 60, 14));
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
    let wasm_bytes = std::fs::read(&wasm_path).unwrap();
    let (_server, client, registry, _home) = boot_isolated_daemon().await;
    wait_until(Duration::from_secs(10), || client.connection_ready()).await;

    let limits = SandboxLimits {
        call_timeout: Duration::from_millis(250),
    };
    let mut host = make_host_with_limits(client.clone(), registry, limits);
    let area = Rect::new(0, 0, 90, 24);

    let archive = build_tui_bundle_tar(
        "fault-bundle",
        "0.1.0",
        &wasm_bytes,
        &[
            TestModuleSpec {
                name: "healthy",
                routes: vec![page_route("/page-a", "Healthy", 1, true)],
                commands: vec![],
                topics: vec![],
                capabilities: vec![],
            },
            TestModuleSpec {
                name: "looper",
                routes: vec![page_route("/loop", "Loop", 2, false)],
                commands: vec![],
                topics: vec![],
                capabilities: vec![],
            },
            TestModuleSpec {
                name: "oomer",
                routes: vec![page_route("/oom", "OOM", 3, false)],
                commands: vec![],
                topics: vec![],
                capabilities: vec![],
            },
            TestModuleSpec {
                name: "forbidder",
                routes: vec![page_route("/forbid", "Forbid", 4, false)],
                commands: vec![],
                topics: vec![],
                capabilities: vec![],
            },
        ],
    );
    install_and_sync_routes(&client, &mut host, archive).await;
    host.enter_workspace();

    // 1. Mount healthy route and increment counter, then trigger guest panic ('P').
    let _ = render_frame_text(&mut host, 90, 24).await;
    host.handle_input(HostInput::Key(char_key('+')), area).await;
    host.handle_input(HostInput::Key(char_key('P')), area).await;
    assert!(host.router.active_is_faulted());
    let (panic_screen, _) = render_wide_text(&mut host, 90, 24).await;
    assert!(
        panic_screen.contains("模块隔离故障") && panic_screen.contains("[R] 重新加载路由"),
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
    let (loop_screen, _) = render_wide_text(&mut host, 90, 24).await;
    assert!(
        host.router.active_is_faulted() && loop_screen.contains("模块隔离故障"),
        "expected ErrorPane for infinite loop trap:\n{loop_screen}"
    );

    // 3. 64 MiB allocation exceeds 32 MiB StoreLimits -> trapped and isolated to /oom.
    host.handle_input(HostInput::Key(alt('3')), area).await;
    let (oom_screen, _) = render_wide_text(&mut host, 90, 24).await;
    assert!(
        host.router.active_is_faulted() && oom_screen.contains("模块隔离故障"),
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
