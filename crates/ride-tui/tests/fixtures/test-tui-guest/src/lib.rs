//! Headless integration test WASM guest built on `ride-tui-sdk`.

use ride_tui_sdk::ratatui::Frame;
use ride_tui_sdk::ratatui::layout::Position;
use ride_tui_sdk::ratatui::style::{Color, Style};
use ride_tui_sdk::ratatui::widgets::Paragraph;
use ride_tui_sdk::types::{
    CommandSpec, HostAction, KeyEvent, LogLevel, Presentation, RouteMode, RoutePlacement,
    RouteSpec, TuiEvent,
};
use ride_tui_sdk::{RenderContext, TuiView, host_api};
use serde::Deserialize;
use unicode_width::UnicodeWidthStr;

mod kernel_bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "test-tui-guest",
        generate_all,
    });
}

use kernel_bindings::exports::ride::kernel::module_guest::Guest;
use kernel_bindings::ride::kernel::bus::ModuleContext;
use kernel_bindings::ride::kernel::sys::NodeRole;

#[derive(Deserialize)]
struct TestConfig {
    #[serde(default)]
    routes: Vec<RouteSpec>,
    #[serde(default)]
    commands: Vec<CommandSpec>,
    #[serde(default)]
    topics: Vec<String>,
}

impl Default for TestConfig {
    fn default() -> Self {
        Self {
            routes: vec![
                RouteSpec {
                    path: "/page-a".into(),
                    label: "Page A".into(),
                    placement: RoutePlacement::TopBar,
                    presentation: Presentation::Page,
                    order: 1,
                    is_default: true,
                    hide_chrome: false,
                },
                RouteSpec {
                    path: "/page-b".into(),
                    label: "Page B".into(),
                    placement: RoutePlacement::TopBar,
                    presentation: Presentation::Page,
                    order: 2,
                    is_default: false,
                    hide_chrome: false,
                },
                RouteSpec::modal("/modal", "Modal Box"),
            ],
            commands: Vec::new(),
            topics: Vec::new(),
        }
    }
}

struct Component;

