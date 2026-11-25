//! The provider module: the wire protocols (`openai_chat_complete`,
//! `openai_responses`, `anthropic_messages`) and the WASI HTTP SSE client,
//! as their own wasm component.
//!
//! Three channels, all declared in this bundle's `listens`:
//!
//! * `ride-std::provider::stream` — one provider turn. The request goes
//!   through the `ride-std::ext::provider-request` onion first, so
//!   interceptors patch it on the bus where every module sees the patch;
//!   then the reply streams over WASI HTTP, and every delta leaves on the
//!   caller-named sink channel as a bare-JSON `ProviderDeltaPacket`. A request
//!   with no sink is refused — the caller must say where its stream goes. This handler returns only when the
//!   stream ends — for the emitter, `emit` returning is the stream's EOF —
//!   and writes `{"ok":true}` as the chain's reply either way.
//! * `ride-std::provider::cancel` — set one stream's cancel flag; the
//!   streaming loop hears it between frames and stops.
//! * `ride-std::ext::provider-request` — the onion's default terminus: a
//!   pass-through that writes the request back as the response the
//!   interceptors wrap.
//!
//! `init` starts the guest task pump; `teardown` cancels every stream still
//! in flight.

mod http;
mod protocol;
pub(crate) mod rt;
mod streams;
mod types_ext;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../wit/protocol.wit", "../wit/wasi/clocks.wit", "../wit/wasi/random.wit", "../wit/wasi/sockets.wit", "../wit/wasi/filesystem.wit", "../wit/wasi/cli.wit", "../wit/wasi/http.wit", "wit"],
    world: "ride:std-provider/provider-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub use ride::kernel::types::BusError;

// The provider's context speaks the shared frame protocol.
ride_std_core::impl_bus_error!(BusError);
ride_std_core::impl_frame_chain!(
    crate::ride::kernel::ride_network_host::Context,
    crate::ride::kernel::ride_network_host::emit
);

pub struct ProviderComponent;

impl exports::ride::kernel::ride_network_guest::Guest for ProviderComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        streams::handle(&channel, ctx).await
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for ProviderComponent {
    async fn init() -> Result<(), String> {
        // Nothing to rebuild: streams are in flight only while their handler
        // runs, and every static is born empty with the instance. The pump is
        // what has to start here — a task spawned now is polled for as long as
        // the component lives, which a spawn inside a turn is not.
        crate::rt::ensure_pump_started();
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        streams::cancel_all();
        Ok(())
    }
}

export!(ProviderComponent);
