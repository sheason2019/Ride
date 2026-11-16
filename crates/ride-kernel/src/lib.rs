//! The pure WASIp3 microkernel (`ride:kernel@0.1.0`): declarative [`BusModule`] /
//! [`Bundle`] / [`Orchestrator`] routing, Wasmtime 50 Component Model execution,
//! native host OS/HTTP/WebSocket capabilities ([`host`]), and the Wasm-backed
//! [`KernelClient`] / [`DaemonClient`] ([`client`]).

pub mod auth;
pub mod client;
pub mod host;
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
    DangerousPermission, ModuleManifest, ModulePhase, ModuleTarget, OnionFunction, OnionInterface,
    OnionInvocation, OnionSchema, Orchestrator, PROTOCOL_VERSION, Val, WIT_DEFINITION, WasmModule,
    WasmRuntime, bindings, json_to_val, val_into_serde, val_to_json, wit_interface_matches,
};
