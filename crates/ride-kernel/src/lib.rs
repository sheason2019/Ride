//! The pure WASIp3 microkernel (`ride:kernel@0.1.0`): declarative [`BusModule`] /
//! [`Bundle`] / [`Orchestrator`] routing, Wasmtime 50 Component Model execution,
//! and native host OS/HTTP/WebSocket capabilities ([`host`]).

pub mod host;
pub mod wasm;

pub use wasm::{
    Bundle, BundleManifest, BundleTargets, Bus, BusModule, Capability, Frame, ModuleManifest,
    ModuleTarget, Orchestrator, PROTOCOL_VERSION, WIT_DEFINITION, WasmModule, WasmRuntime,
    bindings,
};
