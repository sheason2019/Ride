//! The ride machine wasm module: the tools any machine runs (bash, the file
//! tools, instructions), the registry of live machine links, and the
//! dispatch feed — one code path on the daemon's table and on a client's.
//!
//! Channels, all declared in this bundle's `listens`:
//!
//! * `ride-std::machine::init` — the daemon's open: identity, sandbox, and
//!   the daemon's own link attached.
//! * `ride-std::core::make-instruction` — the system-prompt onion: this
//!   module appends the machine's dispatch paragraphs, its `instructions`
//!   tool, and the machine's own `~/.agents` rules and skills.
//! * `ride-std::core::tool-catalog` — the workspace's tools arrive in the
//!   frame (resolved before the emit); the dispatch tools and `machines` are
//!   appended and the merged catalog written back.
//! * `ride-std::core::tool-execute` — a dispatch tool runs where its input
//!   names, streaming its output to the workspace; the rest belong to the
//!   caller's side.
//! * `ride-std::machine::deliver-result` — result lines a remote machine posts.
//! * `dispatch` — the feed: identity, tasks, and answers, symmetric on both
//!   subjects (see `handlers`).
//! * `link-gone` — a dropped link ends its feed and its owed calls.
//!
//! `init` reads the machine's own facts from `sys::env`; `teardown` stops
//! every feed pump and dispatched task.

mod dispatch;
mod dispatched;
mod handlers;
mod info_line;
mod machines;
mod rt;
mod tools;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../wit/wasi/clocks.wit", "wit"],
    world: "ride:std-machine/machine-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub use crate::ride::kernel::types::BusError;

// The machine's own `BusError` binding and the frame chain over its context —
// the same bindings every wasm module of the split says for itself.
ride_std_core::impl_bus_error!(BusError);
ride_std_core::impl_refusal!(BusError);
ride_std_core::impl_frame_chain!(
    crate::ride::kernel::ride_network_host::Context,
    crate::ride::kernel::ride_network_host::emit
);

pub struct MachineComponent;

impl exports::ride::kernel::ride_network_guest::Guest for MachineComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        handlers::handle(&channel, ctx).await
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for MachineComponent {
    async fn init() -> Result<(), String> {
        rt::ensure_pump_started();
        rt::refresh_host_env().await;
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        handlers::cancel_all();
        Ok(())
    }
}

export!(MachineComponent);
