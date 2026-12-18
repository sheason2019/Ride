//! Thin local helpers over generated `ride:ratatui@0.1.2` WIT bindings for `ride-std-chat`.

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

pub fn span(text: &str, fg: Tone, bold: bool) -> TextSpan {
    TextSpan {
        text: text.to_string(),
        fg,
        bg: SurfaceTone::Transparent,
        bold,
        italic: false,
        dim: false,
        underline: false,
    }
}

pub fn span_bold(text: &str, fg: Tone) -> TextSpan {
    span(text, fg, true)
}

pub fn parse_opt_string(payload_json: &str) -> Option<String> {
    serde_json::from_str::<Option<String>>(payload_json)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
}

pub fn modal_list_frame(
    surface: &Surface,
    title_text: &str,
    list_id: &str,
    empty_text: &str,
) -> (Node, Node, Node, Node) {
    let bg = SurfaceTone::Elevated;
    let mut root_s = col();
    root_s.bg = bg;
    root_s.flex_grow = 1.0;
    let root = surface.create_box(&root_s);

    let mut hdr_s = row();
    hdr_s.bg = bg;
    hdr_s.justify_content = Justify::SpaceBetween;
    hdr_s.padding = pad(1, 0);
    let header = surface.create_box(&hdr_s);

    let mut tl_s = col();
    tl_s.fg = Tone::Accent;
    tl_s.bold = true;
    let title_left = surface.create_text(title_text, TextWrap::Truncate, TextAlign::Left, &tl_s);

    let title_right = text(surface, "", Tone::Muted);
    header.append_child(&title_left);
    header.append_child(&title_right);

    let mut list_s = col();
    list_s.bg = bg;
    list_s.flex_grow = 1.0;
    list_s.padding = pad(1, 0);
    list_s.id = Some(list_id.into());
    let list = surface.create_list(&[], None, Some(empty_text), &list_s);

    root.append_child(&header);
    root.append_child(&list);
    (root, title_left, title_right, list)
}

pub fn rpc_json<Req: Serialize, Resp: DeserializeOwned>(
    target: &str,
    req: &Req,
) -> Result<Resp, String> {
    let raw = serde_json::to_string(req).map_err(|e| e.to_string())?;
    let out = host::rpc_call(target, "host/kernel#module/rpc", &raw)?;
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
