//! Shared helpers for headless `TestBackend` integration tests.

#![allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::{Position, Rect};
use ride_client::{Client, SyncedTuiModule};
use ride_kernel::host::{HostedWasmServer, RidePaths, serve_wasm_daemon};
use ride_kernel::wasm::{
    ModuleTuiCommand, ModuleTuiManifest, ModuleTuiPresentation, ModuleTuiRoute, ModuleUiPlacement,
};
use ride_tui::{MemoryClipboard, SandboxLimits, TuiAppHost};
use tempfile::TempDir;

static BUILD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub fn fixture_wasm_path() -> PathBuf {
    let lock = BUILD_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().expect("fixture build lock");

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test-tui-guest");
    let artifact = dir.join("target/wasm32-wasip2/release/test_tui_guest.wasm");
    let sources = [dir.join("src/lib.rs"), dir.join("Cargo.toml")];
    let stale = match std::fs::metadata(&artifact) {
        Ok(meta) => {
            let built = meta.modified().expect("artifact mtime");
            sources.iter().any(|src| {
                std::fs::metadata(src)
                    .and_then(|m| m.modified())
                    .is_ok_and(|t| t > built)
            })
        }
        Err(_) => true,
    };
    if stale {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .output()
            .expect("cargo runs for test-tui-guest");
        assert!(
            output.status.success(),
            "test-tui-guest failed to build:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    artifact
}

pub fn build_bundle_zip(wasm_bytes: &[u8]) -> Vec<u8> {
    let manifest = serde_json::json!({
        "name": "test-bundle",
        "version": "0.1.0",
        "protocol": "0.1.0",
        "modules": [
            {
                "name": "alpha",
                "version": "0.1.0",
                "target": "kernel",
                "phase": "extension",
                "tui": {
                    "wasm": "test_tui_guest.wasm",
                    "capabilities": ["topic:read:shared.*", "topic:write:shared.*"],
                    "shared_context_topics": ["shared.*"],
                    "routes": [
                        { "path": "/page-a", "label": "Page A", "is_default": true, "order": 1 },
                        { "path": "/page-b", "label": "Page B", "order": 2 },
                        { "path": "/modal", "label": "Modal Box", "presentation": "modal", "order": 3 }
                    ],
                    "commands": [
                        { "id": "open-b", "label": "Alpha: Open Page B", "route_path": "/page-b" },
                        { "id": "open-m", "label": "Alpha: Open Modal", "route_path": "/modal", "presentation": "modal" }
                    ]
                }
            },
            {
                "name": "beta",
                "version": "0.1.0",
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
            }
        ]
    })
    .to_string();

    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    writer.start_file("bundle.json", opts).unwrap();
    writer.write_all(manifest.as_bytes()).unwrap();
    writer.start_file("test_tui_guest.wasm", opts).unwrap();
    writer.write_all(wasm_bytes).unwrap();
    writer.finish().unwrap().into_inner()
}

pub async fn boot_isolated_daemon() -> (HostedWasmServer, Client, TempDir) {
    let home = TempDir::new().unwrap();
    let cfg = serde_json::json!({
        "home": home.path(),
        "config": {}
    })
    .to_string();
    let server = serve_wasm_daemon(None, Some(&cfg), "127.0.0.1:0".parse().unwrap())
        .await
        .expect("serve_wasm_daemon boots");
    let url = format!("http://127.0.0.1:{}", server.port);
    // Ensure the listener socket is accepting before `Client::with_files` dials.
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(("127.0.0.1", server.port))
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let paths = RidePaths::new(home.path());
    let client = Client::with_syncing_files(paths, url);
    (server, client, home)
}

pub fn make_host(client: Client, cache_dir: &Path) -> TuiAppHost {
    make_host_with_limits(client, cache_dir, SandboxLimits::default())
}

pub fn make_host_with_limits(
    client: Client,
    cache_dir: &Path,
    limits: SandboxLimits,
) -> TuiAppHost {
    let clipboard = Arc::new(MemoryClipboard::default());
    TuiAppHost::new(client, clipboard, cache_dir.to_path_buf(), limits)
        .expect("TuiAppHost initializes")
}

pub fn synced_module(
    bundle: &str,
    module: &str,
    wasm_path: &Path,
    routes: Vec<(&str, &str, ModuleTuiPresentation, bool)>,
    commands: Vec<(&str, &str, &str, ModuleTuiPresentation)>,
    topics: Vec<&str>,
    capabilities: Vec<&str>,
) -> SyncedTuiModule {
    SyncedTuiModule {
        bundle: bundle.to_string(),
        version: "0.1.0".to_string(),
        module: module.to_string(),
        tui: ModuleTuiManifest {
            wasm: wasm_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            routes: routes
                .into_iter()
                .enumerate()
                .map(|(i, (path, label, pres, is_default))| ModuleTuiRoute {
                    path: path.to_string(),
                    label: label.to_string(),
                    placement: ModuleUiPlacement::default(),
                    presentation: pres,
                    order: i as i32,
                    is_default,
                    hide_chrome: false,
                })
                .collect(),
            commands: commands
                .into_iter()
                .map(|(id, label, route_path, pres)| ModuleTuiCommand {
                    id: id.to_string(),
                    label: label.to_string(),
                    route_path: route_path.to_string(),
                    presentation: pres,
                    shortcut_hint: None,
                })
                .collect(),
            shared_context_topics: topics.into_iter().map(str::to_string).collect(),
            capabilities: capabilities.into_iter().map(str::to_string).collect(),
        },
        tui_sha256: Some("0".repeat(64)),
        wasm_path: Some(wasm_path.to_path_buf()),
    }
}

pub async fn render_frame_text(
    host: &mut TuiAppHost,
    width: u16,
    height: u16,
) -> (String, Position) {
    let (buf, pos) = render_buffer(host, width, height).await;
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    (out, pos)
}

pub async fn render_wide_text(
    host: &mut TuiAppHost,
    width: u16,
    height: u16,
) -> (String, Position) {
    use unicode_width::UnicodeWidthStr;
    let (buf, pos) = render_buffer(host, width, height).await;
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            let w = UnicodeWidthStr::width(sym).max(1) as u16;
            out.push_str(sym);
            x = x.saturating_add(w);
        }
        out.push('\n');
    }
    (out, pos)
}

pub async fn render_buffer(
    host: &mut TuiAppHost,
    width: u16,
    height: u16,
) -> (ratatui::buffer::Buffer, Position) {
    let area = Rect::new(0, 0, width, height);
    host.drain_async(area).await;
    host.prepare_frame(area).await;
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let buf = {
        let completed = terminal.draw(|f| host.draw(f)).unwrap();
        completed.buffer.clone()
    };
    let pos = terminal.get_cursor_position().unwrap_or(Position::ORIGIN);
    (buf, pos)
}

pub fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

pub fn char_key(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)
}

pub fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

pub fn alt(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)
}

pub fn click(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

pub async fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut pred: F) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(pred(), "condition not satisfied within {timeout:?}");
}