impl Guest for Component {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let info = ctx.node_info();
        if info.role != NodeRole::Peer || !ctx.has_extension("ride:ratatui@0.2.0") {
            return Ok(());
        }
        let cfg: TestConfig = if info.assets_dir.is_some()
            && let Ok(raw) = std::fs::read_to_string("/assets/tui-test.json")
        {
            serde_json::from_str(&raw).map_err(|err| format!("invalid tui-test.json: {err}"))?
        } else {
            TestConfig::default()
        };
        if !cfg.topics.is_empty() {
            let refs: Vec<&str> = cfg.topics.iter().map(String::as_str).collect();
            ride_tui_sdk::register_topics(&refs)?;
        }
        for cmd in &cfg.commands {
            ride_tui_sdk::register_command(cmd)?;
        }
        for route in &cfg.routes {
            let rx = ride_tui_sdk::register_route(route).await?;
            ride_tui_sdk::spawn_local(ride_tui_sdk::run_route_stream::<TestGuestView>(rx));
        }
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

kernel_bindings::export!(Component with_types_in kernel_bindings);

#[derive(Default)]
struct TestGuestView {
    route_path: String,
    mode: String,
    params: String,
    count: u32,
    text: String,
    editing: bool,
    topic_val: String,
    last_mouse: String,
    forbid_report: String,
    oom_sink: Vec<Vec<u8>>,
}

impl TestGuestView {
    fn run_forbid_probe(&mut self) {
        let r_rpc = host_api::rpc_call("other", "svc", "secret", "{}")
            .err()
            .unwrap_or_default();
        let r_sto = host_api::storage_set("k", "v").err().unwrap_or_default();
        let r_clip = host_api::clipboard_write("x").err().unwrap_or_default();
        let r_top = host_api::topic_set("forbidden.topic", "{}")
            .err()
            .unwrap_or_default();
        self.forbid_report = format!(
            "rpc={}|sto={}|clip={}|top={}",
            short_403(&r_rpc),
            short_403(&r_sto),
            short_403(&r_clip),
            short_403(&r_top)
        );
    }
}

fn short_403(err: &str) -> &str {
    if err.contains("403") { "403" } else { err }
}

impl TuiView for TestGuestView {
    fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String> {
        match event {
            TuiEvent::Mount {
                route_path,
                params_json,
                mode,
                ..
            } => {
                self.route_path = route_path.clone();
                self.params = params_json.unwrap_or_default();
                self.mode = match mode {
                    RouteMode::Page => "page",
                    RouteMode::Modal => "modal",
                    RouteMode::SplitPane => "split",
                }
                .to_string();

                match route_path.as_str() {
                    "/panic" => panic!("intentional guest panic"),
                    "/loop" => loop {
                        std::hint::spin_loop();
                    },
                    "/oom" => {
                        for _ in 0..64 {
                            self.oom_sink.push(vec![0xA5u8; 1024 * 1024]);
                        }
                    }
                    "/forbid" => self.run_forbid_probe(),
                    "/cjk" => {
                        self.text = "你好".to_string();
                        self.editing = true;
                    }
                    "/ime" => {
                        self.editing = true;
                    }
                    _ => {}
                }
                if let Ok(Some(val)) = host_api::topic_get("shared.status") {
                    self.topic_val = val;
                }
                Ok(true)
            }
            TuiEvent::Activate(params) => {
                if let Some(p) = params {
                    self.params = p;
                }
                Ok(true)
            }
            TuiEvent::TopicChanged {
                topic,
                payload_json,
            } => {
                if topic == "shared.status" {
                    self.topic_val = payload_json;
                }
                Ok(true)
            }
            TuiEvent::Mouse(ev) => {
                self.last_mouse = format!("{}:{}:{},{}", ev.kind, ev.button, ev.x, ev.y);
                Ok(true)
            }
            TuiEvent::Paste(p) => {
                self.text.push_str(&p);
                Ok(true)
            }
            TuiEvent::Key(KeyEvent { code, .. }) => {
                if self.editing {
                    match code.as_str() {
                        "Backspace" => {
                            self.text.pop();
                        }
                        "Esc" => self.editing = false,
                        s if s.chars().count() == 1 => self.text.push_str(s),
                        _ => {}
                    }
                    return Ok(true);
                }
                match code.as_str() {
                    "+" => self.count += 1,
                    "i" => self.editing = true,
                    "m" => {
                        let _ = host_api::open_modal("/modal", Some(r#"{"from":"page"}"#));
                    }
                    "q" if self.mode == "modal" => {
                        let _ = host_api::close_modal();
                    }
                    "M" => {
                        let _ = host_api::request_host_action(HostAction::OpenManager);
                    }
                    "Q" => {
                        let _ = host_api::request_host_action(HostAction::Quit);
                    }
                    "C" => {
                        let img = host_api::clipboard_read_image()
                            .map(|o| o.map(|b| b.len()).unwrap_or(0))
                            .unwrap_or(999_999);
                        self.text = format!("img={img}");
                    }
                    "b" => {
                        let _ = host_api::navigate("/page-b", Some(r#"{"via":"nav"}"#));
                    }
                    "t" => {
                        let next = self.count + 1;
                        self.count = next;
                        let _ = host_api::topic_set("shared.status", &format!("\"v{next}\""));
                        host_api::toast(LogLevel::Info, "topic updated");
                    }
                    "P" => panic!("triggered panic key"),
                    "L" => loop {
                        std::hint::spin_loop();
                    },
                    "O" => {
                        for _ in 0..64 {
                            self.oom_sink.push(vec![0x5Au8; 1024 * 1024]);
                        }
                    }
                    "Esc" => return Ok(false),
                    _ => {}
                }
                Ok(true)
            }
            TuiEvent::Resize(_) | TuiEvent::ThemeChanged(_) | TuiEvent::StreamData { .. } => {
                Ok(true)
            }
            TuiEvent::Deactivate | TuiEvent::Tick(_) => Ok(false),
        }
    }

    fn render(&mut self, frame: &mut Frame, ctx: &mut RenderContext) -> Result<(), String> {
        ctx.capturing_text_input = self.editing;
        let area = frame.area();
        let line1 = match self.route_path.as_str() {
            "/cjk" => format!(
                "{}你好世界测试测试测试测试测试测试测试测试测试测试测试",
                self.text
            ),
            "/forbid" => self.forbid_report.clone(),
            "/modal" => format!("MODAL params={} count={}", self.params, self.count),
            _ => format!(
                "ROUTE={} mode={} count={} topic={} text=[{}]\nmouse={}",
                self.route_path, self.mode, self.count, self.topic_val, self.text, self.last_mouse
            ),
        };
        let style = if self.route_path == "/cjk" {
            Style::default().fg(Color::Yellow).bg(Color::Blue)
        } else {
            Style::default()
        };
        frame.render_widget(Paragraph::new(line1).style(style), area);
        if self.editing && area.width > 0 && area.height > 0 {
            let cx = (self.text.width() as u16).min(area.width.saturating_sub(1));
            frame.set_cursor_position(Position::new(area.x + cx, area.y));
        }
        Ok(())
    }
}
