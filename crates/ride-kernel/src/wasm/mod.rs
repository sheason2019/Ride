//! Declarative WASIp3 protocol `ride:kernel@0.4.0`: WIT-generated typed
//! records, together with the host-side `module.json` model ([`ModuleManifest`],
//! [`NodeRole`], [`ChannelVisibility`], [`ListenSpec`], [`ChannelApproval`],
//! [`DangerousPermission`]), [`Bus`], [`Orchestrator`], [`BusModule`],
//! [`HostExtension`], and the Wasmtime 51 Component Model runtime ([`WasmRuntime`]).

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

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

/// Host extension injected into [`WasmRuntime`] outside `ride-kernel`
/// (e.g. `ride:tauri@0.2.0` or `ride:ratatui@0.3.0`).
pub trait HostExtension: Send + Sync + 'static {
    /// Human-readable extension identifier (used for diagnostics).
    fn name(&self) -> &str;

    /// Registers WIT interfaces onto the component `Linker`.
    fn add_to_linker(
        &self,
        linker: &mut wasmtime::component::Linker<HostState>,
    ) -> wasmtime::Result<()>;

    /// Initializes any per-store state inside `HostState` before instantiation.
    fn on_store_init(&self, _state: &mut HostState) {}
}

/// The WIT protocol version of `ride:kernel`.
pub const PROTOCOL_VERSION: &str = "0.4.0";

/// The raw WIT source defining `ride:kernel@0.4.0` (WASIp3).
pub const WIT_DEFINITION: &str = include_str!("../../wit/kernel.wit");

fn default_protocol() -> String {
    PROTOCOL_VERSION.to_string()
}

/// The WIT interface every isomorphic module implements as its entry point.
pub const MODULE_GUEST_IFACE: &str = "ride:kernel/module-guest@0.4.0";

/// Unified declarative module interface for strongly-typed WIT components
/// and kernel-native modules.
pub trait BusModule: Send + Sync + 'static {
    fn manifest(&self) -> ModuleManifest;

    fn permissions(&self) -> BundlePermissions {
        BundlePermissions::default()
    }

    /// Approved channels granting this module access to `protect`ed bus channels.
    fn approved_channels(&self) -> Vec<ChannelApproval> {
        Vec::new()
    }

    /// The host path a guest's `/bundle` mount maps to, when mounted from a bundle.
    fn sandbox_dir(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// The host path a guest's `/assets` mount maps to, when `assets` are present.
    fn assets_dir(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// Whether this module exports a given WIT interface (`ride:pkg/iface@ver`).
    fn exports_interface(&self, _iface: &str) -> bool {
        false
    }

    /// Whether this module currently holds an active runtime subscription on `channel`.
    /// Native modules statically follow `manifest().listens`.
    fn is_subscribed(&self, channel: &str) -> bool {
        self.manifest().listen_spec(channel).is_some()
    }

    /// Active runtime subscription channels held by this module.
    fn active_subscriptions(&self) -> Vec<String> {
        Vec::new()
    }

    /// Start the module instance and await its readiness barrier (`ready()` or
    /// clean dormant `Ok(())` return). Native modules start immediately.
    fn start(&self, _bus: &Bus) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// Deliver one chain invocation to this module.
    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let _ = (bus, invocation);
        Box::pin(async {
            Err(format!(
                "module `{}` cannot receive channel deliveries",
                self.manifest().id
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

    /// Close business routing and wait (bounded by [`DRAIN_TIMEOUT`]) for this
    /// module instance to finish active work and exit cleanly.
    fn drain(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    /// Finalize shutdown if still running and report `start` failure if any.
    fn teardown(&self) -> BoxFuture<'_, Option<Result<(), String>>> {
        Box::pin(async { None })
    }
}

pub(crate) mod bus;
pub(crate) mod dispatch;
mod host;
pub(crate) mod lifecycle;
pub mod manifest;
pub mod network;
pub mod routing;
pub mod topology;

pub(crate) use bus::Lifecycle;
pub(crate) use bus::place;
pub use bus::{Bus, Orchestrator};
pub use dispatch::{CallOptions, ChainOutcome, GatherOptions};
pub(crate) use manifest::validate_module_patterns;
pub use manifest::{
    BundleContext, BundlePermissions, ChannelApproval, ChannelVisibility, DangerousPermission,
    ListenSpec, ModuleManifest, NodeRole, wit_interface_matches,
};
pub(crate) use network::NetworkHub;
pub use network::{
    ATTR_BYTES, ATTR_CHANNEL, ATTR_INCLUDE_BYTES, ATTR_TO, ContributionData, DRAIN_TIMEOUT,
    EGRESS_CHANNEL, LINK_ERROR_CHANNEL, LINK_GONE_CHANNEL, LINK_UP_CHANNEL, ListenerInvocation,
    MACHINE_JOIN_CHANNEL, MACHINE_LEAVE_CHANNEL, MAX_CHAIN_DEPTH, SERVICE_CHANGED_CHANNEL,
    TEARDOWN_TIMEOUT,
};
pub use topology::{
    BusOrderConfig, BusTopology, ChannelTopology, ModuleKey, TopologyEntry, WaitingModule,
};

#[cfg(test)]
mod tests;
