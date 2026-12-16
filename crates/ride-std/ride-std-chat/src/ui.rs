//! Thin local helpers over generated `ride:ratatui@0.3.0` WIT bindings for `ride-std-chat`.

use serde::{Serialize, de::DeserializeOwned};

use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::host;
use crate::ride::ratatui::types::{
    Align, BorderStyle, BoxBorder, Dimension, FlexDirection, Justify, Overflow, Spacing, Style,
    SurfaceTone, TextAlign, TextSpan, TextWrap, Tone,
};

pub fn style(direction: FlexDirection) -> Style {
    Style {
        direction,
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

pub fn col() -> Style {
    style(FlexDirection::Column)
}

pub fn row() -> Style {
    style(FlexDirection::Row)
}

pub fn pad(h: u16, v: u16) -> Spacing {
    Spacing {
        top: v,
        right: h,
        bottom: v,
        left: h,
    }
}

pub fn rounded_border(tone: Tone) -> BoxBorder {
    BoxBorder {
        style: BorderStyle::Rounded,
        tone,
        title: None,
        shadow: false,
    }
}

pub fn text(surface: &Surface, content: &str, fg: Tone) -> Node {
    let mut s = col();
    s.fg = fg;
    surface.create_text(content, TextWrap::Wrap, TextAlign::Left, &s)
}

pub fn text_trunc(surface: &Surface, content: &str, fg: Tone) -> Node {
    let mut s = col();
    s.fg = fg;
    surface.create_text(content, TextWrap::Truncate, TextAlign::Left, &s)
}

pub fn span_bold(text: &str, fg: Tone) -> TextSpan {
    TextSpan {
        text: text.to_string(),
        fg,
        bg: SurfaceTone::Transparent,
        bold: true,
        italic: false,
        dim: false,
        underline: false,
    }
}

pub fn rpc_json<Req: Serialize, Resp: DeserializeOwned>(
    bundle: &str,
    module: &str,
    req: &Req,
) -> Result<Resp, String> {
    let raw = serde_json::to_string(req).map_err(|e| e.to_string())?;
    let out = host::rpc_call(bundle, module, "kernel::module_rpc", &raw)?;
    serde_json::from_str(&out).map_err(|e| e.to_string())
}

pub fn topic_set_json<T: Serialize>(
    surface: &Surface,
    topic: &str,
    payload: &T,
) -> Result<(), String> {
    let raw = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    surface.topic_set(topic, &raw)
}
