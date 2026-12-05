//! The workspace wasm module: the control plane a ride runs on top of its
//! agents.
//!
//! What it owns: `config.json` (providers, models, extension namespaces), the
//! `models` live stream, typed control-plane `rpc` (config CRUD/reload, agent
//! bundle export/import, extension HTTP forwarding), and controlled config
//! access for optional extensions.
//!
//! Channels declared in `bundle.json`'s `listens`:
//!
//! * `models`, `rpc`, `link-gone`, `link-error`
//! * `ride-std::workspace::providers`
//! * `ride-std::core::ext-config`

mod agent_api;
mod bundle;
mod config;
mod error;
mod ext_host;
mod network;
mod persist_api;
mod server;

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
