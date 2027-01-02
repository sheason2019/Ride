//! The pure WASIp3 microkernel (`ride:kernel@0.1.2`): isomorphic
//! [`KernelRuntime`] (Central or Peer via `KernelConfig::remote_url`),
//! flat in-memory pub/sub/request/gather [`Bus`] / [`Orchestrator`], Wasmtime 52
//! Component Model execution, and native host OS/HTTP/WebSocket capabilities
//! ([`host`]).

pub mod about;
pub mod asyncapi;
pub mod auth;
mod auth_store;
pub mod build_info;
pub mod foundation;
pub mod host;
pub mod identity;
pub mod locator;
pub mod module;
pub mod permission_broker;
mod permission_ensure;
pub mod permissions;
pub mod runtime;
pub mod shared_config;
pub mod shared_state;
mod standard_licenses;
pub mod storage;
pub mod wasm;
pub mod zenoh_net;
pub mod zenoh_proto;

pub use asyncapi::{
    AsyncApiChannel, AsyncApiComponents, AsyncApiInfo, AsyncApiOperation, AsyncApiReply,
    AsyncApiSpec, ChannelLocality, CompiledAsyncApi, DefaultPermission, OperationAction,
    OperationMode, PayloadValidator,
};
pub use auth::{
    AuthGate, CentralEntry, CentralPrefsSnapshot, CredentialError, PeerAuth, PeerCredential,
    RouterAuth, derive_remote_token, forget_central, list_centrals, load_central_prefs,
    peer_connect_id, remember_central, remember_token, set_current_central, stored_token,
};
pub use build_info::{
    BUILD_FLAVOR, BUILD_INFO, BUILD_VERSION_LONG, BuildFlavor, BuildInfo, REPO_URL,
};

pub use host::{DEFAULT_PORT, RidePaths, default_build_flavor, set_default_build_flavor};

pub use module::{
    BatchInstallItem, BatchInstallReport, CandidateCatalog, CandidateCatalogSnapshot,
    CandidateInstallStatus, CandidateModuleEntry, CandidateModuleView, CandidateSourceConfig,
    CandidateSourceView, CanonicalId, ModuleReport, ModuleRpcExt, ModuleView, RemoteModulePreview,
    SemVer, bus_loader, mount_module_loader, storage_key, version_satisfies,
};

pub use permission_broker::{
    ApprovalBroker, DEFAULT_PROMPT_TIMEOUT, PermissionChannel, PermissionOp, PermissionRpcExt,
    mount_permission_control,
};
pub use permissions::{
    EnsureMode, MAX_CALL_CHAIN_DEPTH, PERMISSIONS_CHANNEL, PERMISSIONS_ENSURE_CHANNEL,
    PERMISSIONS_GUIDE_CHANNEL, PERMISSIONS_PENDING_CHANNEL, PendingApprovalRequest,
    PermissionDecision, PermissionDefinitionView, PermissionEnsureRequest,
    PermissionEnsureResponse, PermissionEnsureStatus, PermissionGrantView, PermissionGrants,
    PermissionGuideNotice, RuntimeApprovalDecision, VIRTUAL_CLIPBOARD_READ,
    VIRTUAL_CLIPBOARD_WRITE, VIRTUAL_HOST_EXEC, VIRTUAL_HOST_FS, builtin_kernel_definitions,
    lookup_grant, module_permission_settings_route, resolve_channel_definition,
};
pub use zenoh_net::{
    CentralPresence, CentralPresenceWatcher, ProbeReply, ZenohRpc, local_locator,
    locator_is_loopback, login, normalize_locator, probe,
};

pub use runtime::{
    ConnectionState, KERNEL_FLUSH_CHANNEL, KernelBootError, KernelConfig, KernelRuntime,
    ModuleSyncState, ModulesUpdated, MountedModule, ShellStatsHook, SyncReason, SyncedModule,
};

pub use shared_config::{
    KERNEL_CONFIG_CHANGED_CHANNEL, KERNEL_CONFIG_PREFIX, KERNEL_CONFIG_RELOAD_CHANNEL,
    RESERVED_CONFIG_SECTIONS, SharedConfigStore, is_reserved_section, is_valid_section_name,
    mount_shared_config, read_disk_object, update_config_object, write_disk_object_atomic,
};
pub use shared_state::{
    KERNEL_STATE_CHANGED_CHANNEL, KERNEL_STATE_READ_CHANNEL, KERNEL_STATE_WRITE_PREFIX,
    MAX_SHARED_STATE_BYTES, SharedStateMap, SharedStateStore, SharedStateUpdate,
    is_valid_state_key, mount_shared_state,
};
pub use wasm::{
    Bus, BusModule, ClusterResourceSnapshot, Delivery, DeliveryMeta, HostExtension, KernelError,
    ModuleContext, ModuleKey, ModuleManifest, ModuleResourceStats, NodeResourceSnapshot, NodeRole,
    Orchestrator, PROTOCOL_VERSION, ProcessResourceStats, RESOURCE_LOG_INTERVAL,
    RESOURCE_LOG_RETENTION_MS, RequestOptions, ResourceLogEntry, ResourceLogStore,
    ShellProcessOverlay, WasmModule, WasmRuntime, bindings, kernel_protocol_mismatch_warning,
    module_compatibility_warnings, sample_process_stats, sample_self_process_stats,
    wit_interface_matches,
};

pub use about::{
    APP_LICENSE, AboutGatherWarning, AboutReport, AboutSourceKind, AboutSourceSummary,
    AggregatedDependency, CentralAboutInfo, DeclaredDependency, InstalledModuleLicense,
    LicenseGroup, LicenseManifest,
};
/// Install the `ring` provider as the process-wide rustls default. Zenoh TLS/QUIC
/// transports and OCI clients read it via `CryptoProvider::get_default()`;
/// idempotent across calls.
pub use foundation::ensure_rustls_provider;
pub use standard_licenses::standard_license_text;
