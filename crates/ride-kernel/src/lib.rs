//! The pure WASIp3 microkernel (`ride:kernel@0.1.0`): declarative [`BusModule`] /
//! [`Orchestrator`] routing, Wasmtime 50 Component Model execution,
//! native host OS/HTTP/WebSocket capabilities ([`host`]), and the
//! orchestrator a UI shell boots for the `ride-std` client module
//! ([`host::boot_client_orchestrator`]).

pub mod auth;
mod auth_store;
pub mod build_info;
pub mod bundle;
pub mod host;
pub mod http_client;
pub mod hub;
pub mod module_channel;
pub mod socket;
pub mod transport;
pub mod wasm;

pub use auth::{
    ACCESS_TTL, AuthGate, ClientCredential, CredentialError, DaemonEntry, SESSION_COOKIE, Stretch,
    TokenIssuer, forget_daemon, list_daemons, proof, remember_daemon, remember_token,
    session_cookie, stored_token,
};
pub use build_info::{BUILD_INFO, BUILD_VERSION_LONG, BuildInfo};

pub use host::{
    DEFAULT_PORT, Daemon, DaemonConfig, DaemonError, RidePaths, daemon_url, declare_machine,
    is_loopback, local_url,
};

pub use wasm::{
    BundleContext, BundleManifest, BundlePermissions, Bus, BusModule, DangerousPermission,
    KernelError, ModuleManifest, ModulePhase, ModuleTarget, ModuleTuiCommand, ModuleTuiManifest,
    ModuleTuiPresentation, ModuleTuiRoute, ModuleUiManifest, ModuleUiMode, ModuleUiPlacement,
    ModuleUiRoute, ModuleUiSlot, ModuleUiTrust, Orchestrator, PROTOCOL_VERSION, Placement,
    WIT_DEFINITION, WasmModule, WasmRuntime, bindings, wit_interface_matches,
};
