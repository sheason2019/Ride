//! Shared helpers for headless `TestBackend` integration tests.

#![allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]

#[path = "../../../ride-kernel/tests/common/oci_tar.rs"]
#[allow(
    dead_code,
    reason = "helpers are shared across multiple integration test binaries"
)]
pub mod oci_tar;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::{Position, Rect};
use ride_kernel::{KernelConfig, KernelRuntime, RidePaths};
use ride_ratatui::runtime::{TuiRouteRegistry, create_tui_extension};
use ride_ratatui::shell::RouteId;
use ride_ratatui::types::{CommandSpec, Presentation, RoutePlacement, RouteSpec};
use ride_ratatui::{MemoryClipboard, SandboxLimits, TuiAppHost};
use tempfile::TempDir;

static BUILD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub fn fixture_wasm_path() -> PathBuf {
    let lock = BUILD_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().expect("fixture build lock");

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test-tui-guest");
    let artifact = dir.join("target/wasm32-wasip2/release/test_tui_guest.wasm");
    let sources = [
        dir.join("src/lib.rs"),
        dir.join("Cargo.toml"),
        dir.join("wit/world.wit"),
        dir.join("wit/deps/kernel.wit"),
        dir.join("wit/deps/ratatui.wit"),
    ];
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
            .args([
                "build",
                "--offline",
                "--release",
                "--target",
                "wasm32-wasip2",
            ])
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

pub struct TestModuleSpec<'a> {
    pub name: &'a str,
    pub routes: Vec<RouteSpec>,
    pub commands: Vec<CommandSpec>,
    pub topics: Vec<&'a str>,
    pub capabilities: Vec<&'a str>,
}

pub fn page_route(path: &str, label: &str, order: i32, is_default: bool) -> RouteSpec {
    RouteSpec {
        path: path.to_string(),
        label: label.to_string(),
        placement: RoutePlacement::TopBar,
        presentation: Presentation::Page,
        order,
        is_default,
        hide_chrome: false,
    }
}

pub fn modal_route(path: &str, label: &str, order: i32) -> RouteSpec {
    RouteSpec {
        path: path.to_string(),
        label: label.to_string(),
        placement: RoutePlacement::Hidden,
        presentation: Presentation::Modal,
        order,
        is_default: false,
        hide_chrome: false,
    }
}

pub fn route_id(id: &str, path: &str) -> RouteId {
    RouteId {
        id: id.to_string(),
        storage_key: ride_kernel::storage_key(id),
        path: path.to_string(),
    }
}

pub fn build_tui_package_tar(
    id: &str,
    version: &str,
    wasm_bytes: &[u8],
    spec: &TestModuleSpec<'_>,
) -> Vec<u8> {
    let manifest = serde_json::json!({
        "id": id,
        "version": version,
        "protocol": "0.1.2",
        "wasm": "test_tui_guest.wasm",
        "assets": "assets",
        "capabilities": spec.capabilities,
    })
    .to_string();
    let cfg = serde_json::json!({
        "routes": spec.routes,
        "commands": spec.commands,
        "topics": spec.topics,
    })
    .to_string();
    oci_tar::oci_tar_bytes(
        &manifest,
        &[
            oci_tar::wasm_layer("test_tui_guest.wasm", wasm_bytes),
            oci_tar::assets_layer("assets", &[("tui-test.json", cfg.as_bytes())]),
        ],
    )
}

pub fn build_tui_package_tars(
    prefix: &str,
    version: &str,
    wasm_bytes: &[u8],
    specs: &[TestModuleSpec<'_>],
) -> Vec<Vec<u8>> {
    specs
        .iter()
        .map(|s| {
            build_tui_package_tar(
                &format!("local/{prefix}-{}", s.name),
                version,
                wasm_bytes,
                s,
            )
        })
        .collect()
}

pub fn build_bundle_tars(wasm_bytes: &[u8]) -> Vec<Vec<u8>> {
    build_tui_package_tars(
        "test",
        "0.1.0",
        wasm_bytes,
        &[
            TestModuleSpec {
                name: "alpha",
                routes: vec![
                    page_route("/page-a", "Page A", 1, true),
                    page_route("/page-b", "Page B", 2, false),
                    modal_route("/modal", "Modal Box", 3),
                ],
                commands: vec![
                    CommandSpec {
                        id: "open-b".into(),
                        label: "Alpha: Open Page B".into(),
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
                topics: vec!["shared.*"],
                capabilities: vec!["topic:read:shared.*", "topic:write:shared.*"],
            },
            TestModuleSpec {
                name: "beta",
                routes: vec![page_route("/listener", "Beta Listener", 4, false)],
                commands: vec![],
                topics: vec!["shared.*"],
                capabilities: vec!["topic:read:shared.*"],
            },
        ],
    )
}

pub async fn boot_isolated_daemon() -> (KernelRuntime, KernelRuntime, Arc<TuiRouteRegistry>, TempDir)
{
    let home = TempDir::new().unwrap();
    let server = KernelRuntime::start(
        KernelConfig::center(home.path())
            .with_bind("127.0.0.1:0".parse().unwrap())
            .with_initial_config(serde_json::json!({})),
    )
    .await
    .expect("center runtime boots");
    let port = server.port().unwrap();
    let url = format!("http://127.0.0.1:{port}");
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let paths = RidePaths::new(home.path());
    let (registry, ext) = create_tui_extension();
    let client = KernelRuntime::start(
        KernelConfig::peer(url)
            .with_paths(paths)
            .with_extensions(vec![ext]),
    )
    .await
    .expect("peer runtime boots");
    (server, client, registry, home)
}

pub fn make_host(client: KernelRuntime, registry: Arc<TuiRouteRegistry>) -> TuiAppHost {
    make_host_with_limits(client, registry, SandboxLimits::default())
}

pub fn make_host_with_limits(
    client: KernelRuntime,
    registry: Arc<TuiRouteRegistry>,
    limits: SandboxLimits,
) -> TuiAppHost {
    let clipboard = Arc::new(MemoryClipboard::default());
    TuiAppHost::new(client, registry, clipboard, limits).expect("TuiAppHost initializes")
}

pub async fn install_and_sync_routes(
    client: &KernelRuntime,
    host: &mut TuiAppHost,
    archives: Vec<Vec<u8>>,
) {
    let expected = archives.len();
    for archive in archives {
        client
            .bundles_install(archive, &[])
            .await
            .expect("bundles_install succeeds");
    }
    wait_until(Duration::from_secs(30), || {
        host.sync_from_client();
        client.current_modules().len() >= expected && host.router.has_modules()
    })
    .await;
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
