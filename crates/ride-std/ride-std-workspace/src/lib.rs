//! Pure Peer UI module providing `/workspace` and `/models` views for Tauri & Ratatui.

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

use crate::ride::kernel::bus::ModuleContext;
use crate::ride::kernel::sys::NodeRole;
use crate::ride::tauri::host as tauri_host;
use crate::ride::tauri::types::{I18nEntry, RenderMode, RoutePlacement, RouteSpec, TrustLevel};

pub struct WorkspaceComponent;

impl exports::ride::kernel::module_guest::Guest for WorkspaceComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Peer {
            return Ok(());
        }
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

export!(WorkspaceComponent);
