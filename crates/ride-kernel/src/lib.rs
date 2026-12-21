//! The pure WASIp3 microkernel (`ride:kernel@0.1.2`): isomorphic
//! [`KernelRuntime`] (Center or Peer via `KernelConfig::remote_url`),
//! flat in-memory pub/sub/request/gather [`Bus`] / [`Orchestrator`], Wasmtime 51
//! Component Model execution, and native host OS/HTTP/WebSocket capabilities
//! ([`host`]).

pub mod auth;
mod auth_store;
pub mod build_info;
pub mod bundle;
pub mod host;
pub mod http_client;
pub mod hub;
pub mod module_channel;
pub mod runtime;
pub mod shared_config;
pub mod shared_state;
pub mod socket;
pub mod storage;
pub mod transport;
pub mod wasm;

pub use auth::{
    ACCESS_TTL, AuthGate, ClientCredential, CredentialError, DaemonEntry, DaemonPrefsSnapshot,
    SESSION_COOKIE, Stretch, TokenIssuer, client_connect_id, forget_daemon, list_daemons,
    load_daemon_prefs, proof, remember_daemon, remember_token, session_cookie, set_current_daemon,
    stored_token,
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

pub use shared_config::{
    KERNEL_CONFIG_CHANGED_CHANNEL, KERNEL_CONFIG_CHANNEL, RESERVED_CONFIG_SECTIONS,
    SharedConfigStore, authorize_reload, authorize_section, is_reserved_section,
    is_valid_section_name, read_disk_object, update_config_object, write_disk_object_atomic,
};
pub use shared_state::{
    KERNEL_STATE_CHANGED_CHANNEL, KERNEL_STATE_CHANNEL, MAX_SHARED_STATE_BYTES, SharedStateMap,
    SharedStateStore, SharedStateUpdate, authorize_state_patch, is_valid_state_key,
};
pub use wasm::{
    BundleContext, BundlePermissions, Bus, BusModule, DangerousPermission, Delivery, DeliveryMeta,
    HostExtension, KernelError, ModuleKey, ModuleManifest, NodeRole, Orchestrator,
    PROTOCOL_VERSION, RequestOptions, WIT_DEFINITION, WasmModule, WasmRuntime, bindings,
    wit_interface_matches,
};

/// Install the `ring` provider as the process-wide rustls default. reqwest
/// (built with `rustls-no-provider`) and tungstenite read it via
/// `CryptoProvider::get_default()` when building clients; without a default
/// installed before the first build they panic. Idempotent: later calls
/// return the already-installed provider as an error, which is ignored.
pub fn ensure_rustls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
