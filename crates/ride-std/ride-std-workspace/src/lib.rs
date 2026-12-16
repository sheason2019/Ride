//! The workspace wasm module: the control plane a ride runs on top of its
//! agents.
//!
//! What it owns: `config.json` (providers, models, extension namespaces), the
//! `models` live stream, typed control-plane `rpc` (config CRUD/reload, agent
//! bundle export/import, extension HTTP forwarding), the agent entity registry
//! (`agent.json`, `media/`, `agent-rpc`, `agents` stream, recovery
//! orchestration, `ride-std::agent::api`), and controlled `ext-config`.

mod agent_cmd;
mod agent_live;
mod agent_rpc;
mod agents;
mod bundle;
mod bundle_publish;
mod config;
mod error;
mod ext_host;
mod media;
mod module_api;
mod network;
mod persist_api;
mod server;
mod store;
mod tui;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-workspace/workspace-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

use crate::ride::kernel::bus::{Context, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use crate::ride::tauri::host as tauri_host;
use crate::ride::tauri::types::{I18nEntry, RenderMode, RoutePlacement, RouteSpec, TrustLevel};
use wit_bindgen::rt::async_support::spawn_local;

const MODULE_NAME: &str = "ride-std-workspace";

const CENTER_CHANNELS: [&str; 16] = [
    "models",
    "rpc",
    "agent-rpc",
    "agents",
    "link-gone",
    "link-error",
    "kernel::ext_http",
    "kernel::module_rpc",
    "kernel::service::changed",
    "ride-std::core::ext-config",
    "ride-std::agent::api",
    "ride-std::agent::resolve-media",
    "ride-std::agent::externalize-media",
    "ride-std::agent::event",
    "ride-std::ext::tool-catalog",
    "ride-std::ext::tool-execute",
];

pub struct WorkspaceComponent;

impl exports::ride::kernel::module_guest::Guest for WorkspaceComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        match ctx.node_info().role {
            NodeRole::Center => {
                if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                    eprintln!("life: init begin {MODULE_NAME}");
                }
                server::open_workspace().await.map_err(|err| err.message)?;
                for ch in CENTER_CHANNELS {
                    let mut sub = ctx.subscribe(ch.to_string()).await?;
                    let ordered = matches!(
                        ch,
                        "ride-std::agent::event" | network::LINK_GONE | network::LINK_ERROR
                    );
                    spawn_local(async move {
                        while let Some(c) = sub.next().await {
                            if ordered {
                                finish_msg(dispatch_center(ch, &c).await, &c);
                            } else {
                                spawn_local(async move {
                                    finish_msg(dispatch_center(ch, &c).await, &c);
                                });
                            }
                        }
                    });
                }
                ctx.ready();
                if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                    eprintln!("life: init done {MODULE_NAME}");
                }
                ctx.wait_teardown().await;
                if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                    eprintln!("life: teardown begin {MODULE_NAME}");
                }
                server::retire().await;
                if std::env::var_os("RIDE_LIFE_LOG").is_some() {
                    eprintln!("life: teardown done {MODULE_NAME}");
                }
                Ok(())
            }
            NodeRole::Peer => {
                let has_tauri = ctx.has_extension("ride:tauri@0.2.0");
                let has_tui = ctx.has_extension("ride:ratatui@0.4.0");
                if !has_tauri && !has_tui {
                    return Ok(());
                }
                if has_tauri {
                    tauri_host::register_topics(&["ride-std.active-agent".to_string()])?;
                    tauri_host::register_route(&RouteSpec {
                        path: "/workspace".into(),
                        title: "Workspace".into(),
                        title_i18n: vec![I18nEntry {
                            lang: "zh".into(),
                            text: "工作区".into(),
                        }],
                        placement: RoutePlacement::Sidebar,
                        icon: Some("workspace".into()),
                        order: 20,
                        is_default: false,
                        entry: "index.html".into(),
                        mode: RenderMode::Iframe,
                        trust: TrustLevel::Sandboxed,
                    })?;
                    tauri_host::register_route(&RouteSpec {
                        path: "/models".into(),
                        title: "Models".into(),
                        title_i18n: vec![I18nEntry {
                            lang: "zh".into(),
                            text: "模型".into(),
                        }],
                        placement: RoutePlacement::SettingsTab,
                        icon: Some("bot".into()),
                        order: 10,
                        is_default: false,
                        entry: "index.html".into(),
                        mode: RenderMode::Iframe,
                        trust: TrustLevel::Sandboxed,
                    })?;
                }
                if has_tui {
                    tui::mount_tui().await?;
                }
                ctx.ready();
                ctx.wait_teardown().await;
                Ok(())
            }
        }
    }
}

fn finish_msg(res: Result<(), String>, ctx: &Context) {
    match res {
        Ok(()) => ctx.finish(),
        Err(err) => ctx.fail(&err),
    }
}

async fn dispatch_center(channel: &str, ctx: &Context) -> Result<(), String> {
    match channel {
        "ride-std::ext::tool-catalog" => bundle_publish::catalog(ctx).await,
        "ride-std::ext::tool-execute" => bundle_publish::execute(ctx).await,
        "kernel::service::changed" => {
            on_service_changed(&ctx.request()).await;
            Ok(())
        }
        _ if network::is_slice(channel) => network::dispatch(channel, ctx).await,
        _ => {
            network::handle(channel, ctx).await;
            Ok(())
        }
    }
}

async fn on_service_changed(raw: &[u8]) {
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return;
    };
    if payload.get("channel").and_then(|v| v.as_str()) == Some("ride-std::agent::cmd")
        && payload.get("status").and_then(|v| v.as_str()) == Some("ready")
    {
        server::recover_on_agent_ready().await;
    }
}

export!(WorkspaceComponent);
