//! Headless `TestBackend` end-to-end tests for TUI bundle hot-swap & live reload.

mod common;

use std::time::Duration;

use crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ride_tui::HostInput;
use ride_tui::shell::RouteId;
use tempfile::TempDir;

use common::{
    boot_isolated_daemon, char_key, ctrl, fixture_wasm_path, key, make_host,
    oci_tar::{oci_tar_bytes, tui_layer},
    render_frame_text, render_wide_text, wait_until,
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

fn build_hot_tui_tar(
    version: &str,
    wasm_bytes: &[u8],
    page_a_label: &str,
    cmd_label: &str,
    include_beta: bool,
) -> Vec<u8> {
    let mut modules = vec![serde_json::json!({
        "name": "alpha",
        "version": version,
        "target": "kernel",
        "phase": "extension",
        "tui": {
            "wasm": "test_tui_guest.wasm",
            "capabilities": ["topic:read:shared.*", "topic:write:shared.*"],
            "shared_context_topics": ["shared.*"],
            "routes": [
                { "path": "/page-a", "label": page_a_label, "is_default": true, "order": 1 },
                { "path": "/page-b", "label": "Page B", "order": 2 },
                { "path": "/modal", "label": "Modal Box", "presentation": "modal", "order": 3 }
            ],
            "commands": [
                { "id": "open-b", "label": cmd_label, "route_path": "/page-b" },
                { "id": "open-m", "label": "Alpha: Open Modal", "route_path": "/modal", "presentation": "modal" }
            ]
        }
    })];
    if include_beta {
        modules.push(serde_json::json!({
            "name": "beta",
            "version": version,
            "target": "kernel",
            "phase": "extension",
            "tui": {
                "wasm": "test_tui_guest.wasm",
                "capabilities": ["topic:read:shared.*"],
                "shared_context_topics": ["shared.*"],
                "routes": [
                    { "path": "/listener", "label": "Beta Listener", "order": 4 }
                ]
            }
        }));
    }
    let manifest = serde_json::json!({
        "name": "test-bundle",
        "version": version,
        "protocol": "0.1.0",
        "modules": modules,
    })
    .to_string();

    let mut layer = tui_layer("test_tui_guest.wasm", wasm_bytes, "kernel", "alpha");
    if include_beta {
        layer.modules = "alpha,beta".to_string();
    }
    oci_tar_bytes(&manifest, &[layer])
}

async fn install_and_wait_label(
    client: &ride_client::Client,
    host: &mut ride_tui::TuiAppHost,
    archive: Vec<u8>,
    expected_label: &str,
) {
    client
        .bundles_install(archive, &Default::default())
        .await
        .unwrap();
    wait_until(Duration::from_secs(30), || {
        host.sync_from_client();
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

    let (_server, client, _home) = boot_isolated_daemon().await;
    wait_until(Duration::from_secs(30), || client.connection_ready()).await;

    let cache = TempDir::new().unwrap();
    let mut host = make_host(client.clone(), cache.path());
    let archive_v1 = build_hot_tui_tar("0.1.0", &wasm_v1, "Page A", "Alpha: Open Page B", true);
    client
        .bundles_install(archive_v1.clone(), &Default::default())
        .await
        .unwrap();
    wait_until(Duration::from_secs(30), || {
        !client.current_tui_modules().is_empty()
    })
    .await;

    host.sync_from_client();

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

    // 1. Metadata-only update (same wasm_v1 bytes, updated route label & command) preserves Keep-Alive state!
    let archive_meta = build_hot_tui_tar(
        "0.1.1",
        &wasm_v1,
        "Page A Meta",
        "Alpha: Renamed Page B",
        true,
    );
    install_and_wait_label(&client, &mut host, archive_meta, "Page A Meta").await;
    let (meta_screen, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(
        meta_screen.contains("Page A Meta")
            && meta_screen.contains("count=1")
            && meta_screen.contains("topic=\"v1\""),
        "metadata-only update should preserve state and update label:\n{meta_screen}"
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
    let archive_v2 = build_hot_tui_tar("0.2.0", &wasm_v2, "Page A v2", "Alpha: Open Page B", true);
    install_and_wait_label(&client, &mut host, archive_v2, "Page A v2").await;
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

    install_and_wait_label(&client, &mut host, archive_v1.clone(), "Page A").await;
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

    // 4. Split view: open split with beta::/listener, then upgrade removing beta -> split exits cleanly!
    let left_route = RouteId {
        bundle: "test-bundle".to_string(),
        module: "alpha".to_string(),
        path: "/page-a".to_string(),
    };
    let beta_route = RouteId {
        bundle: "test-bundle".to_string(),
        module: "beta".to_string(),
        path: "/listener".to_string(),
    };
    host.router.open_split(left_route, beta_route, 50).unwrap();
    let (split_screen, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(
        split_screen.contains("ROUTE=/page-a") && split_screen.contains("ROUTE=/listener"),
        "{split_screen}"
    );
    let archive_no_beta =
        build_hot_tui_tar("0.3.0", &wasm_v2, "Page A NoBeta", "Alpha: Open B", false);
    install_and_wait_label(&client, &mut host, archive_no_beta, "Page A NoBeta").await;
    let (after_split_drop, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(host.router.split.is_none());
    assert!(
        after_split_drop.contains("ROUTE=/page-a"),
        "{after_split_drop}"
    );

    // 5. Failed install during active session must not break active view.
    assert!(
        client
            .bundles_install(b"corrupt-archive".to_vec(), &Default::default())
            .await
            .is_err()
    );
    let (still_ok, _) = render_frame_text(&mut host, 100, 26).await;
    assert!(still_ok.contains("ROUTE=/page-a"));

    // 6. Disable bundle -> EmptyWorkspaceScreen; re-enable -> auto-mounts /page-a!
    client
        .bundles_set_enabled("test-bundle", false, &Default::default())
        .await
        .unwrap();
    wait_until(Duration::from_secs(30), || {
        host.sync_from_client();
        host.router.routes.is_empty()
    })
    .await;
    let (empty_screen, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(host.router.active_page.is_none(), "{empty_screen}");

    client
        .bundles_set_enabled("test-bundle", true, &Default::default())
        .await
        .unwrap();
    wait_until(Duration::from_secs(30), || {
        host.sync_from_client();
        !host.router.routes.is_empty()
    })
    .await;
    let (restored, _) = render_wide_text(&mut host, 100, 26).await;
    assert!(restored.contains("ROUTE=/page-a"), "{restored}");
}
