//! The ride client wasm module: the daemon client a screen drives — the
//! replica of the conversation it reads, the slash commands it resolves,
//! and the session streams it subscribes to.
//!
//! Channels, all declared in this bundle's `listens`:
//!
//! * the client slices (`ride-std::client::{session,slash,chat,agents,
//!   settings}`) — the domain calls a screen makes;
//! * `ride-std::core::workspace-open` — the copy's open, answered by the
//!   workspace the daemon serves;
//! * the network channels (`models`, `agents`, `agent-events`, `rpc`,
//!   `link-up`, `link-gone`, `link-error`) — the streams the session reads.
//!
//! `init` starts the pump and reads the host environment; a client keeps no
//! host paths — everything it knows of the workspace arrives over the link.

pub mod channel_dispatch;
pub mod client;
pub mod network;
pub mod platform;
pub mod view;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../wit", "../wit/wasi/clocks.wit", "wit"],
    world: "ride:std-client/client-guest@0.1.0",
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

pub struct ClientComponent;

impl exports::ride::kernel::ride_network_guest::Guest for ClientComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        if channel_dispatch::is_slice(&channel) {
            return channel_dispatch::dispatch(&channel, ctx).await;
        }
        network::handle(&channel, ctx).await;
        Ok(())
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for ClientComponent {
    /// A client rebuilds nothing: its routing tables refill as subscribers
    /// ask again, and everything it knows of the workspace arrives over the
    /// link. The pump and the host environment are all it needs — a client
    /// keeps no host paths, and must not read the daemon's own.
    async fn init() -> Result<(), String> {
        crate::platform::rt::ensure_pump_started();
        crate::platform::rt::refresh_host_env().await;
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

export!(ClientComponent);
