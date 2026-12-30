//! Headless `TestBackend` integration tests for:
//! 1. Two-tier state machine & two-step Layer 1 boot flow:
//!    Central List -> Enter -> Central Detail -> Enter/c -> Layer 2 Workspace / EmptyWorkspaceScreen,
//!    plus Esc back to List, Ctrl+D round-trip, add/remove remote central, and footer isolation.
//! 2. Pure Router flows (Keep-Alive, Modal Stack, Tab switching, Topic sync, Split layout)

mod common;

use std::time::Duration;

use crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ride_kernel::{KernelConfig, KernelRuntime, RidePaths};
use ride_ratatui::HostInput;
use ride_ratatui::runtime::create_tui_extension;
use ride_ratatui::screens::CentralSubView;
use tempfile::TempDir;

use common::{
    TestModuleSpec, alt, boot_isolated_central, build_module_tars, build_tui_package_tar, char_key,
    click, ctrl, fixture_wasm_path, install_and_sync_routes, key, make_host, modal_route,
    page_route, render_frame_text, render_wide_text, route_id, wait_until,
};

async fn assert_disconnected_central_list(area: Rect) {
    let disconnected_home = TempDir::new().unwrap();
    let (reg, ext) = create_tui_extension();
    let disconnected_peer = KernelRuntime::start(
        KernelConfig::peer("http://127.0.0.1:1")
            .with_paths(RidePaths::new(disconnected_home.path()))
            .with_extensions(vec![ext]),
    )
    .await
    .unwrap();
    let mut disconnected_host = make_host(disconnected_peer, reg);
    assert!(disconnected_host.is_layer1_active());
    assert_eq!(
        disconnected_host.central_screen.sub_view(),
        CentralSubView::List
    );
    let (screen_disconn, _) =
        render_wide_text(&mut disconnected_host, area.width, area.height).await;
    assert!(
        screen_disconn.contains("Ride") && screen_disconn.contains("本机 Central"),
        "expected Layer 1 Central List when disconnected:\n{screen_disconn}"
    );
    assert!(
        screen_disconn.contains("↑↓ 选择") && screen_disconn.contains("↵ 详情"),
        "expected Central List keybar:\n{screen_disconn}"
    );
    assert!(
        !screen_disconn.contains("i 安装") && !screen_disconn.contains("u 升级"),
        "Detail footer leaked onto Central List:\n{screen_disconn}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_tier_state_machine_and_ctrl_d_roundtrip_with_real_central() {
    let wasm_path = fixture_wasm_path();
    let wasm_bytes = std::fs::read(&wasm_path).unwrap();
    let area = Rect::new(0, 0, 100, 26);

    // 1. Disconnected peer starts in Layer 1 Page 1 (Central Manager List).
    assert_disconnected_central_list(area).await;

    // 2. Connected central with 0 TUI modules STILL boots into Layer 1 Central List (no auto-skip).
    let (_server, peer, registry, home) = boot_isolated_central().await;
    wait_until(Duration::from_secs(10), || peer.connection_ready()).await;

    let mut host = make_host(peer.clone(), registry);
    assert!(host.is_layer1_active());
    assert_eq!(host.central_screen.sub_view(), CentralSubView::List);
    let (list_view, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(
        list_view.contains("Ride") && list_view.contains("● 已连接"),
        "expected connected Local Central on Page 1:\n{list_view}"
    );

    // Add a remote central on Page 1, return to List via Esc, and remove it via 'x'.
    host.handle_input(HostInput::Key(char_key('a')), area).await;
    for ch in "https://saved.example:17433".chars() {
        host.handle_input(HostInput::Key(char_key(ch)), area).await;
    }
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert_eq!(host.central_screen.sub_view(), CentralSubView::Detail);
    assert!(
        !ride_kernel::list_centrals(home.path()).is_empty(),
        "expected added central persisted in centrals.json"
    );
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    assert_eq!(host.central_screen.sub_view(), CentralSubView::List);
    let (with_saved, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(with_saved.contains("saved.example:17433"), "{with_saved}");
    // Select saved central (row 1) and remove with 'x', keeping Local Central at row 0.
    host.handle_input(HostInput::Key(key(KeyCode::Down)), area)
        .await;
    host.handle_input(HostInput::Key(char_key('x')), area).await;
    assert!(ride_kernel::list_centrals(home.path()).is_empty());
    host.handle_input(HostInput::Key(key(KeyCode::Up)), area)
        .await;

    // 3. Enter on Local Central opens Page 2 (Central Detail); Esc returns to Page 1.
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert_eq!(host.central_screen.sub_view(), CentralSubView::Detail);
    let (detail_view, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(
        detail_view.contains("进入工作区") && detail_view.contains("模块 (0)"),
        "expected Central Detail page:\n{detail_view}"
    );
    assert!(
        detail_view.contains("↵ 进入工作区") && detail_view.contains("Esc 返回"),
        "expected Central Detail keybar:\n{detail_view}"
    );
    assert!(
        detail_view.contains("进入工作区（无可用路由）") && !detail_view.contains("连接节点"),
        "expected disabled CTA without reconnect fallback:\n{detail_view}"
    );
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    assert_eq!(host.central_screen.sub_view(), CentralSubView::List);

    // Re-enter Detail; with 0 TUI views Enter and 'c' stay on Detail without reconnect fallback.
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert_eq!(host.central_screen.sub_view(), CentralSubView::Detail);
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert!(host.is_layer1_active());
    host.handle_input(HostInput::Key(char_key('c')), area).await;
    assert!(host.is_layer1_active());
    assert_eq!(host.central_screen.sub_view(), CentralSubView::Detail);
    let (after_c, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(
        after_c.contains("进入工作区（无可用路由）")
            && !after_c.contains("连接节点")
            && !after_c.contains("正在连接"),
        "expected Detail view to stay idle without reconnect modal:\n{after_c}"
    );

    // 4. Install real OCI-tarred TUI packages on central and sync -> default Page A mounts.
    for archive_bytes in build_module_tars(&wasm_bytes) {
        let report = peer.modules_install(archive_bytes, &[]).await.unwrap();
        assert!(report.enabled, "module should be enabled: {report:?}");
    }
    peer.sync_modules().await.unwrap();

    wait_until(Duration::from_secs(5), || {
        host.sync_from_peer();
        peer.current_modules().len() >= 2 && host.router.has_modules()
    })
    .await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert!(!host.is_layer1_active());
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

    // 5. Ctrl+D toggles to Layer 1 Central Detail (showing installed module + TUI count) and back.
    host.handle_input(HostInput::Key(ctrl('d')), area).await;
    assert!(host.is_layer1_active());
    assert_eq!(host.central_screen.sub_view(), CentralSubView::Detail);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut layer1_view = String::new();
    while std::time::Instant::now() < deadline {
        host.sync_from_peer();
        let (frame, _) = render_wide_text(&mut host, 100, 26).await;
        layer1_view = frame;
        if layer1_view.contains("local/test-alpha") && layer1_view.contains("2 个 TUI 视图") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(layer1_view.contains("进入工作区"), "{layer1_view}");
    assert!(layer1_view.contains("local/test-alpha"), "{layer1_view}");
    assert!(layer1_view.contains("2 个 TUI 视图"), "{layer1_view}");
    assert!(
        layer1_view.contains("已启用") && !layer1_view.contains("›"),
        "{layer1_view}"
    );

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
    let wasm_bytes = std::fs::read(&wasm_path).unwrap();
    let (_server, peer, registry, _home) = boot_isolated_central().await;
    wait_until(Duration::from_secs(10), || peer.connection_ready()).await;

    let mut host = make_host(peer.clone(), registry);
    let area = Rect::new(0, 0, 100, 24);

    let archives = build_module_tars(&wasm_bytes);
    install_and_sync_routes(&peer, &mut host, archives).await;
    host.enter_workspace();

    // 1. Default route /page-a: increment counter and publish topic update.
    // `kernel/state/write/shared.status` defaults to runtime `approve`, so the
    // first write opens the live runtime approval modal; pressing `2` grants it
    // permanently and unblocks the write.
    let (s0, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(s0.contains("ROUTE=/page-a"));
    host.handle_input(HostInput::Key(char_key('t')), area).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut modal_view = String::new();
    while std::time::Instant::now() < deadline {
        let (frame, _) = render_wide_text(&mut host, 100, 24).await;
        modal_view = frame;
        if modal_view.contains("权限审批")
            && modal_view.contains("kernel/state/write/shared.status")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        modal_view.contains("权限审批")
            && modal_view.contains("kernel/state/write/shared.status")
            && modal_view.contains("[5] 权限设置"),
        "expected runtime approval modal with settings shortcut:\n{modal_view}"
    );
    host.handle_input(HostInput::Key(char_key('2')), area).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut s1 = String::new();
    while std::time::Instant::now() < deadline {
        let (frame, _) = render_frame_text(&mut host, 100, 24).await;
        s1 = frame;
        if s1.contains("count=1") && s1.contains("topic=\"v1\"") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        s1.contains("count=1") && s1.contains("topic=\"v1\""),
        "s1:\n{s1}"
    );

    // 2. Switch to /page-b via Alt+2 (L0 tab shortcut).
    host.handle_input(HostInput::Key(alt('2')), area).await;
    let (page_b, _) = render_frame_text(&mut host, 100, 24).await;
    assert!(
        page_b.contains("ROUTE=/page-b"),
        "expected navigation to /page-b:\n{page_b}"
    );

    // 3. Switch to Beta Listener (Alt+3) and verify cross-module TopicChanged sync!
    host.handle_input(HostInput::Key(alt('3')), area).await;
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
    assert_eq!(host.router.active_modals().len(), 1);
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
    assert!(host.router.active_modals().is_empty());

    // 6. Split Route layout: clean left/right Rects, Tab focus toggle, viewport-relative mouse.
    let left_id = route_id("local/test-alpha", "/page-a");
    let right_id = route_id("local/test-beta", "/listener");
    host.router.open_split(left_id, right_id, 50).unwrap();
    let (split_view, _) = render_wide_text(&mut host, 100, 24).await;
    assert!(
        split_view.contains("ROUTE=/page-a"),
        "left pane:\n{split_view}"
    );
    assert!(
        split_view.contains("ROUTE=/listener"),
        "right pane:\n{split_view}"
    );
    assert!(
        split_view.contains("[分屏]"),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hide_chrome_modal_esc_priority_clipboard_image_and_host_actions() {
    let wasm_path = fixture_wasm_path();
    let wasm_bytes = std::fs::read(&wasm_path).unwrap();
    let (_server, peer, registry, _home) = boot_isolated_central().await;
    wait_until(Duration::from_secs(10), || peer.connection_ready()).await;

    let clip = std::sync::Arc::new(ride_ratatui::MemoryClipboard::new(None));
    clip.set_image(Some(vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
    let mut host = ride_ratatui::TuiAppHost::new(
        peer.clone(),
        registry,
        clip,
        ride_ratatui::SandboxLimits::default(),
    )
    .unwrap();
    let area = Rect::new(0, 0, 80, 20);

    let mut full_route = page_route("/full", "FullView", 1, true);
    full_route.hide_chrome = true;
    let archive = build_tui_package_tar(
        "local/chrome-mod",
        "0.1.0",
        &wasm_bytes,
        &TestModuleSpec {
            name: "mod",
            routes: vec![
                full_route,
                page_route("/norm", "NormalView", 2, false),
                modal_route("/modal", "Modal Box", 3),
            ],
            uses: vec!["kernel/clipboard/read", "kernel/clipboard/write"],
        },
    );
    install_and_sync_routes(&peer, &mut host, vec![archive]).await;
    peer.set_permission_grant(
        "local/chrome-mod",
        "kernel/clipboard/read",
        ride_kernel::PermissionDecision::Allow,
    )
    .await
    .unwrap();
    host.enter_workspace();

    // 1. Even with hide_chrome: true, row 0 ALWAYS preserves the host tab strip; guest starts on row 1.
    let (full_view, _) = render_wide_text(&mut host, 80, 20).await;
    let mut lines = full_view.lines();
    let row0 = lines.next().unwrap_or("");
    let row1 = lines.next().unwrap_or("");
    assert!(
        row0.contains("控制台") && row0.contains("FullView"),
        "host tab strip must stay visible on row 0 even when hide_chrome is true:\n{full_view}"
    );
    assert!(
        row1.starts_with("ROUTE=/full"),
        "expected guest content on row 1 below host tab strip:\n{full_view}"
    );
    assert!(
        !full_view.contains("Ctrl+Tab 切换"),
        "bottom status bar must be gone:\n{full_view}"
    );

    // 2. clipboard_read_image works from WASM guest.
    host.handle_input(HostInput::Key(char_key('C')), area).await;
    let (after_clip, _) = render_wide_text(&mut host, 80, 20).await;
    assert!(after_clip.contains("text=[img=8]"), "{after_clip}");

    // 3. Modal Esc forwards to modal first: 'i' enables editing inside modal,
    //    first Esc cancels editing (returns Ok(true) -> modal stays open!),
    //    second Esc returns Ok(false) -> host closes modal!
    host.handle_input(HostInput::Key(char_key('m')), area).await;
    assert_eq!(host.router.active_modals().len(), 1);
    host.handle_input(HostInput::Key(char_key('i')), area).await;
    let _ = render_wide_text(&mut host, 80, 20).await;
    assert!(host.router.active_capturing_text_input());

    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    let _ = render_wide_text(&mut host, 80, 20).await;
    assert_eq!(
        host.router.active_modals().len(),
        1,
        "modal consumed Esc to exit editing so host must keep modal open"
    );
    assert!(!host.router.active_capturing_text_input());

    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    assert!(
        host.router.active_modals().is_empty(),
        "unhandled Esc (Ok(false)) must close modal"
    );

    // 4. Split mode re-enables chrome even when active page had hide_chrome: true.
    let left_id = route_id("local/chrome-mod", "/full");
    let right_id = route_id("local/chrome-mod", "/norm");
    host.router.open_split(left_id, right_id, 50).unwrap();
    let (split_view, _) = render_wide_text(&mut host, 80, 20).await;
    assert!(split_view.contains("[分屏]"), "{split_view}");
    host.router.close_split();

    // 5. HostAction::OpenManager ('M') opens Layer 1 Central Manager; HostAction::Quit ('Q') requests quit.
    host.handle_input(HostInput::Key(char_key('M')), area).await;
    assert!(host.is_layer1_active());
    host.enter_workspace();
    let should_quit = host.handle_input(HostInput::Key(char_key('Q')), area).await;
    assert!(should_quit, "HostAction::Quit must signal host exit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_background_enables_workspace_entry_from_detail_view() {
    let wasm_path = fixture_wasm_path();
    let wasm_bytes = std::fs::read(&wasm_path).unwrap();
    let (_server, peer, registry, _home) = boot_isolated_central().await;
    wait_until(Duration::from_secs(10), || peer.connection_ready()).await;

    let mut host = make_host(peer.clone(), registry);
    let area = Rect::new(0, 0, 100, 26);

    // Open Page 2 (Central Detail) before any TUI routes are installed.
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert_eq!(host.central_screen.sub_view(), CentralSubView::Detail);
    assert!(!host.central_screen.has_available_routes());
    let (before, _) = render_wide_text(&mut host, area.width, area.height).await;
    assert!(
        before.contains("进入工作区（无可用路由）"),
        "expected disabled CTA before route sync:\n{before}"
    );

    // Install and sync routes in the background, waking the host exclusively via
    // `wait_background()` + `prepare_frame()` (matching `run_connect`).
    let archives = build_module_tars(&wasm_bytes);
    let peer_bg = peer.clone();
    let installer = tokio::spawn(async move {
        for archive_bytes in archives {
            let report = peer_bg.modules_install(archive_bytes, &[]).await.unwrap();
            assert!(report.enabled, "module should be enabled: {report:?}");
        }
        peer_bg.sync_modules().await.unwrap();
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        if host.central_screen.has_available_routes() {
            break;
        }
        let _ = tokio::time::timeout(Duration::from_millis(100), host.wait_background()).await;
        host.prepare_frame(area).await;
    }
    installer.await.unwrap();

    assert!(
        host.central_screen.has_available_routes(),
        "wait_background must synchronize routes and enable workspace entry"
    );
    let (after, _) = render_wide_text(&mut host, area.width, area.height).await;
    assert!(
        after.contains("进入工作区 →") && !after.contains("无可用路由"),
        "expected enabled CTA after wait_background sync:\n{after}"
    );

    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert!(!host.is_layer1_active());
    let (workspace, _) = render_frame_text(&mut host, area.width, area.height).await;
    assert!(
        workspace.contains("ROUTE=/page-a"),
        "expected Enter to open default /page-a:\n{workspace}"
    );
}
