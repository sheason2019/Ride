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
pub mod permission_broker;
pub mod permissions;
pub mod runtime;
pub mod shared_config;
pub mod shared_state;
pub mod storage;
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
    CandidateSourceView, CanonicalId, ModuleReport, ModuleRpcExt, ModuleView, PackageDependency,
    RemoteModulePreview, SemVer, bus_loader, mount_module_loader, storage_key,
    valid_host_module_id, version_satisfies,
};

pub use permission_broker::{
    ApprovalBroker, DEFAULT_PROMPT_TIMEOUT, PermissionChannel, PermissionOp, PermissionRpcExt,
    mount_permission_control,
};
pub use permissions::{
    ApprovalPolicy, MAX_CALL_CHAIN_DEPTH, ModulePermissions, PERM_CLIPBOARD_READ,
    PERM_CLIPBOARD_WRITE, PERM_CONFIG_ALL, PERM_CONFIG_RELOAD, PERM_HOST_ENV, PERM_HOST_EXEC,
    PERM_HOST_FS, PERM_STATE_ALL, PERMISSIONS_CHANNEL, PERMISSIONS_PENDING_CHANNEL,
    PendingApprovalRequest, PermissionDecision, PermissionDefinition, PermissionDefinitionView,
    PermissionGrantView, PermissionGrants, PermissionId, PermissionUse, RuntimeApprovalDecision,
    builtin_kernel_definitions, canonicalize_permission_id, config_section_permission,
    grants_allow, lookup_grant, permission_pattern_matches, state_key_permission,
};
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
    Bus, BusModule, Delivery, DeliveryMeta, HostExtension, KernelError, ModuleContext, ModuleKey,
    ModuleManifest, NodeRole, Orchestrator, PROTOCOL_VERSION, RequestOptions, WIT_DEFINITION,
    WasmModule, WasmRuntime, bindings, wit_interface_matches,
};

/// Install the `ring` provider as the process-wide rustls default. Zenoh TLS/QUIC
/// transports and OCI clients read it via `CryptoProvider::get_default()`;
/// idempotent across calls.
pub use foundation::ensure_rustls_provider;
