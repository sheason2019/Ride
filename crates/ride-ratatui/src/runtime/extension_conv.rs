//! WIT conversions and WASIp3 `StreamProducer` adapters for `ride:ratatui@0.3.0`.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use crate::types::{
    CommandSpec, HostAction, LogLevel, Presentation, RouteMode, RoutePlacement, RouteSpec, UiEvent,
};
use ride_kernel::wasm::HostState;
use tokio::sync::mpsc;
use wasmtime::StoreContextMut;
use wasmtime::component::{Destination, Resource, StreamProducer, StreamResult};

use crate::engine::dom::{CollapsibleProps, InputProps, ModalProps, VirtualListProps};
use crate::engine::style::{
    Align, BorderStyle, Dimension, FlexDirection, Justify, Spacing, Style, SurfaceTone, TextAlign,
    TextSpan, TextWrap, Tone,
};
use crate::engine::widgets::list::ListItemData;

use super::dom_host::HostSurface;
use super::extension::SurfaceSession;
use super::extension::bindings::ride::ratatui::types as wit;

pub(super) struct SurfaceStreamProducer {
    pub(super) rx: mpsc::UnboundedReceiver<Arc<SurfaceSession>>,
    pub(super) peeked: Option<Arc<SurfaceSession>>,
}

impl StreamProducer<HostState> for SurfaceStreamProducer {
    type Item = Resource<HostSurface>;
    type Buffer = Option<Resource<HostSurface>>;

    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, HostState>,
        mut dst: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let this = self.get_mut();
        let remaining = dst.remaining(&mut store)?;
        let session = match this.peeked.take() {
            Some(buffered) => buffered,
            None => match this.rx.poll_recv(cx) {
                Poll::Ready(Some(s)) => s,
                Poll::Ready(None) => return Poll::Ready(Ok(StreamResult::Dropped)),
                Poll::Pending if finish => return Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => return Poll::Pending,
            },
        };
        if remaining == Some(0) {
            this.peeked = Some(session);
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let res = store.data_mut().table_mut().push(HostSurface { session })?;
        dst.set_buffer(Some(res));
        Poll::Ready(Ok(StreamResult::Completed))
    }
}

pub(super) struct UiEventProducer {
    pub(super) rx: mpsc::UnboundedReceiver<UiEvent>,
    pub(super) peeked: Option<UiEvent>,
}

impl StreamProducer<HostState> for UiEventProducer {
    type Item = wit::UiEvent;
    type Buffer = Option<wit::UiEvent>;

    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, HostState>,
        mut dst: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let this = self.get_mut();
        let remaining = dst.remaining(&mut store)?;
        let next = match this.peeked.take() {
            Some(buffered) => buffered,
            None => match this.rx.poll_recv(cx) {
                Poll::Ready(Some(ev)) => ev,
                Poll::Ready(None) => return Poll::Ready(Ok(StreamResult::Dropped)),
                Poll::Pending if finish => return Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => return Poll::Pending,
            },
        };
        if remaining == Some(0) {
            this.peeked = Some(next);
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        dst.set_buffer(Some(to_wit_event(next)));
        Poll::Ready(Ok(StreamResult::Completed))
    }
}

