//! WIT `ride:ratatui@0.2.0` guest bindings, thread-local active `view_id` scope,
//! route stream runner, and pure-Rust type conversions for `wasm32` guests.

#[cfg(target_arch = "wasm32")]
mod guest_impl {
    use std::cell::Cell;
    use std::collections::HashMap;

    use crate::types::{
        CellUpdate, CommandSpec, FramePatch, KeyEvent, MouseEvent, Presentation, RouteMode,
        RoutePlacement, RouteSpec, Size, ThemePalette, TuiEvent,
    };
    use crate::view::{TuiApp, TuiView};

    pub mod bindings {
        wit_bindgen::generate!({
            path: "wit",
            world: "ratatui-host",
            generate_all,
        });
    }

    use bindings::ride::ratatui::host as wit_host;
    use bindings::ride::ratatui::types as wit;

    std::thread_local! {
        static ACTIVE_VIEW_ID: Cell<u64> = const { Cell::new(0) };
    }

    struct ViewIdGuard(u64);

    impl ViewIdGuard {
        fn enter(view_id: u64) -> Self {
            let prev = ACTIVE_VIEW_ID.with(|cell| cell.replace(view_id));
            Self(prev)
        }
    }

    impl Drop for ViewIdGuard {
        fn drop(&mut self) {
            ACTIVE_VIEW_ID.with(|cell| cell.set(self.0));
        }
    }

    pub fn active_view_id() -> u64 {
        ACTIVE_VIEW_ID.with(Cell::get)
    }

    fn from_wit_palette(p: wit::ThemePalette) -> ThemePalette {
        ThemePalette {
            bg: p.bg,
            fg: p.fg,
            muted: p.muted,
            accent: p.accent,
            error: p.error,
            warning: p.warning,
            success: p.success,
            user_fg: p.user_fg,
            assistant_fg: p.assistant_fg,
            border: p.border,
            surface_elevated: p.surface_elevated,
            card_header_bg: p.card_header_bg,
            row_focus_bg: p.row_focus_bg,
            input_bg: p.input_bg,
            chip_bg: p.chip_bg,
            cta_bg: p.cta_bg,
            cta_fg: p.cta_fg,
            fg_secondary: p.fg_secondary,
            code_bg: p.code_bg,
            code_fg: p.code_fg,
            is_light: p.is_light,
        }
    }

    fn from_wit_event(ev: wit::TuiEvent) -> TuiEvent {
        match ev {
            wit::TuiEvent::Mount((route_path, params_json, mode, size, theme)) => TuiEvent::Mount {
                route_path,
                params_json,
                mode: match mode {
                    wit::RouteMode::Page => RouteMode::Page,
                    wit::RouteMode::Modal => RouteMode::Modal,
                    wit::RouteMode::SplitPane => RouteMode::SplitPane,
                },
                size: Size {
                    width: size.width,
                    height: size.height,
                },
                theme: from_wit_palette(theme),
            },
            wit::TuiEvent::Activate(p) => TuiEvent::Activate(p),
            wit::TuiEvent::Deactivate => TuiEvent::Deactivate,
            wit::TuiEvent::ThemeChanged(p) => TuiEvent::ThemeChanged(from_wit_palette(p)),
            wit::TuiEvent::Resize(s) => TuiEvent::Resize(Size {
                width: s.width,
                height: s.height,
            }),
            wit::TuiEvent::Key(k) => TuiEvent::Key(KeyEvent {
                code: k.code,
                modifiers: k.modifiers,
            }),
            wit::TuiEvent::Paste(s) => TuiEvent::Paste(s),
            wit::TuiEvent::Mouse(m) => TuiEvent::Mouse(MouseEvent {
                kind: m.kind,
                button: m.button,
                x: m.x,
                y: m.y,
                modifiers: m.modifiers,
            }),
            wit::TuiEvent::StreamData((sub_id, payload_json)) => TuiEvent::StreamData {
                sub_id,
                payload_json,
            },
            wit::TuiEvent::TopicChanged((topic, payload_json)) => TuiEvent::TopicChanged {
                topic,
                payload_json,
            },
            wit::TuiEvent::Tick(ms) => TuiEvent::Tick(ms),
        }
    }

