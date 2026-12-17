//! Isomorphic `ride-std-chat` UI module (`/chat` for Tauri ESM/iframe & declarative TUI).

mod composer;
mod dom;
mod help_card;
mod history;
mod inbox;
mod model;
mod row_render;
mod status_bar;
mod sub_agent_panel;
mod ui;
mod view;
mod virtual_list;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-chat/chat-guest@0.1.0",
    generate_all,
});

use exports::ride::kernel::module_guest::Guest;
use ride::kernel::bus::ModuleContext;
use ride::kernel::sys::NodeRole;
use ride::ratatui::host as ratatui_host;
use ride::ratatui::types::{CommandSpec, Presentation, RoutePlacement, RouteSpec};
use ride::tauri::host as tauri_host;
use ride::tauri::types::{
    I18nEntry, RenderMode, RoutePlacement as TauriPlacement, RouteSpec as TauriRouteSpec,
    TrustLevel,
};
use wit_bindgen::rt::async_support::spawn_local;

pub struct ChatComponent;

impl Guest for ChatComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Peer {
            return Ok(());
        }
        let has_tauri = ctx.has_extension("ride:tauri@0.1.2");
        let has_tui = ctx.has_extension("ride:ratatui@0.1.2");
        if !has_tauri && !has_tui {
            return Ok(());
        }
        if has_tauri {
            tauri_host::register_topics(&["ride-std.active-agent".to_string()])?;
            tauri_host::register_route(&TauriRouteSpec {
                path: "/chat".into(),
                title: "Chat".into(),
                title_i18n: vec![I18nEntry {
                    lang: "zh".into(),
                    text: "对话".into(),
                }],
                placement: TauriPlacement::Sidebar,
                icon: Some("chat".into()),
                order: 10,
                is_default: true,
                entry: "index.html".into(),
                mode: RenderMode::Iframe,
                trust: TrustLevel::Sandboxed,
            })?;
        }
        if has_tui {
            mount_tui().await?;
        }
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

async fn mount_tui() -> Result<(), String> {
    ratatui_host::register_topics(&[
        "ride-std.active-agent".to_string(),
        "ride-std.pending-model".to_string(),
    ])?;
    ratatui_host::register_command(&CommandSpec {
        id: "chat.open".into(),
        label: "对话：打开会话".into(),
        route_path: "/chat".into(),
        presentation: Presentation::Page,
    })?;
    let mut rx = ratatui_host::register_route(RouteSpec {
        path: "/chat".into(),
        label: "对话".into(),
        placement: RoutePlacement::TopBar,
        presentation: Presentation::Page,
        order: 10,
        is_default: true,
        hide_chrome: true,
    })
    .await?;
    spawn_local(async move {
        while let Some(surface) = rx.next().await {
            spawn_local(view::run_surface(surface));
        }
    });
    Ok(())
}

export!(ChatComponent);
