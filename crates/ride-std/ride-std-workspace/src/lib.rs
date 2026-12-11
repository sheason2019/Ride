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

const MODULE_NAME: &str = "ride-std-workspace";

pub struct WorkspaceComponent;

impl exports::ride::kernel::ride_network_guest::Guest for WorkspaceComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            "ride-std::ext::tool-catalog" => return bundle_publish::catalog(ctx).await,
            "ride-std::ext::tool-execute" => return bundle_publish::execute(ctx).await,
            _ => {}
        }
        if network::is_slice(&channel) {
            return network::dispatch(&channel, ctx).await;
        }
        network::handle(&channel, ctx).await;
        Ok(())
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for WorkspaceComponent {
    async fn init() -> Result<(), String> {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: init begin {MODULE_NAME}");
        }
        server::open_workspace().await.map_err(|err| err.message)?;
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: init done {MODULE_NAME}");
        }
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: teardown begin {MODULE_NAME}");
        }
        server::retire().await;
        if std::env::var_os("RIDE_LIFE_LOG").is_some() {
            eprintln!("life: teardown done {MODULE_NAME}");
        }
        Ok(())
    }
}

export!(WorkspaceComponent);
