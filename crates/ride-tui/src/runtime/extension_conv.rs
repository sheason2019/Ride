//! WIT conversions and `StreamProducer` adapter for `ride:ratatui@0.2.0`.

use std::pin::Pin;
use std::task::{Context, Poll};

use ride_kernel::wasm::HostState;
use ride_tui_sdk::types::{
    CellUpdate, CommandSpec, FramePatch, Presentation, RouteMode, RoutePlacement, RouteSpec,
    ThemePalette, TuiEvent,
};
use tokio::sync::mpsc;
use wasmtime::StoreContextMut;
use wasmtime::component::{Destination, StreamProducer, StreamResult};

use super::extension::bindings::ride::ratatui::types as wit;

pub(super) struct ViewMessageProducer {
    pub(super) rx: mpsc::UnboundedReceiver<wit::ViewMessage>,
    pub(super) peeked: Option<wit::ViewMessage>,
}

impl StreamProducer<HostState> for ViewMessageProducer {
    type Item = wit::ViewMessage;
    type Buffer = Option<wit::ViewMessage>;

    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, HostState>,
        mut dst: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let this = self.get_mut();
        let next = match this.peeked.take() {
            Some(buffered) => buffered,
            None => match this.rx.poll_recv(cx) {
                Poll::Pending => {
                    return Poll::Ready(Ok(StreamResult::Cancelled)).filter_if(finish);
                }
                Poll::Ready(None) => return Poll::Ready(Ok(StreamResult::Dropped)),
                Poll::Ready(Some(msg)) => msg,
            },
        };
        if dst.remaining(&mut store)? == Some(0) {
            this.peeked = Some(next);
        } else {
            dst.set_buffer(Some(next));
        }
        Poll::Ready(Ok(StreamResult::Completed))
    }
}

trait PendingPollExt {
    fn filter_if(self, finish: bool) -> Self;
}

impl PendingPollExt for Poll<wasmtime::Result<StreamResult>> {
    fn filter_if(self, finish: bool) -> Self {
        if finish { self } else { Poll::Pending }
    }
}

pub(super) fn to_wit_palette(p: ThemePalette) -> wit::ThemePalette {
    let ThemePalette {
        bg,
        fg,
        muted,
        accent,
        error,
        warning,
        success,
        user_fg,
        assistant_fg,
        border,
        surface_elevated,
        card_header_bg,
        row_focus_bg,
        input_bg,
        chip_bg,
        cta_bg,
        cta_fg,
        fg_secondary,
        code_bg,
        code_fg,
        is_light,
    } = p;
    wit::ThemePalette {
        bg,
        fg,
        muted,
        accent,
        error,
        warning,
        success,
        user_fg,
        assistant_fg,
        border,
        surface_elevated,
        card_header_bg,
        row_focus_bg,
        input_bg,
        chip_bg,
        cta_bg,
        cta_fg,
        fg_secondary,
        code_bg,
        code_fg,
        is_light,
    }
}

pub(super) fn to_wit_event(ev: TuiEvent) -> wit::TuiEvent {
    match ev {
        TuiEvent::Mount {
            route_path,
            params_json,
            mode,
            size,
            theme,
        } => wit::TuiEvent::Mount((
            route_path,
            params_json,
            match mode {
                RouteMode::Page => wit::RouteMode::Page,
                RouteMode::Modal => wit::RouteMode::Modal,
                RouteMode::SplitPane => wit::RouteMode::SplitPane,
            },
            wit::Size {
                width: size.width,
                height: size.height,
            },
            to_wit_palette(theme),
        )),
        TuiEvent::Activate(p) => wit::TuiEvent::Activate(p),
        TuiEvent::Deactivate => wit::TuiEvent::Deactivate,
        TuiEvent::ThemeChanged(p) => wit::TuiEvent::ThemeChanged(to_wit_palette(p)),
        TuiEvent::Resize(s) => wit::TuiEvent::Resize(wit::Size {
            width: s.width,
            height: s.height,
        }),
        TuiEvent::Key(k) => wit::TuiEvent::Key(wit::KeyEvent {
            code: k.code,
            modifiers: k.modifiers,
        }),
        TuiEvent::Paste(s) => wit::TuiEvent::Paste(s),
        TuiEvent::Mouse(m) => wit::TuiEvent::Mouse(wit::MouseEvent {
            kind: m.kind,
            button: m.button,
            x: m.x,
            y: m.y,
            modifiers: m.modifiers,
        }),
        TuiEvent::StreamData {
            sub_id,
            payload_json,
        } => wit::TuiEvent::StreamData((sub_id, payload_json)),
        TuiEvent::TopicChanged {
            topic,
            payload_json,
        } => wit::TuiEvent::TopicChanged((topic, payload_json)),
        TuiEvent::Tick(ms) => wit::TuiEvent::Tick(ms),
    }
}

pub(super) fn from_wit_patch(p: wit::FramePatch) -> FramePatch {
    FramePatch {
        width: p.width,
        height: p.height,
        full_redraw: p.full_redraw,
        cursor: p.cursor,
        capturing_text_input: p.capturing_text_input,
        cells: p
            .cells
            .into_iter()
            .map(|c| CellUpdate {
                x: c.x,
                y: c.y,
                symbol: c.symbol,
                fg: c.fg,
                bg: c.bg,
                modifiers: c.modifiers,
            })
            .collect(),
    }
}

pub(super) fn from_wit_route_spec(spec: wit::RouteSpec) -> RouteSpec {
    RouteSpec {
        path: spec.path,
        label: spec.label,
        placement: match spec.placement {
            wit::RoutePlacement::TopBar => RoutePlacement::TopBar,
            wit::RoutePlacement::Hidden => RoutePlacement::Hidden,
        },
        presentation: match spec.presentation {
            wit::Presentation::Page => Presentation::Page,
            wit::Presentation::Modal => Presentation::Modal,
        },
        order: spec.order,
        is_default: spec.is_default,
        hide_chrome: spec.hide_chrome,
    }
}

pub(super) fn from_wit_command_spec(spec: wit::CommandSpec) -> CommandSpec {
    CommandSpec {
        id: spec.id,
        label: spec.label,
        route_path: spec.route_path,
        presentation: match spec.presentation {
            wit::Presentation::Page => Presentation::Page,
            wit::Presentation::Modal => Presentation::Modal,
        },
    }
}
