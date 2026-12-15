//! Ratatui TUI registration and stream runner for `ride-std-persona` (`/persona`).

mod editor_pane;
mod model;
mod view;

#[cfg(target_arch = "wasm32")]
pub(crate) async fn mount_ratatui() -> Result<(), String> {
    use ride_tui_sdk::types::{CommandSpec, Presentation, RoutePlacement, RouteSpec};

    ride_tui_sdk::register_command(&CommandSpec {
        id: "persona.manage".into(),
        label: "管理人设".into(),
        route_path: "/persona".into(),
        presentation: Presentation::Modal,
    })?;
    let rx = ride_tui_sdk::register_route(&RouteSpec {
        path: "/persona".into(),
        label: "人设".into(),
        placement: RoutePlacement::TopBar,
        presentation: Presentation::Page,
        order: 40,
        is_default: false,
        hide_chrome: false,
    })
    .await?;
    ride_tui_sdk::register_topics(&["ride-std.active-agent"])?;
    ride_tui_sdk::spawn_local(ride_tui_sdk::run_route_stream::<view::PersonaView>(rx));
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn mount_ratatui() -> Result<(), String> {
    Ok(())
}
