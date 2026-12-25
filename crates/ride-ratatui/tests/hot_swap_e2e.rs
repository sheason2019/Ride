//! Headless `TestBackend` end-to-end tests for TUI module hot-swap & live reload.

mod common;

use std::time::Duration;

use crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ride_ratatui::HostInput;
use ride_ratatui::types::{CommandSpec, Presentation};

use common::{
    TestModuleSpec, boot_isolated_central, build_tui_package_tar, char_key, ctrl,
    fixture_wasm_path, key, make_host, modal_route, page_route, render_frame_text,
    render_wide_text, route_id, wait_until,
};

fn with_wasm_custom_section(wasm: &[u8], tag: &[u8]) -> Vec<u8> {
    let mut out = wasm.to_vec();
    let name = b"ride.test.tag";
    let mut payload = Vec::with_capacity(1 + name.len() + tag.len());
    payload.push(name.len() as u8);
    payload.extend_from_slice(name);
    payload.extend_from_slice(tag);

    out.push(0x00);
    let mut len = payload.len();
    loop {
        let mut byte = (len & 0x7f) as u8;
        len >>= 7;
        if len != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
    out.extend_from_slice(&payload);
    out
}

fn build_alpha_tar(
    version: &str,
    wasm_bytes: &[u8],
    page_a_label: &str,
    cmd_label: &str,
) -> Vec<u8> {
    build_tui_package_tar(
        "local/test-alpha",
        version,
        wasm_bytes,
        &TestModuleSpec {
            name: "alpha",
            routes: vec![
                page_route("/page-a", page_a_label, 1, true),
                page_route("/page-b", "Page B", 2, false),
                modal_route("/modal", "Modal Box", 3),
            ],
            commands: vec![
                CommandSpec {
                    id: "open-b".into(),
                    label: cmd_label.into(),
                    route_path: "/page-b".into(),
                    presentation: Presentation::Page,
                },
                CommandSpec {
                    id: "open-m".into(),
                    label: "Alpha: Open Modal".into(),
                    route_path: "/modal".into(),
                    presentation: Presentation::Modal,
                },
            ],
            uses: vec!["kernel/state/write/shared.status"],
        },
    )
}

fn build_beta_tar(version: &str, wasm_bytes: &[u8]) -> Vec<u8> {
    build_tui_package_tar(
        "local/test-beta",
        version,
        wasm_bytes,
        &TestModuleSpec {
            name: "beta",
            routes: vec![page_route("/listener", "Beta Listener", 4, false)],
            commands: vec![],
            uses: vec![],
        },
    )
}

async fn install_and_wait_label(
    peer: &ride_kernel::KernelRuntime,
    host: &mut ride_ratatui::TuiAppHost,
    archive: Vec<u8>,
    expected_label: &str,
) {
    let report = peer.modules_install(archive, &[]).await.unwrap();
    if !report.pending.is_empty() {
        peer.modules_set_enabled(&report.id, true, &report.pending)
            .await
            .unwrap();
    }
    wait_until(Duration::from_secs(30), || {
        host.sync_from_peer();
        host.router.routes.iter().any(|r| r.label == expected_label)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tui_hot_swap_metadata_modal_split_topics_and_input_protection() {
    let base_wasm = std::fs::read(fixture_wasm_path()).unwrap();
    let wasm_v1 = with_wasm_custom_section(&base_wasm, b"v1");
    let wasm_v2 = with_wasm_custom_section(&base_wasm, b"v2");
    let area = Rect::new(0, 0, 100, 26);

    let (_server, peer, registry, _home) = boot_isolated_central().await;
    wait_until(Duration::from_secs(30), || peer.connection_ready()).await;

    let mut host = make_host(peer.clone(), registry);
    let archive_v1 = build_alpha_tar("0.1.0", &wasm_v1, "Page A", "Alpha: Open Page B");
    let beta_v1 = build_beta_tar("0.1.0", &wasm_v1);
    let report_alpha = peer.modules_install(archive_v1.clone(), &[]).await.unwrap();
    if !report_alpha.pending.is_empty() {
        peer.modules_set_enabled(&report_alpha.id, true, &report_alpha.pending)
            .await
            .unwrap();
    }
    let report_beta = peer.modules_install(beta_v1, &[]).await.unwrap();
    if !report_beta.pending.is_empty() {
        peer.modules_set_enabled(&report_beta.id, true, &report_beta.pending)
            .await
            .unwrap();
    }
    wait_until(Duration::from_secs(30), || {
        host.sync_from_peer();
        peer.current_modules().len() >= 2 && host.router.has_modules()
    })
    .await;

    // Enter Layer 2 workspace via Layer 1 List -> Enter (Detail) -> Enter (Workspace).
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    assert!(!host.is_layer1_active());
    let (v1_screen, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(v1_screen.contains("ROUTE=/page-a"), "{v1_screen}");

    // Increment count & write shared.status = "v1" via 't'.
    host.handle_input(HostInput::Key(char_key('t')), area).await;
    let (after_t, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(
        after_t.contains("count=1") && after_t.contains("topic=\"v1\""),
        "{after_t}"
    );

    // 1. Metadata/assets update keeps shared topics alive and updates route label & command!
    let archive_meta = build_alpha_tar("0.1.1", &wasm_v1, "Page A Meta", "Alpha: Renamed Page B");
    install_and_wait_label(&peer, &mut host, archive_meta, "Page A Meta").await;
    let (meta_screen, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(
        meta_screen.contains("Page A Meta") && meta_screen.contains("topic=\"v1\""),
        "metadata update should update label and preserve topic state:\n{meta_screen}"
    );

    // Open CommandPalette and verify updated command appears, then close palette.
    host.handle_input(HostInput::Key(ctrl('k')), area).await;
    let (palette_screen, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(
        palette_screen.contains("Alpha: Renamed Page B"),
        "CommandPalette should reflect updated label:\n{palette_screen}"
    );
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;

    // 2. Open modal ('m') and upgrade WASM to v2 -> modal hot-remounts in place + shared topic survives!
    host.handle_input(HostInput::Key(char_key('m')), area).await;
    assert_eq!(host.router.modal_stack.len(), 1);
    let archive_v2 = build_alpha_tar("0.2.0", &wasm_v2, "Page A v2", "Alpha: Open Page B");
    install_and_wait_label(&peer, &mut host, archive_v2, "Page A v2").await;
    let (modal_v2, _) = render_wide_text(&mut host, 100, 26).await;
    assert_eq!(host.router.modal_stack.len(), 1);
    assert!(
        modal_v2.contains("MODAL") && modal_v2.contains("from"),
        "modal should hot-remount cleanly:\n{modal_v2}"
    );
    assert!(
        !host.is_layer1_active(),
        "hot-swap must keep user in Layer 2 workspace"
    );

    // 3. Input protection: enter text capture inside modal ('i'), then downgrade to v1 -> deferred until Esc!
    host.handle_input(HostInput::Key(char_key('i')), area).await;
    let _ = render_frame_text(&mut host, 100, 26).await;
    assert!(host.router.active_capturing_text_input());

    install_and_wait_label(&peer, &mut host, archive_v1.clone(), "Page A").await;
    let _ = render_frame_text(&mut host, 100, 26).await;
    assert!(
        host.router.has_deferred_upgrades() && host.router.active_capturing_text_input(),
        "active text capture should defer swap until Esc"
    );

    // Press Esc to exit capture -> deferred upgrade flushes and remounts cleanly.
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    let _ = render_frame_text(&mut host, 100, 26).await;
    assert!(!host.router.has_deferred_upgrades());

    // Close modal ('q'), verify freshly mounted /page-a still reads shared.status = "v1"!
    host.handle_input(HostInput::Key(char_key('q')), area).await;
    assert!(host.router.modal_stack.is_empty());
    let (after_remount, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(
        after_remount.contains("topic=\"v1\""),
        "shared topic must survive hot-swap:\n{after_remount}"
    );

    // 4. Split view: open split with beta::/listener, then remove beta -> split exits cleanly!
    let left_route = route_id("local/test-alpha", "/page-a");
    let beta_route = route_id("local/test-beta", "/listener");
    host.router.open_split(left_route, beta_route, 50).unwrap();
    let (split_screen, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(
        split_screen.contains("ROUTE=/page-a") && split_screen.contains("ROUTE=/listener"),
        "{split_screen}"
    );
    peer.modules_remove("local/test-beta", true).await.unwrap();
    let archive_no_beta = build_alpha_tar("0.3.0", &wasm_v2, "Page A NoBeta", "Alpha: Open B");
    install_and_wait_label(&peer, &mut host, archive_no_beta, "Page A NoBeta").await;
    let (after_split_drop, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(host.router.split.is_none());
    assert!(
        after_split_drop.contains("ROUTE=/page-a"),
        "{after_split_drop}"
    );

    // 5. Failed install during active session must not break active view.
    assert!(
        peer.modules_install(b"corrupt-archive".to_vec(), &[])
            .await
            .is_err()
    );
    let (still_ok, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(still_ok.contains("ROUTE=/page-a"));

    // 6. Disable module -> EmptyWorkspaceScreen; re-enable -> auto-mounts /page-a!
    peer.modules_set_enabled("local/test-alpha", false, &[])
        .await
        .unwrap();
    wait_until(Duration::from_secs(30), || {
        host.sync_from_peer();
        host.router.routes.is_empty()
    })
    .await;
    let (empty_screen, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(host.router.active_page.is_none(), "{empty_screen}");

    peer.modules_set_enabled("local/test-alpha", true, &[])
        .await
        .unwrap();
    wait_until(Duration::from_secs(30), || {
        host.sync_from_peer();
        !host.router.routes.is_empty()
    })
    .await;
    let (restored, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(restored.contains("ROUTE=/page-a"), "{restored}");
}
