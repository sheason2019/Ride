//! Isomorphic `ride-std-chat` UI module (`/chat` for Tauri ESM/iframe & Ratatui).

mod chat_scroll;
mod composer;
mod help_card;
mod history;
mod inbox;
mod model;
mod row_render;
mod status_bar;
mod sub_agent_panel;
mod view;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-chat/chat-guest@0.2.0",
    generate_all,
});

use exports::ride::kernel::module_guest::Guest;
use ride::kernel::bus::ModuleContext;
use ride::kernel::sys::NodeRole;
use ride::tauri::host as tauri_host;
use ride::tauri::types::{
    I18nEntry, RenderMode, RoutePlacement as TauriPlacement, RouteSpec, TrustLevel,
};

pub struct ChatComponent;

impl Guest for ChatComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Peer {
            return Ok(());
        }
        let has_tauri = ctx.has_extension("ride:tauri@0.2.0");
        let has_ratatui = ctx.has_extension("ride:ratatui@0.2.0");
        if !has_tauri && !has_ratatui {
            return Ok(());
        }
        if has_tauri {
            tauri_host::register_topics(&["ride-std.active-agent".to_string()])?;
            tauri_host::register_route(&RouteSpec {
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
        if has_ratatui {
            mount_ratatui().await?;
        }
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
async fn mount_ratatui() -> Result<(), String> {
    use ride_tui_sdk::types::{CommandSpec, Presentation, RoutePlacement, RouteSpec};

    ride_tui_sdk::register_topics(&["ride-std.active-agent", "ride-std.pending-model"])?;
    ride_tui_sdk::register_command(&CommandSpec {
        id: "chat.open".into(),
        label: "对话：打开会话".into(),
        route_path: "/chat".into(),
        presentation: Presentation::Page,
    })?;
    let rx = ride_tui_sdk::register_route(&RouteSpec {
        path: "/chat".into(),
        label: "对话".into(),
        placement: RoutePlacement::TopBar,
        presentation: Presentation::Page,
        order: 10,
        is_default: true,
        hide_chrome: true,
    })
    .await?;
    ride_tui_sdk::spawn_local(ride_tui_sdk::run_route_stream::<view::ChatView>(rx));
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
async fn mount_ratatui() -> Result<(), String> {
    Ok(())
}

export!(ChatComponent);
