//! Headless integration test WASM guest talking directly to WIT `ride:ratatui@0.1.2`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::task::{Poll, Waker};

use serde::Deserialize;
use serde_json::{Value, json};
use wit_bindgen::rt::async_support::spawn_local;

mod kernel_bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "test-tui-guest",
        generate_all,
    });
}

use kernel_bindings::exports::ride::kernel::module_guest::Guest;
use kernel_bindings::ride::kernel::bus::{self, ModuleContext, RequestNode, RequestOptions};
use kernel_bindings::ride::kernel::sys::NodeRole;
use kernel_bindings::ride::ratatui::dom::{Node, Surface};
use kernel_bindings::ride::ratatui::host;
use kernel_bindings::ride::ratatui::types::{
    Align, Dimension, FlexDirection, HostAction, InputProps, Justify, KeyEvent, LogLevel,
    Overflow, Presentation, RouteMode, RoutePlacement, RouteSpec, Spacing, Style, SurfaceTone,
    TextAlign, TextWrap, Tone, UiEvent,
};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum JsonPlacement {
    TopBar,
    Hidden,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum JsonPresentation {
    Page,
    Modal,
}

#[derive(Deserialize)]
struct JsonRouteSpec {
    path: String,
    label: String,
    placement: JsonPlacement,
    presentation: JsonPresentation,
    order: i32,
    is_default: bool,
    hide_chrome: bool,
}

impl From<JsonRouteSpec> for RouteSpec {
    fn from(r: JsonRouteSpec) -> Self {
        Self {
            path: r.path,
            label: r.label,
            placement: match r.placement {
                JsonPlacement::TopBar => RoutePlacement::TopBar,
                JsonPlacement::Hidden => RoutePlacement::Hidden,
            },
            presentation: match r.presentation {
                JsonPresentation::Page => Presentation::Page,
                JsonPresentation::Modal => Presentation::Modal,
            },
            order: r.order,
            is_default: r.is_default,
            hide_chrome: r.hide_chrome,
        }
    }
}

#[derive(Deserialize)]
struct JsonCommandSpec {
    id: String,
    label: String,
    route_path: String,
    presentation: JsonPresentation,
}

impl From<JsonCommandSpec> for kernel_bindings::ride::ratatui::types::CommandSpec {
    fn from(c: JsonCommandSpec) -> Self {
        Self {
            id: c.id,
            label: c.label,
            route_path: c.route_path,
            presentation: match c.presentation {
                JsonPresentation::Page => Presentation::Page,
                JsonPresentation::Modal => Presentation::Modal,
            },
        }
    }
}

#[derive(Deserialize)]
struct TestConfig {
    #[serde(default)]
    routes: Vec<JsonRouteSpec>,
    #[serde(default)]
    commands: Vec<JsonCommandSpec>,
}

impl Default for TestConfig {
    fn default() -> Self {
        Self {
            routes: vec![
                JsonRouteSpec {
                    path: "/page-a".into(),
                    label: "Page A".into(),
                    placement: JsonPlacement::TopBar,
                    presentation: JsonPresentation::Page,
                    order: 1,
                    is_default: true,
                    hide_chrome: false,
                },
                JsonRouteSpec {
                    path: "/page-b".into(),
                    label: "Page B".into(),
                    placement: JsonPlacement::TopBar,
                    presentation: JsonPresentation::Page,
                    order: 2,
                    is_default: false,
                    hide_chrome: false,
                },
                JsonRouteSpec {
                    path: "/modal".into(),
                    label: "Modal Box".into(),
                    placement: JsonPlacement::Hidden,
                    presentation: JsonPresentation::Modal,
                    order: 0,
                    is_default: false,
                    hide_chrome: false,
                },
            ],
            commands: Vec::new(),
        }
    }
}

struct Component;

impl Guest for Component {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let info = ctx.node_info();
        let slug = ctx.origin();
        let slug = slug.rsplit('/').next().unwrap_or("guest");
        let config_channel = format!("test-tui/{slug}/config");
        if info.role == NodeRole::Central {
            let mut sub = ctx.subscribe(config_channel).await?;
            spawn_local(async move {
                while let Some(d) = sub.next().await {
                    let body = std::fs::read("/assets/tui-test.json")
                        .unwrap_or_else(|_| b"{}".to_vec());
                    d.reply(&body);
                }
            });
            ctx.ready();
            ctx.wait_teardown().await;
            return Ok(());
        }
        if !ctx.has_extension("ride:ratatui@0.1.2") {
            return Ok(());
        }
        let raw_cfg: Option<String> = if info.assets_dir.is_some()
            && let Ok(raw) = std::fs::read_to_string("/assets/tui-test.json")
        {
            Some(raw)
        } else {
            bus::request(
                config_channel,
                Vec::new(),
                RequestOptions {
                    node: RequestNode::Central,
                    allow_draining: false,
                    target: None,
                    timeout_ms: Some(5_000),
                    trace_id: None,
                },
            )
            .await
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
        };
        let cfg: TestConfig = match raw_cfg {
            Some(raw) => serde_json::from_str(&raw)
                .map_err(|err| format!("invalid tui-test.json: {err}"))?,
            None => TestConfig::default(),
        };
        for cmd in cfg.commands {
            host::register_command(&cmd.into())?;
        }
        for route in cfg.routes {
            let mut rx = host::register_route(route.into()).await?;
            spawn_local(async move {
                while let Some(surface) = rx.next().await {
                    spawn_local(run_surface(surface));
                }
            });
        }
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

kernel_bindings::export!(Component with_types_in kernel_bindings);

fn base_style() -> Style {
    Style {
        direction: FlexDirection::Column,
        flex_grow: 0.0,
        width: Dimension::Auto,
        height: Dimension::Auto,
        max_width: None,
        gap: 0,
        padding: Spacing {
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
        },
        align_items: Align::Stretch,
        justify_content: Justify::Start,
        border: None,
        fg: Tone::Default,
        bg: SurfaceTone::Transparent,
        bold: false,
        overflow: Overflow::Visible,
        id: None,
    }
}

fn input_props(value: &str) -> InputProps {
    InputProps {
        value: value.to_string(),
        placeholder: String::new(),
        multiline: false,
        max_lines: 1,
        submit_on_enter: false,
        password: false,
        intercept_keys: Vec::new(),
    }
}

enum ScreenNodes {
    Uninitialized,
    Cjk {
        editor: Node,
    },
    Forbid {
        text: Node,
    },
    Modal {
        root: Node,
        line: Node,
        editor: Option<Node>,
    },
    Page {
        root: Node,
        line1: Node,
        line2: Node,
        editor: Option<Node>,
    },
}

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
    nodes: ScreenNodes,
}

impl Default for TestGuestView {
    fn default() -> Self {
        Self {
            route_path: String::new(),
            mode: String::new(),
            params: String::new(),
            count: 0,
            text: String::new(),
            editing: false,
            topic_val: String::new(),
            last_mouse: String::new(),
            forbid_report: String::new(),
            oom_sink: Vec::new(),
            nodes: ScreenNodes::Uninitialized,
        }
    }
}

#[derive(Default)]
struct StateQueue {
    items: VecDeque<Vec<u8>>,
    waker: Option<Waker>,
}

fn format_state_val(v: &Value) -> String {
    if v.is_null() {
        String::new()
    } else {
        serde_json::to_string(v).unwrap_or_default()
    }
}

async fn state_get_status() -> Option<String> {
    let payload = serde_json::to_vec(&json!({ "op": "get", "key": "shared.status" })).ok()?;
    let bytes = bus::request(
        "kernel/state/read".into(),
        payload,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await
    .ok()?;
    let val: Value = serde_json::from_slice(&bytes).ok()?;
    (!val.is_null()).then(|| format_state_val(&val))
}

async fn state_set_status(val: &str) -> Result<(), String> {
    let payload = serde_json::to_vec(&json!({ "value": val })).map_err(|e| e.to_string())?;
    bus::request(
        "kernel/state/write/shared.status".into(),
        payload,
        RequestOptions {
            node: RequestNode::Local,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
        },
    )
    .await
    .map(|_| ())
}

async fn run_surface(surface: Surface) {
    let mut view = TestGuestView::default();
    let state_q = Rc::new(RefCell::new(StateQueue::default()));
    if let Ok(mut rx) = bus::subscribe("kernel/state/changed".into()).await {
        let weak = Rc::downgrade(&state_q);
        spawn_local(async move {
            while let Some(delivery) = rx.next().await {
                let Some(rc) = weak.upgrade() else { break };
                let mut q = rc.borrow_mut();
                q.items.push_back(delivery.payload());
                if let Some(w) = q.waker.take() {
                    w.wake();
                }
            }
        });
    }
    let mut events = surface.events().await;
    enum Wake {
        Ev(Option<UiEvent>),
        State(Vec<u8>),
    }
    'outer: loop {
        let mut ev_fut = std::pin::pin!(events.next());
        loop {
            let wake = std::future::poll_fn(|cx| {
                if let Poll::Ready(ev) = ev_fut.as_mut().poll(cx) {
                    return Poll::Ready(Wake::Ev(ev));
                }
                let mut q = state_q.borrow_mut();
                if let Some(bytes) = q.items.pop_front() {
                    return Poll::Ready(Wake::State(bytes));
                }
                q.waker = Some(cx.waker().clone());
                Poll::Pending
            })
            .await;
            match wake {
                Wake::Ev(None) => break 'outer,
                Wake::Ev(Some(ev)) => {
                    let handled = view.on_event(&surface, ev).await;
                    surface.commit();
                    surface.ack(handled);
                    break;
                }
                Wake::State(bytes) => {
                    if let Ok(val) = serde_json::from_slice::<Value>(&bytes)
                        && val
                            .get("changed_keys")
                            .and_then(Value::as_array)
                            .is_some_and(|ks| ks.iter().any(|k| k.as_str() == Some("shared.status")))
                        && let Some(v) = val.get("state").and_then(|s| s.get("shared.status"))
                    {
                        view.topic_val = format_state_val(v);
                        view.sync_dom(&surface);
                        surface.commit();
                    }
                }
            }
        }
    }
}

impl TestGuestView {
    async fn run_forbid_probe(&mut self) {
        let r_rpc = bus::request(
            "other/svc/rpc".into(),
            b"{}".to_vec(),
            RequestOptions {
                node: RequestNode::Local,
                allow_draining: false,
                target: None,
                timeout_ms: None,
                trace_id: None,
            },
        )
        .await
        .err()
        .unwrap_or_default();
        let r_clip = host::clipboard_write("x").err().unwrap_or_default();
        let r_state = state_set_status("x").await.err().unwrap_or_default();
        self.forbid_report = format!(
            "rpc={}|clip={}|state={}",
            short_403(&r_rpc),
            short_403(&r_clip),
            short_403(&r_state)
        );
    }

    fn mount_dom(&mut self, surface: &Surface) {
        match self.route_path.as_str() {
            "/cjk" => {
                let mut ed_style = base_style();
                ed_style.width = Dimension::Cells(8);
                ed_style.height = Dimension::Cells(1);
                ed_style.fg = Tone::Warning;
                ed_style.id = Some("editor".into());
                let editor = surface.create_input(&input_props(&self.text), &ed_style);

                let mut lbl_style = base_style();
                lbl_style.flex_grow = 1.0;
                lbl_style.fg = Tone::Warning;
                let lbl = surface.create_text(
                    "你好世界测试测试测试测试测试测试测试测试测试测试测试",
                    TextWrap::Truncate,
                    TextAlign::Left,
                    &lbl_style,
                );

                let mut row_style = base_style();
                row_style.direction = FlexDirection::Row;
                row_style.height = Dimension::Cells(1);
                row_style.bg = SurfaceTone::Chip;
                let row = surface.create_box(&row_style);
                row.append_child(&editor);
                row.append_child(&lbl);

                let mut root_style = base_style();
                root_style.bg = SurfaceTone::Chip;
                let root = surface.create_box(&root_style);
                root.append_child(&row);
                surface.set_root(&root);
                surface.focus(&editor);
                self.nodes = ScreenNodes::Cjk { editor };
            }
            "/forbid" => {
                let text = surface.create_text(
                    &self.forbid_report,
                    TextWrap::Wrap,
                    TextAlign::Left,
                    &base_style(),
                );
                let root = surface.create_box(&base_style());
                root.append_child(&text);
                surface.set_root(&root);
                self.nodes = ScreenNodes::Forbid { text };
            }
            "/modal" => {
                let line = surface.create_text(
                    &self.modal_text(),
                    TextWrap::Wrap,
                    TextAlign::Left,
                    &base_style(),
                );
                let root = surface.create_box(&base_style());
                root.append_child(&line);
                let editor = self.editing.then(|| {
                    let ed = create_editor_node(surface, &self.text);
                    root.append_child(&ed);
                    surface.focus(&ed);
                    ed
                });
                surface.set_root(&root);
                self.nodes = ScreenNodes::Modal { root, line, editor };
            }
            _ => {
                let line1 = surface.create_text(
                    &self.page_line1(),
                    TextWrap::Wrap,
                    TextAlign::Left,
                    &base_style(),
                );
                let line2 = surface.create_text(
                    &format!("mouse={}", self.last_mouse),
                    TextWrap::Wrap,
                    TextAlign::Left,
                    &base_style(),
                );
                let root = surface.create_box(&base_style());
                root.append_child(&line1);
                root.append_child(&line2);
                let editor = self.editing.then(|| {
                    let ed = create_editor_node(surface, &self.text);
                    root.append_child(&ed);
                    surface.focus(&ed);
                    ed
                });
                surface.set_root(&root);
                self.nodes = ScreenNodes::Page {
                    root,
                    line1,
                    line2,
                    editor,
                };
            }
        }
    }

    fn sync_dom(&mut self, surface: &Surface) {
        let modal_txt = self.modal_text();
        let line1_txt = self.page_line1();
        match &mut self.nodes {
            ScreenNodes::Uninitialized => self.mount_dom(surface),
            ScreenNodes::Cjk { .. } => {}
            ScreenNodes::Forbid { text } => {
                text.set_text(&self.forbid_report, TextWrap::Wrap, TextAlign::Left);
            }
            ScreenNodes::Modal { root, line, editor } => {
                line.set_text(&modal_txt, TextWrap::Wrap, TextAlign::Left);
                sync_optional_editor(surface, root, editor, self.editing, &self.text);
            }
            ScreenNodes::Page {
                root,
                line1,
                line2,
                editor,
            } => {
                line1.set_text(&line1_txt, TextWrap::Wrap, TextAlign::Left);
                line2.set_text(
                    &format!("mouse={}", self.last_mouse),
                    TextWrap::Wrap,
                    TextAlign::Left,
                );
                sync_optional_editor(surface, root, editor, self.editing, &self.text);
            }
        }
    }

    fn modal_text(&self) -> String {
        format!("MODAL params={} count={}", self.params, self.count)
    }

    fn page_line1(&self) -> String {
        format!(
            "ROUTE={} mode={} count={} topic={} text=[{}]",
            self.route_path, self.mode, self.count, self.topic_val, self.text
        )
    }

    fn sync_editor_value(&self) {
        match &self.nodes {
            ScreenNodes::Cjk { editor } => editor.set_input_value(&self.text),
            ScreenNodes::Modal {
                editor: Some(ed), ..
            }
            | ScreenNodes::Page {
                editor: Some(ed), ..
            } => ed.set_input_value(&self.text),
            _ => {}
        }
    }

    async fn on_event(&mut self, surface: &Surface, event: UiEvent) -> bool {
        let handled = match event {
            UiEvent::Mount(m) => {
                self.route_path = m.route_path.clone();
                self.params = m.params_json.unwrap_or_default();
                self.mode = match m.mode {
                    RouteMode::Page => "page",
                    RouteMode::Modal => "modal",
                    RouteMode::SplitPane => "split",
                }
                .to_string();

                match m.route_path.as_str() {
                    "/panic" => panic!("intentional guest panic"),
                    "/loop" => loop {
                        std::hint::spin_loop();
                    },
                    "/oom" => {
                        for _ in 0..64 {
                            self.oom_sink.push(vec![0xA5u8; 1024 * 1024]);
                        }
                    }
                    "/forbid" => self.run_forbid_probe().await,
                    "/cjk" => {
                        self.text = "你好".to_string();
                        self.editing = true;
                    }
                    "/ime" => {
                        self.editing = true;
                    }
                    _ => {}
                }
                if let Some(val) = state_get_status().await {
                    self.topic_val = val;
                }
                self.mount_dom(surface);
                return true;
            }
            UiEvent::Activate(params) => {
                if let Some(p) = params {
                    self.params = p;
                }
                true
            }
            UiEvent::Mouse(ev) => {
                self.last_mouse = format!("{}:{}:{},{}", ev.kind, ev.button, ev.x, ev.y);
                true
            }
            UiEvent::Change((id, value)) | UiEvent::Submit((id, value)) => {
                if id == "editor" {
                    self.text = value;
                }
                true
            }
            UiEvent::Paste(p) => {
                self.text.push_str(&p);
                self.sync_editor_value();
                true
            }
            UiEvent::Key(KeyEvent { code, .. }) => self.on_key(surface, &code).await,
            UiEvent::Resize(_)
            | UiEvent::Select(_)
            | UiEvent::ActivateItem(_)
            | UiEvent::Toggle(_) => true,
            UiEvent::Deactivate => false,
        };
        if handled {
            self.sync_dom(surface);
        }
        handled
    }

    async fn on_key(&mut self, surface: &Surface, code: &str) -> bool {
        if self.editing {
            if code == "Esc" {
                self.editing = false;
                surface.blur();
            }
            return true;
        }
        match code {
            "+" => self.count += 1,
            "i" => self.editing = true,
            "m" => {
                let _ = surface.open_modal("/modal", Some(r#"{"from":"page"}"#));
            }
            "q" if self.mode == "modal" => {
                let _ = surface.close_modal();
            }
            "M" => {
                let _ = surface.request_host_action(HostAction::OpenManager);
            }
            "Q" => {
                let _ = surface.request_host_action(HostAction::Quit);
            }
            "C" => {
                let img = host::clipboard_read_image()
                    .map(|o| o.map(|b| b.len()).unwrap_or(0))
                    .unwrap_or(999_999);
                self.text = format!("img={img}");
            }
            "b" => {
                let _ = surface.navigate("/page-b", Some(r#"{"via":"nav"}"#));
            }
            "t" => {
                let next = self.count + 1;
                self.count = next;
                let v = format!("v{next}");
                if state_set_status(&v).await.is_ok() {
                    self.topic_val = format!("\"{v}\"");
                }
                surface.toast(LogLevel::Info, "topic updated");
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
            "Esc" => return false,
            _ => {}
        }
        true
    }
}

fn create_editor_node(surface: &Surface, text: &str) -> Node {
    let mut style = base_style();
    style.height = Dimension::Cells(1);
    style.id = Some("editor".into());
    surface.create_input(&input_props(text), &style)
}

fn sync_optional_editor(
    surface: &Surface,
    root: &Node,
    slot: &mut Option<Node>,
    editing: bool,
    text: &str,
) {
    match (editing, slot.is_some()) {
        (true, false) => {
            let ed = create_editor_node(surface, text);
            root.append_child(&ed);
            surface.focus(&ed);
            *slot = Some(ed);
        }
        (false, true) => {
            if let Some(ed) = slot.take() {
                root.remove_child(&ed);
            }
        }
        _ => {}
    }
}

fn short_403(err: &str) -> &str {
    if err.contains("403") || err.starts_with("unauthorized:") || err.starts_with("forbidden:") {
        "403"
    } else {
        err
    }
}
