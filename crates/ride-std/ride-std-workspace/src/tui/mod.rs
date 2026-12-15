//! Ratatui TUI registration and stream runners for `ride-std-workspace`
//! (`/workspace` and `/models`).

mod models;
mod workspace;

#[cfg(target_arch = "wasm32")]
pub(crate) async fn mount_ratatui() -> Result<(), String> {
    use ride_tui_sdk::types::{CommandSpec, Presentation, RoutePlacement, RouteSpec};

    ride_tui_sdk::register_topics(&["ride-std.active-agent", "ride-std.pending-model"])?;

    ride_tui_sdk::register_command(&CommandSpec {
        id: "workspace.switch_agent".into(),
        label: "切换 Agent".into(),
        route_path: "/workspace".into(),
        presentation: Presentation::Modal,
    })?;
    let rx_workspace = ride_tui_sdk::register_route(&RouteSpec {
        path: "/workspace".into(),
        label: "工作区".into(),
        placement: RoutePlacement::TopBar,
        presentation: Presentation::Page,
        order: 20,
        is_default: false,
        hide_chrome: true,
    })
    .await?;
    ride_tui_sdk::spawn_local(ride_tui_sdk::run_route_stream::<
        workspace::view::WorkspaceView,
    >(rx_workspace));

    ride_tui_sdk::register_command(&CommandSpec {
        id: "models.select".into(),
        label: "选择模型".into(),
        route_path: "/models".into(),
        presentation: Presentation::Modal,
    })?;
    let rx_models = ride_tui_sdk::register_route(&RouteSpec {
        path: "/models".into(),
        label: "模型".into(),
        placement: RoutePlacement::TopBar,
        presentation: Presentation::Page,
        order: 30,
        is_default: false,
        hide_chrome: false,
    })
    .await?;
    ride_tui_sdk::spawn_local(ride_tui_sdk::run_route_stream::<models::view::ModelsView>(
        rx_models,
    ));

    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn mount_ratatui() -> Result<(), String> {
    Ok(())
}
