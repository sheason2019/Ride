//! Real-Daemon + `ride-tui` + `TestBackend` end-to-end tests for all 4
//! `ride-std` WASM TUI modules (`/chat`, `/workspace`, `/models`, `/persona`).

mod common;

use std::io::{Cursor, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ride_client::Client;
use ride_kernel::host::{Daemon, DaemonConfig, RidePaths, serve_wasm_daemon};
use ride_tui::screens::kit::theme::SurfaceTheme;
use ride_tui::{HostInput, TuiAppHost};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use unicode_width::UnicodeWidthStr;

use common::{char_key, ctrl, key, make_host, render_buffer, render_wide_text, wait_until};

fn staged_bundle_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RIDE_BUNDLE_DIR") {
        return PathBuf::from(dir);
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    root.join("target/wasm32-wasip2/release")
}

fn assert_staged_ready(dir: &Path) {
    assert!(
        dir.join("bundle.json").is_file(),
        "missing staged bundle.json at {}; run `cargo build --release ... --target wasm32-wasip2 && node scripts/package-ride-std.mjs --stage-only`",
        dir.display()
    );
    for wasm in [
        "ride_std_chat_tui.wasm",
        "ride_std_workspace_tui.wasm",
        "ride_std_models_tui.wasm",
        "ride_std_persona_tui.wasm",
    ] {
        assert!(
            dir.join(wasm).is_file(),
            "missing staged {wasm} in {}",
            dir.display()
        );
    }
}

async fn start_mock_openai_sse() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 32768];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let has_tool_result = req.contains("\"role\":\"tool\"");

                let sse_body = if !has_tool_result {
                    let think = json!({"choices":[{"index":0,"delta":{"reasoning_content":"思考过程 🧠 check workspace"}}]});
                    let tool = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"now","arguments":"{}"}}]}}]});
                    let fin =
                        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]});
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                    let part1 = format!("data: {think}\n\n");
                    let part2 = format!("data: {tool}\n\ndata: {fin}\n\ndata: [DONE]\n\n");
                    let _ = sock.write_all(head.as_bytes()).await;
                    let chunk1 = format!("{:x}\r\n{part1}\r\n", part1.len());
                    let _ = sock.write_all(chunk1.as_bytes()).await;
                    // Hold stream in thinking state across multiple 50ms/100ms TUI ticks!
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let chunk2 = format!("{:x}\r\n{part2}\r\n0\r\n\r\n", part2.len());
                    let _ = sock.write_all(chunk2.as_bytes()).await;
                    return;
                } else {
                    let md1 = json!({"choices":[{"index":0,"delta":{"content":"你好 **Ride** 🚀\n\n- 中文与 "}}]});
                    let md2 = json!({"choices":[{"index":0,"delta":{"content":"English Markdown 正常渲染！"}}]});
                    let fin = json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
                    format!("data: {md1}\n\ndata: {md2}\n\ndata: {fin}\n\ndata: [DONE]\n\n")
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                    sse_body.len(),
                    sse_body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    addr
}

fn test_config(provider_addr: SocketAddr) -> Value {
    json!({
        "providers": {
            "stub": {
                "apiType": "openai_chat_complete",
                "base_url": format!("http://{provider_addr}"),
                "api_key": "stub-key",
                "authHeader": "x_api_key",
                "models": {
                    "stub-model": { "context_length": 128000, "effort": ["low", "high"] },
                    "second-model": { "context_length": 64000, "effort": ["medium"] }
                }
            }
        }
    })
}

