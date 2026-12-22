//! Isomorphic `ride-std-chat` UI module (`/chat` for Tauri ESM/iframe & declarative TUI).

mod agents_modal;
mod composer;
mod config_modal;
mod config_modal_tree;
mod config_schema;
mod dom;
mod help_card;
mod history;
mod inbox;
mod model;
mod models_modal;
mod panel_slot;
mod pending_model;
mod row_render;
mod state;
mod status_bar;
mod ui;
mod view;
mod view_actions;
mod virtual_list;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-chat/chat-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

use exports::ride::kernel::module_guest::Guest;
use ride::kernel::bus::ModuleContext;
use ride::kernel::sys::NodeRole;
use ride::ratatui::host as ratatui_host;
use ride::ratatui::types::{CommandSpec, Presentation, RoutePlacement, RouteSpec};
use ride::tauri::host as tauri_host;
use ride::tauri::types::{
    I18nEntry, RoutePlacement as TauriPlacement, RouteSpec as TauriRouteSpec, WebSource,
};
use wit_bindgen::rt::async_support::spawn_local;

pub struct ChatComponent;

impl Guest for ChatComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role == NodeRole::Center {
            return config_schema::start_center(ctx).await;
        }
        let has_tauri = ctx.has_extension("ride:tauri@0.1.2");
        let has_tui = ctx.has_extension("ride:ratatui@0.1.2");
        let mut rpc_sub = ctx
            .subscribe(config_schema::CHAT_RPC_CHANNEL.to_string())
            .await?;
        spawn_local(async move {
            while let Some(d) = rpc_sub.next().await {
                spawn_local(async move {
                    match config_schema::proxy_peer_rpc(&d).await {
                        Ok(bytes) => d.reply(&bytes),
                        Err(err) => d.fail(&err),
                    }
                });
            }
        });
        if has_tauri {
            let chat_source = match option_env!("RIDE_STD_VITE_URL") {
                Some(base) if !base.trim().is_empty() => WebSource::Remote(format!(
                    "{}/entries/chat/index.html",
                    base.trim().trim_end_matches('/')
                )),
                _ => WebSource::Static("index.html".into()),
            };
            tauri_host::set_web_source(&chat_source)?;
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
    ratatui_host::register_command(&CommandSpec {
        id: "chat.open".into(),
        label: "对话：打开会话".into(),
        route_path: "/chat".into(),
        presentation: Presentation::Page,
    })?;
    ratatui_host::register_command(&CommandSpec {
        id: "workspace.switch_agent".into(),
        label: "切换 Agent".into(),
        route_path: "/agents".into(),
        presentation: Presentation::Modal,
    })?;
    ratatui_host::register_command(&CommandSpec {
        id: "models.select".into(),
        label: "选择模型".into(),
        route_path: "/models".into(),
        presentation: Presentation::Modal,
    })?;
    ratatui_host::register_command(&CommandSpec {
        id: "config.open".into(),
        label: "模块配置".into(),
        route_path: "/config".into(),
        presentation: Presentation::Modal,
    })?;

    let mut rx_chat = ratatui_host::register_route(RouteSpec {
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
        while let Some(surface) = rx_chat.next().await {
            spawn_local(view::run_surface(surface));
        }
    });

    let mut rx_agents = ratatui_host::register_route(RouteSpec {
        path: "/agents".into(),
        label: "会话".into(),
        placement: RoutePlacement::Hidden,
        presentation: Presentation::Modal,
        order: 20,
        is_default: false,
        hide_chrome: false,
    })
    .await?;
    spawn_local(async move {
        while let Some(surface) = rx_agents.next().await {
            spawn_local(agents_modal::run_surface(surface));
        }
    });

    let mut rx_models = ratatui_host::register_route(RouteSpec {
        path: "/models".into(),
        label: "模型".into(),
        placement: RoutePlacement::Hidden,
        presentation: Presentation::Modal,
        order: 30,
        is_default: false,
        hide_chrome: false,
    })
    .await?;
    spawn_local(async move {
        while let Some(surface) = rx_models.next().await {
            spawn_local(models_modal::run_surface(surface));
        }
    });

    let mut rx_config = ratatui_host::register_route(RouteSpec {
        path: "/config".into(),
        label: "模块配置".into(),
        placement: RoutePlacement::Hidden,
        presentation: Presentation::Modal,
        order: 40,
        is_default: false,
        hide_chrome: false,
    })
    .await?;
    spawn_local(async move {
        while let Some(surface) = rx_config.next().await {
            spawn_local(config_modal::run_surface(surface));
        }
    });
    Ok(())
}

export!(ChatComponent);
