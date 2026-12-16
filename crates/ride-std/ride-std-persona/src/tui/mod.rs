//! Pure WIT `ride:ratatui@0.3.0` TUI registration and runner for
//! `ride-std-persona` (`/persona`).

mod model;
mod view;

use wit_bindgen::rt::async_support::spawn_local;

use crate::ride::ratatui::host;
use crate::ride::ratatui::types::{
    Align, BorderStyle, BoxBorder, CommandSpec, Dimension, FlexDirection, Justify, Overflow,
    Presentation, RoutePlacement, RouteSpec, Spacing, Style, SurfaceTone, Tone,
};

pub(crate) async fn mount_tui() -> Result<(), String> {
    host::register_command(&CommandSpec {
        id: "persona.manage".into(),
        label: "管理人设".into(),
        route_path: "/persona".into(),
        presentation: Presentation::Modal,
    })?;
    let mut rx = host::register_route(RouteSpec {
        path: "/persona".into(),
        label: "人设".into(),
        placement: RoutePlacement::TopBar,
        presentation: Presentation::Page,
        order: 40,
        is_default: false,
        hide_chrome: false,
    })
    .await?;
    host::register_topics(&["ride-std.active-agent".to_string()])?;
    spawn_local(async move {
        while let Some(surface) = rx.next().await {
            spawn_local(view::run_surface(surface));
        }
    });
    Ok(())
}

pub(super) fn ui_style(dir: FlexDirection) -> Style {
    Style {
        direction: dir,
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

pub(super) fn rounded_border(tone: Tone) -> BoxBorder {
    BoxBorder {
        style: BorderStyle::Rounded,
        tone,
        title: None,
        shadow: false,
    }
}
