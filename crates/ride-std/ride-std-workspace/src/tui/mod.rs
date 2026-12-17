//! Pure WIT `ride:ratatui@0.1.2` registration and shared helpers for
//! `ride-std-workspace` (`/workspace` and `/models`).

mod models;
mod workspace;

use serde::{Serialize, de::DeserializeOwned};
use wit_bindgen::rt::async_support::spawn_local;

use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::host;
use crate::ride::ratatui::types::{
    Align, CommandSpec, Dimension, FlexDirection, Justify, Overflow, Presentation, RoutePlacement,
    RouteSpec, Spacing, Style, SurfaceTone, TextAlign, TextWrap, Tone,
};

pub(crate) async fn mount_tui() -> Result<(), String> {
    host::register_topics(&[
        "ride-std.active-agent".to_string(),
        "ride-std.pending-model".to_string(),
    ])?;

    host::register_command(&CommandSpec {
        id: "workspace.switch_agent".into(),
        label: "切换 Agent".into(),
        route_path: "/workspace".into(),
        presentation: Presentation::Modal,
    })?;
    let mut rx_workspace = host::register_route(RouteSpec {
        path: "/workspace".into(),
        label: "工作区".into(),
        placement: RoutePlacement::TopBar,
        presentation: Presentation::Page,
        order: 20,
        is_default: false,
        hide_chrome: true,
    })
    .await?;
    spawn_local(async move {
        while let Some(surface) = rx_workspace.next().await {
            spawn_local(workspace::view::run_surface(surface));
        }
    });

    host::register_command(&CommandSpec {
        id: "models.select".into(),
        label: "选择模型".into(),
        route_path: "/models".into(),
        presentation: Presentation::Modal,
    })?;
    let mut rx_models = host::register_route(RouteSpec {
        path: "/models".into(),
        label: "模型".into(),
        placement: RoutePlacement::TopBar,
        presentation: Presentation::Page,
        order: 30,
        is_default: false,
        hide_chrome: false,
    })
    .await?;
    spawn_local(async move {
        while let Some(surface) = rx_models.next().await {
            spawn_local(models::view::run_surface(surface));
        }
    });

    Ok(())
}

pub(super) fn parse_opt_string(payload_json: &str) -> Option<String> {
    serde_json::from_str::<Option<String>>(payload_json)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
}

pub(super) fn box_style_bg(direction: FlexDirection, bg: SurfaceTone) -> Style {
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
        bg,
        bold: false,
        overflow: Overflow::Visible,
        id: None,
    }
}

pub(super) fn box_style(direction: FlexDirection) -> Style {
    box_style_bg(direction, SurfaceTone::Transparent)
}

pub(super) fn mount_list_frame(
    surface: &Surface,
    bg: SurfaceTone,
    title_text: &str,
    list_id: &str,
    empty_text: &str,
) -> (Node, Node, Node, Node, Node) {
    let mut root_s = box_style_bg(FlexDirection::Column, bg);
    root_s.flex_grow = 1.0;
    let root = surface.create_box(&root_s);

    let mut hdr_s = box_style_bg(FlexDirection::Row, bg);
    hdr_s.justify_content = Justify::SpaceBetween;
    hdr_s.padding = pad_hv(1, 0);
    let header = surface.create_box(&hdr_s);

    let mut tl_s = box_style(FlexDirection::Column);
    tl_s.fg = Tone::Accent;
    tl_s.bold = true;
    let title_left = surface.create_text(title_text, TextWrap::Truncate, TextAlign::Left, &tl_s);

    let mut tr_s = box_style(FlexDirection::Column);
    tr_s.fg = Tone::Muted;
    let title_right = surface.create_text("", TextWrap::Wrap, TextAlign::Left, &tr_s);

    header.append_child(&title_left);
    header.append_child(&title_right);

    let mut list_s = box_style_bg(FlexDirection::Column, bg);
    list_s.flex_grow = 1.0;
    list_s.padding = pad_hv(1, 0);
    list_s.id = Some(list_id.into());
    let list = surface.create_list(&[], None, Some(empty_text), &list_s);

    root.append_child(&header);
    root.append_child(&list);
    (root, header, title_left, title_right, list)
}

pub(super) fn apply_list_frame_bg(
    root: &Node,
    header: &Node,
    list: &Node,
    list_id: &str,
    bg: SurfaceTone,
) {
    let mut root_s = box_style_bg(FlexDirection::Column, bg);
    root_s.flex_grow = 1.0;
    root.set_style(&root_s);

    let mut hdr_s = box_style_bg(FlexDirection::Row, bg);
    hdr_s.justify_content = Justify::SpaceBetween;
    hdr_s.padding = pad_hv(1, 0);
    header.set_style(&hdr_s);

    let mut list_s = box_style_bg(FlexDirection::Column, bg);
    list_s.flex_grow = 1.0;
    list_s.padding = pad_hv(1, 0);
    list_s.id = Some(list_id.into());
    list.set_style(&list_s);
}

pub(super) fn pad_hv(h: u16, v: u16) -> Spacing {
    Spacing {
        top: v,
        right: h,
        bottom: v,
        left: h,
    }
}

pub(super) fn rpc_json<Req: Serialize, Resp: DeserializeOwned>(
    target: &str,
    req: &Req,
) -> Result<Resp, String> {
    let raw = serde_json::to_string(req).map_err(|e| e.to_string())?;
    let out = host::rpc_call(target, "host/kernel#module/rpc", &raw)?;
    serde_json::from_str(&out).map_err(|e| e.to_string())
}

pub(super) fn topic_set_json<T: Serialize>(surface: &Surface, topic: &str, value: &T) {
    if let Ok(raw) = serde_json::to_string(value) {
        let _ = surface.topic_set(topic, &raw);
    }
}
