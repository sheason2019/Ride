//! The workspace wasm module: the control plane a ride runs on top of its
//! agents.
//!
//! What it keeps is the part that is about the *ride* rather than about one
//! agent: `config.json` (providers, models, extension namespaces), the tree of
//! who delegated to whom (`relations.json`), and the HTTP/WebSocket/RPC
//! gateway a shell talks to. What it does not keep is any agent's row, media or
//! conversation — the rows and media are `ride-std-agent`'s, asked for over
//! `ride-std::agent::api`, and a conversation is `ride-std-persist`'s, asked for
//! over `ride-std::persist::server`.
//!
//! Channels, all declared in this bundle's `listens`:
//!
//! * the network streams (`models`, `agents`, `rpc`) and the link notices
//!   (`link-gone`, `link-error`) — frames from clients, served off this
//!   instance's state;
//! * `ride-std::agent::changed` — one agent moved, so its row is re-read and
//!   pushed to the listing's screens;
//! * `ride-std::workspace::providers` — the agent module asking for the provider
//!   table this instance owns;
//! * `ride-std::workspace::sub-agent-finish` — a watched sub-agent's task
//!   ending, posted back to the parent that assigned it;
//! * `ride-std::ext::tool-execute` — the last listener of the tool chain, which
//!   runs the workspace's own tools (`sub_agent`, `sub_agents`, `audit`,
//!   `report`) and answers anything else with the unknown-tool fallback;
//! * the controlled host APIs (`ride-std::core::ext-state`, `ext-config`,
//!   `agent-ops`) — what optional bundles ask the core over the bus.

pub mod agent_api;
pub mod channel_dispatch;
mod doc;
pub mod ext_host;
pub mod lifecycle;
pub mod network;
pub mod onion;
mod persist_api;
pub mod platform;
pub mod relations;
pub mod server;
pub mod settings;
pub mod workspace;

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

pub struct WorkspaceComponent;

impl exports::ride::kernel::ride_network_guest::Guest for WorkspaceComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        // Slice channels are module-internal: dispatch straight to a `core_*`.
        if channel_dispatch::is_slice(&channel) {
            return channel_dispatch::dispatch(&channel, ctx).await;
        }
        // Real network channels (models/agents/rpc/peer/...) keep their route.
        network::handle(&channel, ctx).await;
        Ok(())
    }
}

export!(WorkspaceComponent);
