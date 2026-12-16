//! Pure WIT `ride:ratatui@0.3.0` registration and shared helpers for
//! `ride-std-workspace` (`/workspace` and `/models`).

mod models;
mod workspace;

use serde::{Serialize, de::DeserializeOwned};
use wit_bindgen::rt::async_support::spawn_local;

use crate::ride::ratatui::dom::Surface;
use crate::ride::ratatui::host;
use crate::ride::ratatui::types::{
    Align, CommandSpec, Dimension, FlexDirection, Justify, Overflow, Presentation, RoutePlacement,
    RouteSpec, Spacing, Style, SurfaceTone, Tone,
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

pub(super) fn box_style(direction: FlexDirection) -> Style {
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

pub(super) fn pad_hv(h: u16, v: u16) -> Spacing {
    Spacing {
        top: v,
        right: h,
        bottom: v,
        left: h,
    }
}

pub(super) fn rpc_json<Req: Serialize, Resp: DeserializeOwned>(
    bundle: &str,
    module: &str,
    req: &Req,
) -> Result<Resp, String> {
    let raw = serde_json::to_string(req).map_err(|e| e.to_string())?;
    let out = host::rpc_call(bundle, module, "kernel::module_rpc", &raw)?;
    serde_json::from_str(&out).map_err(|e| e.to_string())
}

pub(super) fn topic_set_json<T: Serialize>(surface: &Surface, topic: &str, value: &T) {
    if let Ok(raw) = serde_json::to_string(value) {
        let _ = surface.topic_set(topic, &raw);
    }
}