async fn wait_for_screen_contains(
    host: &mut TuiAppHost,
    width: u16,
    height: u16,
    needle: &str,
    timeout: Duration,
) -> String {
    let deadline = Instant::now() + timeout;
    let started = Instant::now();
    let area = Rect::new(0, 0, width, height);
    loop {
        if !host.is_layer1_active() && host.router.has_modules() {
            let rects = host.shell_rects(area);
            let content_size = ride_tui_sdk::types::Size {
                width: rects.content.width.max(1),
                height: rects.content.height.max(1),
            };
            host.router
                .dispatch_focused_event(
                    &host.engine,
                    &host.services,
                    ride_tui_sdk::types::TuiEvent::Tick(started.elapsed().as_millis() as u64),
                    content_size,
                )
                .await;
        }
        let (screen, _) = render_wide_text(host, width, height).await;
        if screen.contains(needle) {
            return screen;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for `{needle}` in screen:\n{screen}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn send_chars(host: &mut TuiAppHost, text: &str, area: Rect) {
    for ch in text.chars() {
        host.handle_input(HostInput::Key(char_key(ch)), area).await;
    }
}

fn add_dir_to_zip<W: std::io::Write + std::io::Seek>(
    writer: &mut zip::ZipWriter<W>,
    base: &Path,
    rel: &Path,
    opts: zip::write::SimpleFileOptions,
) {
    for entry in std::fs::read_dir(base.join(rel)).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let next_rel = rel.join(name);
        let full = base.join(&next_rel);
        if full.is_dir() {
            add_dir_to_zip(writer, base, &next_rel, opts);
        } else {
            let arcname = next_rel.to_string_lossy().replace('\\', "/");
            writer.start_file(arcname, opts).unwrap();
            writer.write_all(&std::fs::read(full).unwrap()).unwrap();
        }
    }
}

fn build_staged_ride_std_zip(dir: &Path) -> Vec<u8> {
    let manifest_raw = std::fs::read_to_string(dir.join("bundle.json")).unwrap();
    let manifest: Value = serde_json::from_str(&manifest_raw).unwrap();
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();

    writer.start_file("bundle.json", opts).unwrap();
    writer.write_all(manifest_raw.as_bytes()).unwrap();

    let mut seen = std::collections::HashSet::new();
    for m in manifest["modules"].as_array().unwrap() {
        for field in [m["wasm"].as_str(), m["tui"]["wasm"].as_str()]
            .into_iter()
            .flatten()
        {
            if seen.insert(field.to_string()) {
                writer.start_file(field, opts).unwrap();
                writer
                    .write_all(&std::fs::read(dir.join(field)).unwrap())
                    .unwrap();
            }
        }
    }
    if dir.join("ui").is_dir() {
        add_dir_to_zip(&mut writer, dir, Path::new("ui"), opts);
    }
    writer.finish().unwrap().into_inner()
}

async fn verify_chat_and_workspace(host: &mut TuiAppHost, area: Rect) {
    // 1. /chat runs full-bleed (hide_chrome: true) with zero redundant chip header or top bar.
    let chat_init =
        wait_for_screen_contains(host, 120, 36, "(新会话)", Duration::from_secs(10)).await;
    assert!(!chat_init.contains("[F2 工作区]"), "{chat_init}");
    assert!(!chat_init.contains("[F3 模型]"), "{chat_init}");
    assert!(!chat_init.contains("Ctrl+K 命令面板"), "{chat_init}");
    assert!(chat_init.contains("◆"), "{chat_init}");
    assert!(
        chat_init
            .lines()
            .next()
            .is_some_and(|l| l.contains("尚未选择会话")),
        "expected top-aligned empty state:\n{chat_init}"
    );

    // 2. Light & Dark SurfaceTheme switches update WASM guest palette cleanly without dark fills.
    host.set_theme(SurfaceTheme::light(Some((246, 246, 246))).with_forced_canvas(true));
    let (light_buf, _) = render_buffer(host, 120, 36).await;
    assert_eq!(
        light_buf[(0, 0)].style().bg,
        Some(Color::Rgb(246, 246, 246)),
        "expected forced light canvas bg on /chat"
    );
    host.set_theme(SurfaceTheme::light(None));
    let (light_transparent, _) = render_buffer(host, 120, 36).await;
    assert_eq!(light_transparent[(0, 0)].style().bg, Some(Color::Reset));
    host.set_theme(SurfaceTheme::dark(None));
    let (dark_buf, _) = render_buffer(host, 120, 36).await;
    assert_eq!(dark_buf[(0, 0)].style().bg, Some(Color::Reset));

    // 3. F3 opens ModelsView modal before any session exists -> selecting model sets pending_model!
    host.handle_input(HostInput::Key(key(KeyCode::F(3))), area)
        .await;
    let models_init =
        wait_for_screen_contains(host, 120, 36, "second-model", Duration::from_secs(10)).await;
    assert!(
        !models_init.contains('╭') && !models_init.contains('│'),
        "expected borderless Stained Glass modal:\n{models_init}"
    );
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    let pending_chat = wait_for_screen_contains(
        host,
        120,
        36,
        "(新会话) second-model",
        Duration::from_secs(10),
    )
    .await;
    assert!(pending_chat.contains("◆"), "{pending_chat}");

    // 4. Empty-input ← opens /workspace; → returns immediately to /chat.
    host.handle_input(HostInput::Key(key(KeyCode::Left)), area)
        .await;
    let ws_screen =
        wait_for_screen_contains(host, 120, 36, "工作区 · 会话", Duration::from_secs(10)).await;
    assert!(ws_screen.contains("+ 新建对话"), "{ws_screen}");
    assert!(ws_screen.contains("执行节点："), "{ws_screen}");
    assert!(
        !ws_screen.contains("( · )") && !ws_screen.contains("（ · ）"),
        "{ws_screen}"
    );
    assert!(!ws_screen.contains('╭') && !ws_screen.contains('│'));

    host.handle_input(HostInput::Key(key(KeyCode::Right)), area)
        .await;
    wait_for_screen_contains(
        host,
        120,
        36,
        "(新会话) second-model",
        Duration::from_secs(10),
    )
    .await;

    // 5. Back to /workspace: n -> Esc cancels only inline form; DeleteConfirm + Esc; create session.
    host.handle_input(HostInput::Key(key(KeyCode::Left)), area)
        .await;
    wait_for_screen_contains(host, 120, 36, "工作区 · 会话", Duration::from_secs(10)).await;

    host.handle_input(HostInput::Key(char_key('n')), area).await;
    wait_for_screen_contains(host, 120, 36, "新会话名称", Duration::from_secs(5)).await;
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    let ws_still =
        wait_for_screen_contains(host, 120, 36, "工作区 · 会话", Duration::from_secs(5)).await;
    assert!(!ws_still.contains("新会话名称"), "{ws_still}");

    // Create a throwaway session and verify DeleteConfirm (Esc cancels, d + y deletes).
    host.handle_input(HostInput::Key(char_key('n')), area).await;
    send_chars(host, "临时会话", area).await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    wait_for_screen_contains(host, 120, 36, "(临时会话)", Duration::from_secs(10)).await;

    host.handle_input(HostInput::Key(key(KeyCode::Left)), area)
        .await;
    wait_for_screen_contains(host, 120, 36, "临时会话", Duration::from_secs(10)).await;
    host.handle_input(HostInput::Key(char_key('d')), area).await;
    wait_for_screen_contains(host, 120, 36, "确认删除会话", Duration::from_secs(5)).await;
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    let after_cancel = render_wide_text(host, 120, 36).await.0;
    assert!(!after_cancel.contains("确认删除会话"), "{after_cancel}");

    host.handle_input(HostInput::Key(char_key('d')), area).await;
    wait_for_screen_contains(host, 120, 36, "确认删除会话", Duration::from_secs(5)).await;
    host.handle_input(HostInput::Key(char_key('y')), area).await;
    wait_for_screen_contains(host, 120, 36, "0 个会话", Duration::from_secs(5)).await;
}

async fn verify_slash_and_streaming(host: &mut TuiAppHost, area: Rect) {
    // Re-set pending model via F3, then create 测试Agent from /workspace consuming it.
    host.handle_input(HostInput::Key(key(KeyCode::Right)), area)
        .await;
    wait_for_screen_contains(host, 120, 36, "(新会话)", Duration::from_secs(10)).await;
    host.handle_input(HostInput::Key(key(KeyCode::F(3))), area)
        .await;
    wait_for_screen_contains(host, 120, 36, "second-model", Duration::from_secs(10)).await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    wait_for_screen_contains(
        host,
        120,
        36,
        "(新会话) second-model",
        Duration::from_secs(10),
    )
    .await;

    host.handle_input(HostInput::Key(key(KeyCode::Left)), area)
        .await;
    wait_for_screen_contains(host, 120, 36, "工作区 · 会话", Duration::from_secs(10)).await;
    host.handle_input(HostInput::Key(char_key('n')), area).await;
    send_chars(host, "测试Agent", area).await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;

    let back_to_chat = wait_for_screen_contains(
        host,
        120,
        36,
        "(测试Agent) second-model",
        Duration::from_secs(10),
    )
    .await;
    assert!(back_to_chat.contains("会话已就绪"), "{back_to_chat}");

    // 6. SlashMenu Tab completion + column alignment + /help adaptive HelpCard.
    send_chars(host, "/", area).await;
    let slash_screen =
        wait_for_screen_contains(host, 120, 36, "/help", Duration::from_secs(5)).await;
    let slash_lines: Vec<&str> = slash_screen.lines().collect();
    let sel_row = slash_lines
        .iter()
        .find(|l| l.contains("┃ /"))
        .expect("selected slash row");
    let unsel_row = slash_lines
        .iter()
        .find(|l| l.contains("  /") && !l.contains("┃ /"))
        .expect("unselected slash row");
    let sel_col = sel_row.split_once('/').unwrap().0.width();
    let unsel_col = unsel_row.split_once('/').unwrap().0.width();
    assert_eq!(sel_col, unsel_col, "{slash_screen}");

    send_chars(host, "hel", area).await;
    wait_for_screen_contains(host, 120, 36, "/help", Duration::from_secs(5)).await;
    host.handle_input(HostInput::Key(key(KeyCode::Tab)), area)
        .await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    let with_help =
        wait_for_screen_contains(host, 120, 36, "常用快捷键", Duration::from_secs(5)).await;
    assert!(
        with_help.contains("空输入按 ← — 切换工作区会话"),
        "{with_help}"
    );
    assert!(
        with_help
            .lines()
            .next()
            .is_some_and(|l| !l.trim().is_empty()),
        "expected top-aligned HelpCard:\n{with_help}"
    );

    // 7. Multiline composer + streaming Thinking + minimal ToolCard (no raw JSON dump).
    send_chars(host, "第一行", area).await;
    host.handle_input(
        HostInput::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)),
        area,
    )
    .await;
    send_chars(host, "第二行 🚀", area).await;
    let (composed, cursor) = render_wide_text(host, 120, 36).await;
    assert!(composed.contains("第一行"), "{composed}");
    assert!(composed.contains("第二行 🚀"), "{composed}");
    assert!(
        cursor.x > 5 && cursor.y >= 30,
        "unexpected cursor: {cursor:?}"
    );

    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    let streamed = wait_for_screen_contains(
        host,
        120,
        36,
        "English Markdown 正常渲染",
        Duration::from_secs(15),
    )
    .await;
    assert!(streamed.contains("你好 Ride 🚀"), "{streamed}");
    assert!(streamed.contains("中文与"), "{streamed}");
    assert!(
        streamed.contains("▸ 思考") || streamed.contains("▸"),
        "expected collapsible thinking/tool header:\n{streamed}"
    );
    assert!(
        !streamed.contains(r#""arguments""#),
        "must not dump raw JSON arguments:\n{streamed}"
    );

    host.handle_input(HostInput::Key(ctrl('t')), area).await;
    let expanded = render_wide_text(host, 120, 36).await.0;
    assert!(
        expanded.contains("▾"),
        "expected expanded card:\n{expanded}"
    );
}

async fn verify_models_and_persona_modals(host: &mut TuiAppHost, area: Rect) {
    host.handle_input(HostInput::Key(ctrl('k')), area).await;
    send_chars(host, "选择模型", area).await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    let models_screen =
        wait_for_screen_contains(host, 120, 36, "stub-model", Duration::from_secs(10)).await;
    assert!(models_screen.contains("second-model"), "{models_screen}");
    host.handle_input(HostInput::Key(key(KeyCode::Down)), area)
        .await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    let after_model = wait_for_screen_contains(
        host,
        120,
        36,
        "(测试Agent) stub-model",
        Duration::from_secs(10),
    )
    .await;
    assert!(after_model.contains("◆"), "{after_model}");

    host.handle_input(HostInput::Key(ctrl('k')), area).await;
    send_chars(host, "选择模型", area).await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    wait_for_screen_contains(host, 120, 36, "↵ 切换模型", Duration::from_secs(10)).await;
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    let popped_models = render_wide_text(host, 120, 36).await.0;
    assert!(
        popped_models.contains("(测试Agent) stub-model"),
        "{popped_models}"
    );

    // PersonaView modal: e enters edit mode; first Esc cancels editing ONLY; second Esc pops modal.
    host.handle_input(HostInput::Key(ctrl('k')), area).await;
    send_chars(host, "管理人设", area).await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    let persona_screen =
        wait_for_screen_contains(host, 120, 36, "精简系统工程师", Duration::from_secs(10)).await;
    assert!(persona_screen.contains("测试Agent"), "{persona_screen}");
    assert!(!persona_screen.contains('╭') && !persona_screen.contains('│'));

    host.handle_input(HostInput::Key(char_key('e')), area).await;
    wait_for_screen_contains(host, 120, 36, "编辑人设", Duration::from_secs(5)).await;
    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    let still_persona =
        wait_for_screen_contains(host, 120, 36, "预设与操作", Duration::from_secs(5)).await;
    assert!(!still_persona.contains("编辑人设"), "{still_persona}");

    host.handle_input(HostInput::Key(key(KeyCode::Esc)), area)
        .await;
    let popped_persona = render_wide_text(host, 120, 36).await.0;
    assert!(
        popped_persona.contains("(测试Agent) stub-model"),
        "{popped_persona}"
    );
}

async fn verify_direct_start_agent_from_empty_chat(host: &mut TuiAppHost, area: Rect) {
    // Regression for Screenshot 5: submitting a prompt directly from `尚未选择会话`
    // (`start_agent`) must select the newly created agent and render BOTH user prompt
    // and assistant reply in the transcript (never stuck on `会话已就绪`).
    host.handle_input(HostInput::Key(ctrl('n')), area).await;
    wait_for_screen_contains(host, 120, 36, "尚未选择会话", Duration::from_secs(10)).await;

    send_chars(host, "直接首轮对话测试", area).await;
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;

    let reply = wait_for_screen_contains(
        host,
        120,
        36,
        "English Markdown 正常渲染",
        Duration::from_secs(15),
    )
    .await;
    assert!(reply.contains("直接首轮对话测试"), "{reply}");
    assert!(reply.contains("你好 Ride 🚀"), "{reply}");
    assert!(!reply.contains("会话已就绪"), "{reply}");
    assert!(!reply.contains("尚未选择会话"), "{reply}");

    let settled = wait_for_screen_contains(host, 120, 36, "▸ 思考", Duration::from_secs(10)).await;
    assert!(settled.contains("English Markdown 正常渲染"), "{settled}");
}

async fn bench_200x50_incremental_frames(host: &mut TuiAppHost) {
    let bench_area = Rect::new(0, 0, 200, 50);
    host.prepare_frame(bench_area).await;
    let backend = TestBackend::new(200, 50);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| host.draw(f)).unwrap();

    let frames = 40usize;
    let mut render_elapsed = Duration::ZERO;
    let total_started = Instant::now();
    for i in 0..frames {
        let ch = if i % 2 == 0 { 'a' } else { 'b' };
        host.handle_input(HostInput::Key(char_key(ch)), bench_area)
            .await;
        let t0 = Instant::now();
        host.prepare_frame(bench_area).await;
        render_elapsed += t0.elapsed();
        terminal.draw(|f| host.draw(f)).unwrap();
    }
    let total_elapsed = total_started.elapsed();
    let render_us = render_elapsed.as_secs_f64() * 1_000_000.0 / frames as f64;
    let total_us = total_elapsed.as_secs_f64() * 1_000_000.0 / frames as f64;
    let after_bench = render_wide_text(host, 200, 50).await.0;
    assert!(
        after_bench.contains("abababab"),
        "expected benchmark keystrokes in composer:\n{after_bench}"
    );
    println!(
        "200x50 incremental streaming frame avg: prepare_frame={render_us:.1} us/frame, end_to_end={total_us:.1} us/frame ({frames} frames)"
    );
    #[cfg(not(debug_assertions))]
    assert!(
        render_us < 600.0,
        "200x50 incremental render unexpectedly slow in release: {render_us:.1} us/frame"
    );
    assert!(
        render_us < 1_000.0,
        "200x50 incremental render unexpectedly slow: {render_us:.1} us/frame"
    );
}