    fn to_wit_cell(c: CellUpdate) -> wit::CellUpdate {
        wit::CellUpdate {
            x: c.x,
            y: c.y,
            symbol: c.symbol,
            fg: c.fg,
            bg: c.bg,
            modifiers: c.modifiers,
        }
    }

    fn to_wit_patch(p: FramePatch) -> wit::FramePatch {
        wit::FramePatch {
            width: p.width,
            height: p.height,
            full_redraw: p.full_redraw,
            cursor: p.cursor,
            capturing_text_input: p.capturing_text_input,
            cells: p.cells.into_iter().map(to_wit_cell).collect(),
        }
    }

    fn to_wit_route_spec(spec: &RouteSpec) -> wit::RouteSpec {
        wit::RouteSpec {
            path: spec.path.clone(),
            label: spec.label.clone(),
            placement: match spec.placement {
                RoutePlacement::TopBar => wit::RoutePlacement::TopBar,
                RoutePlacement::Hidden => wit::RoutePlacement::Hidden,
            },
            presentation: match spec.presentation {
                Presentation::Page => wit::Presentation::Page,
                Presentation::Modal => wit::Presentation::Modal,
            },
            order: spec.order,
            is_default: spec.is_default,
            hide_chrome: spec.hide_chrome,
        }
    }

    fn to_wit_command_spec(spec: &CommandSpec) -> wit::CommandSpec {
        wit::CommandSpec {
            id: spec.id.clone(),
            label: spec.label.clone(),
            route_path: spec.route_path.clone(),
            presentation: match spec.presentation {
                Presentation::Page => wit::Presentation::Page,
                Presentation::Modal => wit::Presentation::Modal,
            },
        }
    }

    pub async fn register_route(
        spec: &RouteSpec,
    ) -> Result<wit_bindgen::StreamReader<wit::ViewMessage>, String> {
        wit_host::register_route(to_wit_route_spec(spec)).await
    }

    pub fn register_command(spec: &CommandSpec) -> Result<(), String> {
        wit_host::register_command(&to_wit_command_spec(spec))
    }

    pub fn register_topics(topics: &[&str]) -> Result<(), String> {
        let list: Vec<String> = topics.iter().map(|s| (*s).to_string()).collect();
        wit_host::register_topics(&list)
    }

    /// Drives a `stream<view-message>` returned by `register_route`, creating a
    /// fresh `TuiView` instance for each `view_id` mounted by the host.
    pub async fn run_route_stream<V: TuiView + Default>(
        mut stream: wit_bindgen::StreamReader<wit::ViewMessage>,
    ) {
        let mut views: HashMap<u64, TuiApp<V>> = HashMap::new();
        while let Some(msg) = stream.next().await {
            match msg {
                wit::ViewMessage::Event(req) => {
                    let _guard = ViewIdGuard::enter(req.view_id);
                    let app = views.entry(req.view_id).or_default();
                    let res = app.handle_event(from_wit_event(req.event));
                    wit_host::reply_event(
                        req.view_id,
                        res.as_ref().map(|b| *b).map_err(String::as_str),
                    );
                }
                wit::ViewMessage::Render(req) => {
                    let _guard = ViewIdGuard::enter(req.view_id);
                    let app = views.entry(req.view_id).or_default();
                    let res = app
                        .render_frame(req.width, req.height, req.force_full)
                        .map(to_wit_patch);
                    wit_host::reply_frame(req.view_id, res.as_ref().map_err(String::as_str));
                }
                wit::ViewMessage::Close(view_id) => {
                    views.remove(&view_id);
                }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) use guest_impl::bindings::ride::ratatui as wit_host_bindings;
#[cfg(target_arch = "wasm32")]
pub use guest_impl::{
    active_view_id, register_command, register_route, register_topics, run_route_stream,
};

#[cfg(not(target_arch = "wasm32"))]
pub fn active_view_id() -> u64 {
    0
}

#[cfg(not(target_arch = "wasm32"))]
pub fn register_command(_spec: &crate::types::CommandSpec) -> Result<(), String> {
    Err("register_command is only available inside WASM guest modules".into())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn register_topics(_topics: &[&str]) -> Result<(), String> {
    Err("register_topics is only available inside WASM guest modules".into())
}
