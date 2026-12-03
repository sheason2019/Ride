//! The ride workspace wasm module: the agents, their conversations, and the
//! tools they run — the store a ride keeps and the daemon that serves it.
//!
//! Channels, all declared in this bundle's `listens`:
//!
//! * the network streams (`models`, `agents`, `rpc`) and the link notices
//!   (`link-gone`, `link-error`) — frames from clients, served off this
//!   instance's state;
//! * `ride-std::persist::agent-home` — the persistence module asking where an
//!   agent's files live, for a conversation nobody has opened here;
//! * `ride-std::persist::event` — what a conversation did without being asked:
//!   rows that moved, a state or a config a screen wrote, an inbox as the far
//!   end left it, a turn waiting to be taken in;
//! * `ride-std::workspace::agent-event` — one step of a run the agent module
//!   reported, routed by run id into the fold writing that agent's document;
//! * `ride-std::core::tool-result` — the image work of a tool result the agent
//!   module asks for, done here where the files and the model's vision are;
//! * `ride-std::workspace::tool-output` — a dispatched call's streamed
//!   output, folded into the conversation as it runs;
//! * `ride-std::ext::tool-execute` — the last listener of the tool chain,
//!   which runs the workspace's own tools and answers anything else with the
//!   unknown-tool fallback;
//! * the controlled host APIs (`ride-std::core::ext-state`, `ext-config`,
//!   `agent-ops`) — what optional bundles ask the workspace over the bus.

pub mod channel_dispatch;
mod doc;
pub mod ext_host;
pub mod lifecycle;
pub mod network;
pub mod onion;
pub mod platform;
pub mod server;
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
