//! `wasm32-wasip2` WIT bindings and export bridge for `ride:tui-view@0.1.0`.

use std::cell::RefCell;

use crate::types::{
    CellUpdate, FramePatch, KeyEvent, MouseEvent, RouteMode, Size, ThemePalette, TuiEvent,
};
use crate::view::{TuiApp, TuiView};

wit_bindgen::generate!({
    path: "wit",
    world: "ride:tui-view/tui-module@0.1.0",
    pub_export_macro: true,
    generate_all,
});

use exports::ride::tui_view::view as wit_view;
use ride::tui_view::types as wit_types;

impl From<wit_types::RouteMode> for RouteMode {
    fn from(value: wit_types::RouteMode) -> Self {
        match value {
            wit_types::RouteMode::Page => Self::Page,
            wit_types::RouteMode::Modal => Self::Modal,
            wit_types::RouteMode::SplitPane => Self::SplitPane,
        }
    }
}

impl From<wit_types::Size> for Size {
    fn from(value: wit_types::Size) -> Self {
        Self {
            width: value.width,
            height: value.height,
        }
    }
}

impl From<wit_types::ThemePalette> for ThemePalette {
    fn from(value: wit_types::ThemePalette) -> Self {
        Self {
            bg: value.bg,
            fg: value.fg,
            muted: value.muted,
            accent: value.accent,
            error: value.error,
            warning: value.warning,
            success: value.success,
            user_fg: value.user_fg,
            assistant_fg: value.assistant_fg,
            border: value.border,
            surface_elevated: value.surface_elevated,
            card_header_bg: value.card_header_bg,
            row_focus_bg: value.row_focus_bg,
            input_bg: value.input_bg,
            chip_bg: value.chip_bg,
            cta_bg: value.cta_bg,
            cta_fg: value.cta_fg,
            fg_secondary: value.fg_secondary,
            code_bg: value.code_bg,
            code_fg: value.code_fg,
            is_light: value.is_light,
        }
    }
}

impl From<wit_types::KeyEvent> for KeyEvent {
    fn from(value: wit_types::KeyEvent) -> Self {
        Self {
            code: value.code,
            modifiers: value.modifiers,
        }
    }
}

impl From<wit_types::MouseEvent> for MouseEvent {
    fn from(value: wit_types::MouseEvent) -> Self {
        Self {
            kind: value.kind,
            button: value.button,
            x: value.x,
            y: value.y,
            modifiers: value.modifiers,
        }
    }
}

impl From<wit_view::TuiEvent> for TuiEvent {
    fn from(value: wit_view::TuiEvent) -> Self {
        match value {
            wit_view::TuiEvent::Mount((route_path, params_json, mode, size, theme)) => {
                Self::Mount {
                    route_path,
                    params_json,
                    mode: mode.into(),
                    size: size.into(),
                    theme: theme.into(),
                }
            }
            wit_view::TuiEvent::Activate(params) => Self::Activate(params),
            wit_view::TuiEvent::Deactivate => Self::Deactivate,
            wit_view::TuiEvent::ThemeChanged(theme) => Self::ThemeChanged(theme.into()),
            wit_view::TuiEvent::Resize(size) => Self::Resize(size.into()),
            wit_view::TuiEvent::Key(ev) => Self::Key(ev.into()),
            wit_view::TuiEvent::Paste(text) => Self::Paste(text),
            wit_view::TuiEvent::Mouse(ev) => Self::Mouse(ev.into()),
            wit_view::TuiEvent::StreamData((sub_id, payload_json)) => Self::StreamData {
                sub_id,
                payload_json,
            },
            wit_view::TuiEvent::TopicChanged((topic, payload_json)) => Self::TopicChanged {
                topic,
                payload_json,
            },
            wit_view::TuiEvent::Tick(ms) => Self::Tick(ms),
        }
    }
}

impl From<CellUpdate> for wit_types::CellUpdate {
    fn from(value: CellUpdate) -> Self {
        Self {
            x: value.x,
            y: value.y,
            symbol: value.symbol,
            fg: value.fg,
            bg: value.bg,
            modifiers: value.modifiers,
        }
    }
}

impl From<FramePatch> for wit_view::FramePatch {
    fn from(value: FramePatch) -> Self {
        Self {
            width: value.width,
            height: value.height,
            full_redraw: value.full_redraw,
            cursor: value.cursor,
            capturing_text_input: value.capturing_text_input,
            cells: value.cells.into_iter().map(Into::into).collect(),
        }
    }
}

pub fn dispatch_handle_event<V: TuiView>(
    slot: &RefCell<Option<TuiApp<V>>>,
    ev: wit_view::TuiEvent,
) -> Result<bool, String> {
    let mut guard = slot.borrow_mut();
    let app = guard.get_or_insert_with(TuiApp::default);
    app.handle_event(ev.into())
}

pub fn dispatch_render_frame<V: TuiView>(
    slot: &RefCell<Option<TuiApp<V>>>,
    width: u16,
    height: u16,
    force_full: bool,
) -> Result<wit_view::FramePatch, String> {
    let mut guard = slot.borrow_mut();
    let app = guard.get_or_insert_with(TuiApp::default);
    app.render_frame(width, height, force_full).map(Into::into)
}
