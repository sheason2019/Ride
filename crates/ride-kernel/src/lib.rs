//! The pure WASIp3 microkernel (`ride:kernel@0.1.2`): isomorphic
//! [`KernelRuntime`] (Central or Peer via `KernelConfig::remote_url`),
//! flat in-memory pub/sub/request/gather [`Bus`] / [`Orchestrator`], Wasmtime 52
//! Component Model execution, and native host OS/HTTP/WebSocket capabilities
//! ([`host`]).

pub mod auth;
mod auth_store;
pub mod build_info;
pub mod foundation;
pub mod host;
pub mod identity;
pub mod locator;
pub mod module;
pub mod runtime;
pub mod shared_config;
pub mod shared_state;
pub mod storage;
pub mod tauri_web;
pub mod wasm;
pub mod zenoh_net;
pub mod zenoh_proto;

pub use auth::{
    AuthGate, CentralEntry, CentralPrefsSnapshot, CredentialError, PeerAuth, PeerCredential,
    RouterAuth, derive_remote_token, forget_central, list_centrals, load_central_prefs,
    peer_connect_id, remember_central, remember_token, set_current_central, stored_token,
};
pub use build_info::{BUILD_INFO, BUILD_VERSION_LONG, BuildInfo};

pub use host::{DEFAULT_PORT, RidePaths, central_url, declare_machine, is_loopback, local_url};

pub use module::{
    BatchInstallItem, BatchInstallReport, CandidateCatalog, CandidateCatalogSnapshot,
    CandidateInstallStatus, CandidateModuleEntry, CandidateModuleView, CandidateSourceConfig,
    CandidateSourceView, CanonicalId, InterfaceId, ModuleReport, ModuleRpcExt, ModuleView,
    PackageDependency, ProvidedInterface, RemoteModulePreview, SemVer, bus_loader,
    mount_module_loader, parse_interface_target, storage_key, valid_host_module_id,
};

pub use foundation::ModuleAddress;
pub use identity::capability_matches;
pub use tauri_web::{TauriHostExtension, TauriWebRegistry};

pub use zenoh_net::{
    ProbeReply, ZenohRpc, local_locator, locator_is_loopback, login, normalize_locator, probe,
};

pub use runtime::{
    ConnectionState, KERNEL_FLUSH_CHANNEL, KernelBootError, KernelConfig, KernelRuntime,
    ModuleSyncState, ModulesUpdated, MountedModule, SyncReason, SyncedModule,
};

pub use shared_config::{
    KERNEL_CONFIG_CHANGED_CHANNEL, KERNEL_CONFIG_CHANNEL, RESERVED_CONFIG_SECTIONS,
    SharedConfigStore, authorize_reload, authorize_section, is_reserved_section,
    is_valid_section_name, mount_shared_config, read_disk_object, update_config_object,
    write_disk_object_atomic,
};
pub use shared_state::{
    KERNEL_STATE_CHANGED_CHANNEL, KERNEL_STATE_CHANNEL, MAX_SHARED_STATE_BYTES, SharedStateMap,
    SharedStateStore, SharedStateUpdate, authorize_state_patch, is_valid_state_key,
    mount_shared_state,
};
pub use wasm::{
    Bus, BusModule, DangerousPermission, Delivery, DeliveryMeta, HostExtension, KernelError,
    ModuleContext, ModuleKey, ModuleManifest, ModulePermissions, NodeRole, Orchestrator,
    PROTOCOL_VERSION, RequestOptions, WIT_DEFINITION, WasmModule, WasmRuntime, bindings,
    wit_interface_matches,
};

/// Install the `ring` provider as the process-wide rustls default. Zenoh TLS/QUIC
/// transports and OCI clients read it via `CryptoProvider::get_default()`;
/// idempotent across calls.
pub use foundation::ensure_rustls_provider;
