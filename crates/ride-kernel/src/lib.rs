//! The pure WASIp3 microkernel (`ride:kernel@0.1.0`): declarative [`BusModule`] /
//! [`Bundle`] / [`Orchestrator`] routing, Wasmtime 50 Component Model execution,
//! native host OS/HTTP/WebSocket capabilities ([`host`]), and the Wasm-backed
//! [`KernelClient`] / [`DaemonClient`] ([`client`]).

pub mod client;
pub mod host;
pub mod wasm;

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
    BundleManifest, Bus, BusError, BusModule, CallContext, Capability, ChatImage, ChatPart,
    ChatRow, Frame, InboxLine, MenuAnswer, MenuItem, MenuKind, ModelView, ModuleManifest,
    ModulePhase, ModuleTarget, NarratorView, Orchestrator, PROTOCOL_VERSION, ResourceSnapshot,
    RowSlot, SenderView, WIT_DEFINITION, WasmModule, WasmRuntime, WithdrawnView, bindings,
    ui_bindings,
};
