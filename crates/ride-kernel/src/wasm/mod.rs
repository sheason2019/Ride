//! Declarative WASIp3 protocol `ride:kernel@0.1.0`: WIT-generated typed
//! records, together with the host-side `bundle.json` model ([`BundleManifest`],
//! [`ModuleManifest`], [`ModuleTarget`], [`ModulePhase`],
//! [`DangerousPermission`]), [`Bus`], [`BusModule`], [`Orchestrator`], and the
//! Wasmtime 50 Component Model runtime ([`WasmRuntime`]). The kernel knows
//! no module's contract and hosts no copy of WASI: each wasm crate carries
//! its own `wit/` with, under `deps/`, exactly the contracts it needs.
//!
//! The pieces live beside this file and are re-exported here, so every path
//! that reads `crate::wasm::X` keeps working:
//!
//! * `manifest` — the `bundle.json` model and the semver rule for interface
//!   names;
//! * `network` — the chain a guest's `emit` opens and the keys it carries;
//! * `bus` — the module table, the orchestrator, and the install surface's
//!   view of both;
//! * `routing` — which listeners a chain walks, draining instances included;
//! * `lifecycle` — mount, swap, and unmount without stopping the bus;
//! * `host` — the Wasmtime runtime and the host capabilities it exposes.
//!
//! What stays here is the protocol's own vocabulary: the version, the raw WIT,
//! the error record's constructors, the [`BusModule`] trait every module
//! implements, and the two interface names a module is looked up by.

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use tokio::sync::mpsc::UnboundedSender;
use wasmtime::component::{ComponentExportIndex, Resource};

pub use bindings::ride::kernel::{process, sys};
pub use host::HostState;
pub use host::pipe_stream;
pub use host::wasm_executor;
pub use host::{WasmModule, WasmRuntime, bindings};

mod error;
pub use error::KernelError;

/// One strongly-typed call executed inside a module's concurrent store.
pub type InstanceTask = Box<
    dyn for<'a> FnOnce(
            &'a wasmtime::component::Accessor<HostState>,
            &'a wasmtime::component::Instance,
        ) -> BoxFuture<'a, Result<Box<dyn std::any::Any + Send>, KernelError>>
        + Send,
>;

/// The WIT protocol version of `ride:kernel`.
pub const PROTOCOL_VERSION: &str = "0.1.0";

/// The raw WIT source defining `ride:kernel@0.1.0` (WASIp3). One `../` more
/// than the old `wasm.rs` had: this file sits a directory deeper.
pub const WIT_DEFINITION: &str = include_str!("../../wit/kernel.wit");

fn default_protocol() -> String {
    PROTOCOL_VERSION.to_string()
}

/// The WIT interface a module implements to hear a channel.
pub const NETWORK_LISTENER_IFACE: &str = "ride:kernel/ride-network-guest@0.1.0";

/// The WIT interface carrying a module's optional lifecycle hooks.
pub const MODULE_LIFECYCLE_IFACE: &str = "ride:kernel/ride-module-guest@0.1.0";

/// The unified declarative module interface for strongly-typed WIT exports.
pub trait BusModule: Send + Sync + 'static {
    fn manifest(&self) -> ModuleManifest;

    /// Bundle name owning this module, when mounted from a bundle.
    fn bundle_name(&self) -> Option<&str> {
        None
    }

    /// Which engine this instance is, when the module is the daemon's own
    fn permissions(&self) -> BundlePermissions {
        BundlePermissions::default()
    }

    /// The host path a guest's `/bundle` mount maps to, when this module came
    /// from a bundle. Native modules have no sandbox of their own.
    fn sandbox_dir(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// Call this module's `handle(channel, ctx)` listener entry point.
    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let _ = (bus, invocation);
        Box::pin(async {
            Err(format!(
                "module `{}` does not export a network listener",
                self.manifest().name
            ))
        })
    }

    fn run_instance(
        &self,
        bus: &Bus,
        task: InstanceTask,
    ) -> BoxFuture<'_, Result<Box<dyn std::any::Any + Send>, KernelError>> {
        let _ = (bus, task);
        Box::pin(async { Err(KernelError::not_found("instance")) })
    }

    /// The guest's `init(m)` hook, when it exports one: run on a replacement
    /// instance before the table swaps, and doubling as the swap's health
    /// probe — an error here keeps the mounted instance serving. `None` for a
    /// module with no hook, which mounts and swaps exactly as before.
    fn init(&self, bus: &Bus) -> BoxFuture<'_, Option<Result<(), String>>> {
        let _ = bus;
        Box::pin(async { None })
    }

    /// The guest's `teardown()` hook, when it exports one: run on a retiring
    /// instance after it drained, before its store is aborted.
    fn teardown(&self) -> BoxFuture<'_, Option<Result<(), String>>> {
        Box::pin(async { None })
    }

    /// Refuse new calls and wait (bounded by [`DRAIN_TIMEOUT`]) for the calls
    /// already running to finish. A no-op for modules without an instance.
    fn drain(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

pub(crate) mod bus;
mod host;
pub(crate) mod lifecycle;
pub mod manifest;
pub mod network;
pub mod routing;

pub(crate) use bus::Lifecycle;
pub(crate) use bus::place;
pub use bus::{Bus, Orchestrator, Placement};
pub(crate) use manifest::validate_module_patterns;
pub use manifest::{
    BundleContext, BundleManifest, BundlePermissions, DangerousPermission, ModuleManifest,
    ModulePhase, ModuleTarget, ModuleTuiCommand, ModuleTuiManifest, ModuleTuiPresentation,
    ModuleTuiRoute, ModuleUiManifest, ModuleUiMode, ModuleUiPlacement, ModuleUiRoute, ModuleUiSlot,
    ModuleUiTrust, wit_interface_matches,
};
pub(crate) use network::NetworkHub;
pub use network::{
    CHAIN_BYTES, CHAIN_CALLBACK, CHAIN_CALLER_BUNDLE, CHAIN_CALLER_MODULE, CHAIN_CHANNEL,
    CHAIN_CONTINUE, CHAIN_OPTIONAL, CHAIN_PEER, CHAIN_REQUEST, CHAIN_TARGET_BUNDLE,
    CHAIN_TARGET_MODULE, CHAIN_TO, DRAIN_TIMEOUT, EGRESS_CHANNEL, LINK_ERROR_CHANNEL,
    LINK_GONE_CHANNEL, LINK_UP_CHANNEL, ListenerInvocation, MACHINE_JOIN_CHANNEL,
    MACHINE_LEAVE_CHANNEL, NetworkContext, TEARDOWN_TIMEOUT,
};
pub use routing::Route;

#[cfg(test)]
mod tests;
