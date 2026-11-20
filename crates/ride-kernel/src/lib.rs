//! The pure WASIp3 microkernel (`ride:kernel@0.1.0`): declarative [`BusModule`] /
//! [`Bundle`] / [`Orchestrator`] routing, Wasmtime 50 Component Model execution,
//! native host OS/HTTP/WebSocket capabilities ([`host`]), and the Wasm-backed
//! [`KernelClient`] / [`DaemonClient`] ([`client`]).

/// The one command that builds every module `crates/ride-std/bundle.json`
/// declares, so a message that tells a caller to build the engine names
/// something that exists. `build.rs` says the same sentence at build time;
/// these two strings are the only place the command is spelled out for a
/// reader who hit the panic.
pub const BUILD_EVERY_MODULE: &str = "cargo build --release \
    -p ride-std-provider -p ride-std-agent -p ride-std-machine \
    -p ride-std-workspace -p ride-std-client --target wasm32-wasip2";

pub mod auth;
pub mod bundle;
pub mod client;
/// The code-bundle door on the client side, kept out of `client.rs`'s frozen
/// budget: its four calls are thin passes over one request.
#[path = "client_bundles.rs"]
mod client_bundles;
mod client_prompt;
pub mod draft;
pub mod host;
pub mod hub;
pub mod socket;
pub mod std_bindings;
pub mod transport;
pub mod wasm;

pub use auth::{
    ACCESS_TTL, AuthGate, ClientCredential, CredentialError, SESSION_COOKIE, Stretch, TokenIssuer,
    proof, remember_token, session_cookie, stored_token,
};

pub use client::{
    ClientMeta, ConversationMove, DaemonClient, KernelClient, MAX_MEDIA_BYTES, ReplicaHandle,
    SlashAnswer, image_type,
};
pub use host::{
    DEFAULT_PORT, Daemon, DaemonConfig, DaemonError, RidePaths, daemon_url, declare_machine,
    is_loopback, local_url,
};
pub use std_bindings::WorkspaceOpenContext;
pub mod view {
    pub use crate::std_bindings::ride::std::view::*;
}

pub use wasm::{
    Bundle, BundleContext, BundleManifest, BundlePermissions, Bus, BusError, BusModule,
    DangerousPermission, ModuleManifest, ModulePhase, ModuleTarget, Orchestrator, PROTOCOL_VERSION,
    Placement, Val, WIT_DEFINITION, WasmModule, WasmRuntime, bindings, wit_interface_matches,
};
