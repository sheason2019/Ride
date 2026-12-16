//! The pure WASIp3 microkernel (`ride:kernel@0.3.0`): isomorphic
//! [`KernelRuntime`] (Center or Peer via `KernelConfig::remote_url`),
//! declarative [`BusModule`] / [`Orchestrator`] routing, Wasmtime 51 Component
//! Model execution, and native host OS/HTTP/WebSocket capabilities ([`host`]).

pub mod auth;
mod auth_store;
pub mod build_info;
pub mod bundle;
pub mod host;
pub mod http_client;
pub mod hub;
pub mod module_channel;
pub mod runtime;
pub mod socket;
pub mod storage;
pub mod transport;
pub mod wasm;

pub use auth::{
    ACCESS_TTL, AuthGate, ClientCredential, CredentialError, DaemonEntry, SESSION_COOKIE, Stretch,
    TokenIssuer, forget_daemon, list_daemons, proof, remember_daemon, remember_token,
    session_cookie, stored_token,
};
pub use build_info::{BUILD_INFO, BUILD_VERSION_LONG, BuildInfo};

pub use host::{DEFAULT_PORT, RidePaths, daemon_url, declare_machine, is_loopback, local_url};

pub use bundle::{
    BundleReport, BundleView, CanonicalId, InterfaceId, PackageDependency, ProvidedInterface,
    RemoteBundlePreview, SemVer, parse_interface_target, storage_key, valid_host_module_id,
};

pub use module_channel::{
    MODULE_HTTP_CHANNEL, MODULE_RPC_CHANNEL, MODULE_STREAM_CHANNEL, ModuleAddress,
    ModuleDispatchChannel, ModuleStreamSubscription, ScopedHttpReply, ScopedHttpRequest,
    ScopedStreamEvent, authorize_module_call, capability_matches,
};

pub use runtime::{
    BundleModulesUpdated, BundleSyncState, ConnectionState, KERNEL_FLUSH_CHANNEL, KernelBootError,
    KernelConfig, KernelRuntime, MountedModule, SyncReason, SyncedModule,
};

pub use wasm::{
    BundleContext, BundlePermissions, Bus, BusModule, BusOrderConfig, BusTopology, CallOptions,
    ChainOutcome, ChannelApproval, ChannelMode, ChannelTopology, DangerousPermission,
    GatherOptions, HostExtension, KernelError, ListenRole, ListenSpec, ModuleKey, ModuleManifest,
    NodeRole, Orchestrator, PROTOCOL_VERSION, SERVICE_CHANGED_CHANNEL, TopologyEntry,
    WIT_DEFINITION, WaitingModule, WasmModule, WasmRuntime, bindings, wit_interface_matches,
};

/// Install the `ring` provider as the process-wide rustls default. reqwest
/// (built with `rustls-no-provider`) and tungstenite read it via
/// `CryptoProvider::get_default()` when building clients; without a default
/// installed before the first build they panic. Idempotent: later calls
/// return the already-installed provider as an error, which is ignored.
pub fn ensure_rustls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