async fn enter_workspace_via_layer1(host: &mut TuiAppHost, w: u16, h: u16, expected_detail: &str) {
    let area = Rect::new(0, 0, w, h);
    let list = wait_for_screen_contains(host, w, h, "本地守护进程", Duration::from_secs(5)).await;
    assert!(list.contains("Ride"), "{list}");
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
    let detail =
        wait_for_screen_contains(host, w, h, expected_detail, Duration::from_secs(5)).await;
    assert!(detail.contains("进入工作区"), "{detail}");
    host.handle_input(HostInput::Key(key(KeyCode::Enter)), area)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_daemon_ride_std_e2e_flows_and_latency() {
    let bundle_dir = staged_bundle_dir();
    assert_staged_ready(&bundle_dir);

    let sse_addr = start_mock_openai_sse().await;
    let home = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();

    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config: Some(test_config(sse_addr)),
        bundle_dir: Some(bundle_dir),
        bind: "127.0.0.1".parse().unwrap(),
        port: 0,
        remote_secret: None,
    })
    .await
    .expect("real daemon boots with staged ride-std");

    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = Client::with_files(RidePaths::new(home.path()), url);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !(client.connection_ready() && client.current_tui_modules().len() == 4) {
        assert!(
            Instant::now() < deadline,
            "sync timed out: conn={:?}, sync={:?}, tuis={:?}",
            client.current_connection_state(),
            client.sync_state().borrow().clone(),
            client.current_tui_modules().len()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let mut host = make_host(client.clone(), cache.path());
    let area = Rect::new(0, 0, 120, 36);
    enter_workspace_via_layer1(&mut host, 120, 36, "4 个 TUI 视图").await;
    verify_chat_and_workspace(&mut host, area).await;
    verify_slash_and_streaming(&mut host, area).await;
    verify_models_and_persona_modals(&mut host, area).await;
    verify_direct_start_agent_from_empty_chat(&mut host, area).await;
    bench_200x50_incremental_frames(&mut host).await;

    drop(daemon);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabling_ride_std_falls_back_to_empty_workspace_screen() {
    let bundle_dir = staged_bundle_dir();
    assert_staged_ready(&bundle_dir);

    let home = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();
    let cfg = json!({
        "home": home.path(),
        "config": {}
    })
    .to_string();
    let daemon = serve_wasm_daemon(None, Some(&cfg), "127.0.0.1:0".parse().unwrap())
        .await
        .expect("daemon boots without preinstalled bundle");

    let url = format!("http://127.0.0.1:{}", daemon.port);
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(("127.0.0.1", daemon.port))
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let client = Client::with_syncing_files(RidePaths::new(home.path()), url);
    wait_until(Duration::from_secs(10), || client.connection_ready()).await;

    let zip_bytes = build_staged_ride_std_zip(&bundle_dir);
    let report = client
        .bundles_install(
            zip_bytes,
            &[
                "host_fs".to_string(),
                "host_exec".to_string(),
                "host_env".to_string(),
                "host_net".to_string(),
            ],
        )
        .await
        .expect("install ride-std zip");
    assert!(report.enabled, "expected ride-std enabled: {report:?}");
    client.sync_bundles().await.unwrap();
    wait_until(Duration::from_secs(10), || {
        client.current_tui_modules().len() == 4
    })
    .await;

    let mut host = make_host(client.clone(), cache.path());
    enter_workspace_via_layer1(&mut host, 100, 30, "ride-std").await;
    let chat =
        wait_for_screen_contains(&mut host, 100, 30, "(新会话)", Duration::from_secs(10)).await;
    assert!(!chat.contains("Ctrl+K 命令面板"), "{chat}");

    let disabled = client
        .bundles_set_enabled("ride-std", false, &[])
        .await
        .expect("disable ride-std");
    assert!(!disabled.enabled);
    wait_until(Duration::from_secs(10), || {
        client.current_tui_modules().is_empty()
    })
    .await;

    let empty = wait_for_screen_contains(
        &mut host,
        100,
        30,
        "工作区暂无 TUI 视图",
        Duration::from_secs(10),
    )
    .await;
    assert!(empty.contains("工作区暂无 TUI 视图"), "{empty}");
    assert!(
        empty.contains("↵/Esc/Ctrl+D 返回节点") && empty.contains("q 退出"),
        "expected EmptyWorkspaceScreen footer:\n{empty}"
    );

    drop(daemon);
}
