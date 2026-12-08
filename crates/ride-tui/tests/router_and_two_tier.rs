//! Headless `TestBackend` integration tests for:
//! 1. Two-tier state machine & two-step Layer 1 boot flow:
//!    Daemon List -> Enter -> Daemon Detail -> Enter/c -> Layer 2 Workspace / EmptyWorkspaceScreen,
//!    plus Esc back to List, Ctrl+D round-trip, add/remove remote daemon, and footer isolation.
//! 2. Pure Router flows (Keep-Alive, Modal Stack, Ctrl+K Command Palette, Topic sync, Split layout)

mod common;

use std::time::Duration;

use crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ride_client::Client;
use ride_kernel::host::RidePaths;
use ride_kernel::wasm::ModuleTuiPresentation;
use ride_tui::HostInput;
use ride_tui::screens::DaemonSubView;
use ride_tui::shell::RouteId;
use tempfile::TempDir;

use common::{
    alt, boot_isolated_daemon, build_bundle_zip, char_key, click, ctrl, fixture_wasm_path, key,
    make_host, render_frame_text, synced_module, wait_until,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_tier_state_machine_and_ctrl_d_roundtrip_with_real_daemon() {
    let wasm_path = fixture_wasm_path();
    let wasm_bytes = std::fs::read(&wasm_path).unwrap();
    let area = Rect::new(0, 0, 100, 26);

    // 1. Disconnected client starts in Layer 1 Page 1 (Daemon Manager List).
    let cache = TempDir::new().unwrap();
    let disconnected_home = TempDir::new().unwrap();
    let disconnected_client = Client::with_files(
        RidePaths::new(disconnected_home.path()),
        "http://127.0.0.1:1".to_string(),
    );
    let mut disconnected_host = make_host(disconnected_client, cache.path());
    assert!(disconnected_host.is_layer1_active());
    assert_eq!(
        disconnected_host.daemon_screen.sub_view(),
        DaemonSubView::List
    );
    let (screen_disconn, _) = render_frame_text(&mut disconnected_host, 100, 26).await;
    assert!(
        screen_disconn.contains("Ride · Daemon Manager") && screen_disconn.contains("Local Daemon"),
        "expected Layer 1 Daemon List when disconnected:\n{screen_disconn}"
    );
    assert!(
        screen_disconn.contains("Enter open detail · a add · d remove · s settings · q quit"),
        "expected Daemon List footer:\n{screen_disconn}"
    );
    assert!(
        !screen_disconn.contains("i install") && !screen_disconn.contains("u upgrade"),
        "Detail footer leaked onto Daemon List:\n{screen_disconn}"
    );

    // 2. Connected daemon with 0 TUI modules STILL boots into Layer 1 Daemon List (no auto-skip).
    let (_server, client, home) = boot_isolated_daemon().await;
    wait_until(Duration::from_secs(10), || client.connection_ready()).await;

    let mut host = make_host(client.clone(), cache.path());
    assert!(host.is_layer1_active());
    assert_eq!(host.daemon_screen.sub_view(), DaemonSubView::List);
    let (list_view, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(
        list_view.contains("Ride · Daemon Manager") && list_view.contains("● Ready"),
        "expected connected Local Daemon on Page 1:\n{list_view}"
    );

    // Add a remote daemon on Page 1, return to List via Esc, and remove it via 'd'.
    host.handle_input(HostInput::Key(char_key('a')), area).await;
    for ch in "https://saved.example:17433".chars() {
        host.handle_input(HostInput::Key(char_key(ch)), area).await;
    }
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert_eq!(host.daemon_screen.sub_view(), DaemonSubView::Detail);
    assert!(
        !ride_kernel::list_daemons(home.path()).is_empty(),
        "expected added daemon persisted in gui-daemons"
    );
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    assert_eq!(host.daemon_screen.sub_view(), DaemonSubView::List);
    let (with_saved, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(with_saved.contains("saved.example:17433"), "{with_saved}");
    // Select saved daemon (row 1) and remove with 'd', keeping Local Daemon at row 0.
    host.handle_input(HostInput::Key(key(KeyCode::Down)), area)
        .await;
    host.handle_input(HostInput::Key(char_key('d')), area).await;
    assert!(ride_kernel::list_daemons(home.path()).is_empty());
    host.handle_input(HostInput::Key(key(KeyCode::Up)), area)
        .await;

    // 3. Enter on Local Daemon opens Page 2 (Daemon Detail); Esc returns to Page 1.
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert_eq!(host.daemon_screen.sub_view(), DaemonSubView::Detail);
    let (detail_view, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(
        detail_view.contains("Enter Workspace") && detail_view.contains("Installed Bundles"),
        "expected Daemon Detail page:\n{detail_view}"
    );
    assert!(
        detail_view.contains("Esc list · c/Enter workspace · Space toggle"),
        "expected Daemon Detail footer:\n{detail_view}"
    );
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    assert_eq!(host.daemon_screen.sub_view(), DaemonSubView::List);

    // Re-enter Detail and press Enter on CTA -> enters Layer 2 EmptyWorkspaceScreen (0 TUI views).
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert!(!host.is_layer1_active());
    let (empty_screen, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(
        empty_screen.contains("No TUI modules are enabled in this workspace"),
        "expected EmptyWorkspaceScreen with 0 TUI modules:\n{empty_screen}"
    );
    let empty_footer = empty_screen.lines().last().unwrap_or_default();
    assert!(
        empty_footer.contains("Enter / Esc / Ctrl+D Back to Daemon Detail · q Quit"),
        "expected EmptyWorkspaceScreen footer on bottom row, got:\n{empty_footer}"
    );
    assert!(
        !empty_screen.contains("c/Enter workspace")
            && !empty_screen.contains("t auth")
            && !empty_screen.contains("i install"),
        "DaemonScreen footer leaked into EmptyWorkspaceScreen:\n{empty_screen}"
    );

    // Esc on EmptyWorkspaceScreen returns to Layer 1 Daemon Detail; 'c' re-enters Workspace.
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    assert!(host.is_layer1_active());
    assert_eq!(host.daemon_screen.sub_view(), DaemonSubView::Detail);
    host.handle_input(HostInput::Key(char_key('c')), area).await;
    assert!(!host.is_layer1_active());
    let (empty_returned, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(
        !empty_returned.contains("c/Enter workspace") && !empty_returned.contains("t auth"),
        "DaemonScreen footer lingered after returning to EmptyWorkspaceScreen:\n{empty_returned}"
    );

    // 4. Install real zipped TUI bundle on daemon and sync -> default Page A mounts.
    let zip_bytes = build_bundle_zip(&wasm_bytes);
    let report = client.bundles_install(zip_bytes, &[]).await.unwrap();
    assert!(report.enabled, "bundle should be enabled: {report:?}");
    client.sync_bundles().await.unwrap();

    wait_until(Duration::from_secs(5), || {
        !client.current_tui_modules().is_empty()
    })
    .await;
    let (page_a, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(
        page_a.contains("ROUTE=/page-a"),
        "expected default /page-a:\n{page_a}"
    );
    assert!(page_a.contains("count=0"));

    // Increment Keep-Alive state on /page-a.
    host.handle_input(HostInput::Key(char_key('+')), area).await;
    let (page_a_inc, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(
        page_a_inc.contains("count=1"),
        "expected count=1:\n{page_a_inc}"
    );

    // 5. Ctrl+D toggles to Layer 1 Daemon Detail (showing installed bundle + TUI count) and back.
    host.handle_input(HostInput::Key(ctrl('d')), area).await;
    assert!(host.is_layer1_active());
    assert_eq!(host.daemon_screen.sub_view(), DaemonSubView::Detail);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut layer1_view = String::new();
    while std::time::Instant::now() < deadline {
        let (frame, _) = render_frame_text(&mut host, 100, 26).await;
        layer1_view = frame;
        if layer1_view.contains("test-bundle") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(layer1_view.contains("Enter Workspace"), "{layer1_view}");
    assert!(layer1_view.contains("test-bundle"), "{layer1_view}");
    assert!(layer1_view.contains("2 mods · 2 TUI"), "{layer1_view}");

    host.handle_input(HostInput::Key(ctrl('d')), area).await;
    assert!(!host.is_layer1_active());
    let (returned, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(
        returned.contains("ROUTE=/page-a") && returned.contains("count=1"),
        "Keep-Alive state must survive Ctrl+D round-trip:\n{returned}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pure_router_keep_alive_modal_palette_topic_sync_and_split_layout() {
    let wasm_path = fixture_wasm_path();
    let (_server, client, _home) = boot_isolated_daemon().await;
    wait_until(Duration::from_secs(10), || client.connection_ready()).await;
    let _ = client.sync_bundles().await;

    let cache = TempDir::new().unwrap();
    let mut host = make_host(client, cache.path());
    host.sync_from_client();
    host.enter_workspace();
    let area = Rect::new(0, 0, 100, 24);

    let alpha = synced_module(
        "test-bundle",
        "alpha",
        &wasm_path,
        vec![
            ("/page-a", "Page A", ModuleTuiPresentation::Page, true),
            ("/page-b", "Page B", ModuleTuiPresentation::Page, false),
            ("/modal", "Modal Box", ModuleTuiPresentation::Modal, false),
        ],
        vec![
            (
                "open-b",
                "Alpha: Open Page B",
                "/page-b",
                ModuleTuiPresentation::Page,
            ),
            (
                "open-m",
                "Alpha: Open Modal",
                "/modal",
                ModuleTuiPresentation::Modal,
            ),
        ],
        vec!["shared.*"],
        vec!["topic:read:shared.*", "topic:write:shared.*"],
    );
    let beta = synced_module(
        "test-bundle",
        "beta",
        &wasm_path,
        vec![(
            "/listener",
            "Beta Listener",
            ModuleTuiPresentation::Page,
            false,
        )],
        vec![],
        vec!["shared.*"],
        vec!["topic:read:shared.*"],
    );
    host.sync_tui_modules(vec![alpha, beta]);

    // 1. Default route /page-a: increment counter and publish topic update.
    let (s0, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(s0.contains("ROUTE=/page-a"));
    host.handle_input(HostInput::Key(char_key('t')), area).await;
    let (s1, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(
        s1.contains("count=1") && s1.contains("topic=\"v1\""),
        "s1:\n{s1}"
    );

    // 2. Ctrl+K Command Palette aggregates commands & navigates to /page-b.
    host.handle_input(HostInput::Key(ctrl('k')), area).await;
    assert!(host.palette.is_open());
    let (pal_view, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(pal_view.contains("Command Palette (Ctrl+K)"));
    assert!(pal_view.contains("Alpha: Open Page B"));

    for ch in "Open Page B".chars() {
        host.handle_input(HostInput::Key(char_key(ch)), area).await;
    }
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert!(!host.palette.is_open());

    let (page_b, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(
        page_b.contains("ROUTE=/page-b"),
        "expected navigation to /page-b:\n{page_b}"
    );

    // 3. Switch to Beta Listener (Alt+2) and verify cross-module TopicChanged sync!
    host.handle_input(HostInput::Key(alt('2')), area).await;
    let (beta_view, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(
        beta_view.contains("ROUTE=/listener") && beta_view.contains("topic=\"v1\""),
        "expected beta module to receive topic value:\n{beta_view}"
    );

    // 4. Switch back to /page-a (Alt+1) -> Keep-Alive state preserved.
    host.handle_input(HostInput::Key(alt('1')), area).await;
    let (back_a, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(
        back_a.contains("ROUTE=/page-a") && back_a.contains("count=1"),
        "expected Keep-Alive count=1 on /page-a:\n{back_a}"
    );

    // 5. Modal Route open/clear/render/Esc pop.
    host.handle_input(HostInput::Key(char_key('m')), area).await;
    assert_eq!(host.router.modal_stack.len(), 1);
    let (modal_view, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(
        modal_view.contains("Modal Box"),
        "expected modal border:\n{modal_view}"
    );
    assert!(
        modal_view.contains("MODAL params={\"from\":\"page\"}"),
        "modal body:\n{modal_view}"
    );

    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    assert!(host.router.modal_stack.is_empty());

    // 6. Split Route layout: clean left/right Rects, Tab focus toggle, viewport-relative mouse.
    let left_id = RouteId {
        bundle: "test-bundle".to_string(),
        module: "alpha".to_string(),
        path: "/page-a".to_string(),
    };
    let right_id = RouteId {
        bundle: "test-bundle".to_string(),
        module: "beta".to_string(),
        path: "/listener".to_string(),
    };
    host.router.open_split(left_id, right_id, 50).unwrap();
    let (split_view, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(
        split_view.contains("ROUTE=/page-a"),
        "left pane:\n{split_view}"
    );
    assert!(
        split_view.contains("ROUTE=/listener"),
        "right pane:\n{split_view}"
    );
    assert!(
        split_view.contains("SPLIT"),
        "top bar split badge:\n{split_view}"
    );

    // Mouse click inside right pane (x=60, y=5 -> viewport-relative x = 60 - 51 = 9, y = 5 - 1 = 4).
    host.handle_input(HostInput::Mouse(click(60, 5)), area)
        .await;
    let (after_click, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(
        after_click.contains("mouse=down:left:9,4"),
        "expected viewport-relative mouse coordinates on right pane:\n{after_click}"
    );

    // Tab toggles focus back to left pane.
    host.handle_input(HostInput::Key(key(KeyCode::Tab)), area)
        .await;
    assert!(!host.router.split.as_ref().unwrap().focus_right);
}
