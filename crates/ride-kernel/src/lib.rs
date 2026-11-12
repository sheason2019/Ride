//! The pure WASIp3 microkernel (`ride:kernel@0.1.0`): declarative [`BusModule`] /
//! [`Bundle`] / [`Orchestrator`] routing, Wasmtime 50 Component Model execution,
//! native host OS/HTTP/WebSocket capabilities ([`host`]), and the Wasm-backed
//! [`KernelClient`] / [`DaemonClient`] ([`client`]).

pub mod auth;
pub mod client;
pub mod host;
pub mod wasm;

pub use auth::{
    ACCESS_TTL, AuthGate, ClientCredential, CredentialError, SESSION_COOKIE, Stretch, TokenIssuer,
    proof, remember_token, session_cookie, stored_token,
};

pub use client::{
    ClientMeta, DaemonClient, KernelClient, MAX_MEDIA_BYTES, ReplicaHandle, image_type,
    resource_line,
};
pub use host::{
    DEFAULT_PORT, Daemon, DaemonConfig, DaemonError, RidePaths, daemon_url, declare_machine,
    is_loopback, local_url,
};
pub use wasm::{
    AgentView, AskAnswerView, AskOptionView, AskQuestionView, AttachmentInput, Bundle,
    BundleContext, BundleManifest, BundlePermissions, Bus, BusError, BusModule, ChatImage,
    ChatPart, ChatRow, ClientCall, ClientReply, DangerousPermission, EventFunction, EventInterface,
    EventInvocation, EventSchema, EventShape, InboxLine, MenuAnswer, MenuItem, MenuKind, ModelView,
    ModuleManifest, ModulePhase, ModuleTarget, Orchestrator, PROTOCOL_VERSION, ResourceSnapshot,
    RowSlot, SenderView, Val, ViewSelector, WIT_DEFINITION, WasmModule, WasmRuntime, WithdrawnView,
    bindings, disambiguate_names, http_gateway, task, wit_interface_matches, workspace, ws_gateway,
};