pub(super) fn to_wit_event(ev: UiEvent) -> wit::UiEvent {
    match ev {
        UiEvent::Mount(m) => wit::UiEvent::Mount(wit::MountInfo {
            route_path: m.route_path,
            params_json: m.params_json,
            mode: match m.mode {
                RouteMode::Page => wit::RouteMode::Page,
                RouteMode::Modal => wit::RouteMode::Modal,
                RouteMode::SplitPane => wit::RouteMode::SplitPane,
            },
            size: wit::Size {
                width: m.size.width,
                height: m.size.height,
            },
        }),
        UiEvent::Activate(p) => wit::UiEvent::Activate(p),
        UiEvent::Deactivate => wit::UiEvent::Deactivate,
        UiEvent::Resize(s) => wit::UiEvent::Resize(wit::Size {
            width: s.width,
            height: s.height,
        }),
        UiEvent::Key(k) => wit::UiEvent::Key(wit::KeyEvent {
            code: k.code,
            modifiers: k.modifiers,
        }),
        UiEvent::Paste(s) => wit::UiEvent::Paste(s),
        UiEvent::Mouse(m) => wit::UiEvent::Mouse(wit::MouseEvent {
            kind: m.kind,
            button: m.button,
            x: m.x,
            y: m.y,
            modifiers: m.modifiers,
        }),
        UiEvent::Change { id, value } => wit::UiEvent::Change((id, value)),
        UiEvent::Submit { id, value } => wit::UiEvent::Submit((id, value)),
        UiEvent::Select { id, index } => wit::UiEvent::Select((id, index)),
        UiEvent::ActivateItem { id, index } => wit::UiEvent::ActivateItem((id, index)),
        UiEvent::Toggle { id, collapsed } => wit::UiEvent::Toggle((id, collapsed)),
        UiEvent::ViewportChanged(vr) => wit::UiEvent::ViewportChanged(wit::ViewportRange {
            id: vr.id,
            start: vr.start,
            end: vr.end,
            total: vr.total,
        }),
        UiEvent::StreamData {
            sub_id,
            payload_json,
        } => wit::UiEvent::StreamData((sub_id, payload_json)),
        UiEvent::TopicChanged {
            topic,
            payload_json,
        } => wit::UiEvent::TopicChanged((topic, payload_json)),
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

pub(super) fn from_wit_level(level: wit::LogLevel) -> LogLevel {
    match level {
        wit::LogLevel::Debug => LogLevel::Debug,
        wit::LogLevel::Info => LogLevel::Info,
        wit::LogLevel::Warn => LogLevel::Warn,
        wit::LogLevel::Error => LogLevel::Error,
    }
}

pub(super) fn from_wit_action(action: wit::HostAction) -> HostAction {
    match action {
        wit::HostAction::OpenManager => HostAction::OpenManager,
        wit::HostAction::Quit => HostAction::Quit,
    }
}

pub(super) fn from_wit_tone(t: wit::Tone) -> Tone {
    match t {
        wit::Tone::Default => Tone::Default,
        wit::Tone::Muted => Tone::Muted,
        wit::Tone::Secondary => Tone::Secondary,
        wit::Tone::Accent => Tone::Accent,
        wit::Tone::Success => Tone::Success,
        wit::Tone::Warning => Tone::Warning,
        wit::Tone::Error => Tone::Error,
        wit::Tone::User => Tone::User,
        wit::Tone::Assistant => Tone::Assistant,
        wit::Tone::Inverse => Tone::Inverse,
    }
}

pub(super) fn from_wit_surface_tone(s: wit::SurfaceTone) -> SurfaceTone {
    match s {
        wit::SurfaceTone::Transparent => SurfaceTone::Transparent,
        wit::SurfaceTone::Canvas => SurfaceTone::Canvas,
        wit::SurfaceTone::Elevated => SurfaceTone::Elevated,
        wit::SurfaceTone::Header => SurfaceTone::Header,
        wit::SurfaceTone::RowFocus => SurfaceTone::RowFocus,
        wit::SurfaceTone::Input => SurfaceTone::Input,
        wit::SurfaceTone::Chip => SurfaceTone::Chip,
        wit::SurfaceTone::Cta => SurfaceTone::Cta,
        wit::SurfaceTone::Code => SurfaceTone::Code,
        wit::SurfaceTone::Modal => SurfaceTone::Modal,
    }
}

pub(super) fn from_wit_style(s: wit::Style) -> Style {
    let (border, border_tone, border_title, shadow) = match s.border {
        Some(b) => (
            match b.style {
                wit::BorderStyle::None => BorderStyle::None,
                wit::BorderStyle::Plain => BorderStyle::Plain,
                wit::BorderStyle::Rounded => BorderStyle::Rounded,
                wit::BorderStyle::Double => BorderStyle::Double,
                wit::BorderStyle::Thick => BorderStyle::Thick,
            },
            from_wit_tone(b.tone),
            b.title,
            b.shadow,
        ),
        None => (BorderStyle::None, Tone::Muted, None, false),
    };
    Style {
        direction: match s.direction {
            wit::FlexDirection::Row => FlexDirection::Row,
            wit::FlexDirection::Column => FlexDirection::Column,
        },
        flex_grow: s.flex_grow,
        width: match s.width {
            wit::Dimension::Auto => Dimension::Auto,
            wit::Dimension::Cells(c) => Dimension::Cells(c),
            wit::Dimension::Percent(p) => Dimension::Percent(p),
        },
        height: match s.height {
            wit::Dimension::Auto => Dimension::Auto,
            wit::Dimension::Cells(c) => Dimension::Cells(c),
            wit::Dimension::Percent(p) => Dimension::Percent(p),
        },
        max_width: s.max_width,
        gap: s.gap,
        padding: Spacing {
            top: s.padding.top,
            right: s.padding.right,
            bottom: s.padding.bottom,
            left: s.padding.left,
        },
        align_items: match s.align_items {
            wit::Align::Start => Align::Start,
            wit::Align::Center => Align::Center,
            wit::Align::End => Align::End,
            wit::Align::Stretch => Align::Stretch,
        },
        justify_content: match s.justify_content {
            wit::Justify::Start => Justify::Start,
            wit::Justify::Center => Justify::Center,
            wit::Justify::End => Justify::End,
            wit::Justify::SpaceBetween => Justify::SpaceBetween,
            wit::Justify::SpaceAround => Justify::SpaceAround,
        },
        border,
        border_tone,
        border_title,
        shadow,
        fg: from_wit_tone(s.fg),
        bg: from_wit_surface_tone(s.bg),
        bold: s.bold,
        id: s.id,
        ..Style::default()
    }
}

pub(super) fn from_wit_wrap(w: wit::TextWrap) -> TextWrap {
    match w {
        wit::TextWrap::Wrap => TextWrap::Wrap,
        wit::TextWrap::NoWrap => TextWrap::NoWrap,
        wit::TextWrap::Truncate => TextWrap::Truncate,
    }
}

pub(super) fn from_wit_align_t(a: wit::TextAlign) -> TextAlign {
    match a {
        wit::TextAlign::Left => TextAlign::Left,
        wit::TextAlign::Center => TextAlign::Center,
        wit::TextAlign::Right => TextAlign::Right,
    }
}

pub(super) fn from_wit_span(s: wit::TextSpan) -> TextSpan {
    TextSpan {
        text: s.text,
        fg: from_wit_tone(s.fg),
        bg: from_wit_surface_tone(s.bg),
        bold: s.bold,
        italic: s.italic,
        dim: s.dim,
        underline: s.underline,
    }
}

pub(super) fn from_wit_input(p: wit::InputProps) -> InputProps {
    InputProps {
        value: p.value,
        placeholder: p.placeholder,
        multiline: p.multiline,
        max_lines: p.max_lines,
        submit_on_enter: p.submit_on_enter,
        password: p.password,
        intercept_keys: p.intercept_keys,
    }
}

pub(super) fn from_wit_list_item(i: wit::ListItem) -> ListItemData {
    ListItemData {
        id: i.id,
        label: i.label,
        subtitle: i.subtitle,
        badge: i.badge,
        badge_tone: from_wit_tone(i.badge_tone),
        disabled: i.disabled,
    }
}

pub(super) fn from_wit_vlist(p: wit::VirtualListProps) -> VirtualListProps {
    VirtualListProps {
        total_count: p.total_count,
        estimated_item_height: p.estimated_item_height,
        stick_to_bottom: p.stick_to_bottom,
        overscan: p.overscan,
    }
}

pub(super) fn from_wit_collapsible(p: wit::CollapsibleProps) -> CollapsibleProps {
    CollapsibleProps {
        header: p.header,
        summary: p.summary,
        badge: p.badge,
        badge_tone: from_wit_tone(p.badge_tone),
        collapsed: p.collapsed,
    }
}

pub(super) fn from_wit_modal(p: wit::ModalProps) -> ModalProps {
    ModalProps {
        title: p.title,
        subtitle: p.subtitle,
        width_pct: p.width_pct,
        height_pct: p.height_pct,
        dismissible: p.dismissible,
    }
}
