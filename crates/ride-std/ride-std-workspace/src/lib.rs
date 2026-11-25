//! The ride workspace wasm module: the agents, their conversations, and the
//! tools they run — the store a ride keeps and the daemon that serves it.
//!
//! Channels, all declared in this bundle's `listens`:
//!
//! * the client slices (`ride-std::client::*`) — the domain calls a client
//!   makes, served off the workspace's own state;
//! * the core slices (`prompt-ingest`,
//!   `turn-prepare`) — the daemon's open and the loop's onion;
//! * `ride-std::workspace::provider-delta` — the provider's stream packets,
//!   routed into the turn loop that opened each stream;
//! * `ride-std::core::make-instruction` — the system-prompt onion: this
//!   module contributes the workspace's own paragraphs;
//! * `ride-std::core::tool-execute` — the workspace's half of the tool
//!   onion (the machine's listener passes what it does not own along);
//! * `ride-std::workspace::tool-output` — a dispatched call's streamed
//!   output, folded into the conversation as it runs;
//! * the network channels (`models`, `agents`, `agent-events`, `rpc`) —
//!   the streams the daemon serves.

pub mod channel_dispatch;
pub mod ext_host;
pub mod lifecycle;
pub mod network;
pub mod onion;
pub mod platform;
pub mod server;
pub mod workspace;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../wit/protocol.wit", "../wit/wasi/clocks.wit", "wit"],
    world: "ride:std-workspace/workspace-guest@0.1.0",
    with: { "ride:std-protocol/types@0.1.0": ride_std_conversation::wit::ride::std_protocol::types },
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub use ride::kernel::types::BusError;

// What every module of the split has to bind for itself — its own `BusError`,
// its view names, and the chain its context is — is one call, so a module
// cannot spell a frame its siblings read as something else.
ride_std_core::impl_module_bindings!(
    BusError,
    crate::ride::kernel::ride_network_host::Context,
    crate::ride::kernel::ride_network_host::emit
);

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
