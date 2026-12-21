//! Minimal WASIp3 protocol `ride:kernel@0.1.2`: WIT-generated typed
//! records, Wasmtime 51 Component Model sandbox ([`WasmRuntime`]), and an
//! in-memory NATS-Core-style message bus (`request` / `gather` / `publish`).

use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

pub use bindings::ride::kernel::{process, sys};
pub use host::HostState;
pub(crate) use host::ZenohGuard;
pub use host::pipe_stream;
pub(crate) use host::run_zenoh_sync;
pub use host::wasm_executor;
pub use host::{WasmModule, WasmRuntime, bindings};

mod error;
pub use error::KernelError;

/// Host extension injected into [`WasmRuntime`] outside `ride-kernel`
/// (e.g. `ride:tauri@0.1.2` or `ride:ratatui@0.1.2`).
pub trait HostExtension: Send + Sync + 'static {
    fn name(&self) -> &str;

    fn add_to_linker(
        &self,
        linker: &mut wasmtime::component::Linker<HostState>,
    ) -> wasmtime::Result<()>;

    fn on_store_init(&self, _state: &mut HostState) {}
}

/// The WIT protocol version of `ride:kernel`.
pub const PROTOCOL_VERSION: &str = "0.1.2";

/// The raw WIT source defining `ride:kernel@0.1.2` (WASIp3).
pub const WIT_DEFINITION: &str = include_str!("../../wit/kernel.wit");

fn default_protocol() -> String {
    PROTOCOL_VERSION.to_string()
}

/// The WIT interface every isomorphic module implements as its entry point.
pub const MODULE_GUEST_IFACE: &str = "ride:kernel/module-guest@0.1.2";

/// Grace window waiting for active deliveries during graceful retirement.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Grace window waiting for `start(ctx)` to return after teardown signal.
pub const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2);

pub const LINK_UP_CHANNEL: &str = "host/kernel#link/up";

/// Unforgeable global module identifier (`CanonicalId` or `host/<name>`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModuleKey(pub String);

impl ModuleKey {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn host(name: impl AsRef<str>) -> Self {
        Self(format!("host/{}", name.as_ref()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_host(&self) -> bool {
        self.0.starts_with("host/") || self.0 == "host"
    }
}

impl fmt::Display for ModuleKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryMeta {
    pub channel: String,
    pub caller: ModuleKey,
    pub peer: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Delivery {
    pub meta: DeliveryMeta,
    pub subscription: String,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContributionData {
    pub source: ModuleKey,
    pub outcome: Result<Vec<u8>, String>,
}

/// Node routing target for `Bus::request_from` / `Bus::request_stream_from`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RequestNode {
    #[default]
    Auto,
    Local,
    Center,
    Peer(String),
}

/// Host options for `Bus::request_from` matching `ride:kernel/bus.request-options`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestOptions {
    pub node: RequestNode,
    pub allow_draining: bool,
    pub target: Option<ModuleKey>,
    pub timeout_ms: Option<u64>,
}

/// Destination scope for `Bus::publish_from` matching `ride:kernel/bus.publish-target`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PublishTarget {
    #[default]
    Broadcast,
    Local,
    Center,
    Peer(String),
}

/// Zenoh congestion-control policy matching `ride:kernel/bus.congestion-control`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusCongestion {
    #[default]
    Drop,
    Block,
}

/// Zenoh priority class matching `ride:kernel/bus.priority`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusPriority {
    RealTime,
    InteractiveHigh,
    InteractiveLow,
    DataHigh,
    #[default]
    Data,
    DataLow,
    Background,
}

/// Options governing `Bus::publish_from`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublishOptions {
    pub target: PublishTarget,
    pub ordering_key: Option<String>,
    pub congestion: BusCongestion,
    pub priority: BusPriority,
    pub express: bool,
}

/// Presence event yielded by guest liveliness subscriptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivelinessEventData {
    pub channel: String,
    pub caller: ModuleKey,
    pub peer: Option<String>,
    pub alive: bool,
}

/// Stream of reply chunks yielded by `request-stream` / `deliver_stream`.
pub type DeliveryStream = BoxStream<'static, Result<Vec<u8>, String>>;

/// Unified declarative module interface for WASM components and native stubs.
pub trait BusModule: Send + Sync + 'static {
    fn manifest(&self) -> ModuleManifest;

    fn permissions(&self) -> BundlePermissions {
        BundlePermissions::default()
    }

    fn sandbox_dir(&self) -> Option<std::path::PathBuf> {
        None
    }

    fn assets_dir(&self) -> Option<std::path::PathBuf> {
        None
    }

    fn exports_interface(&self, _iface: &str) -> bool {
        false
    }

    fn subscriptions(&self) -> Vec<String> {
        Vec::new()
    }

    fn is_subscribed(&self, channel: &str) -> bool {
        self.subscriptions().iter().any(|ch| ch == channel)
    }

    fn start(&self, _bus: &Bus) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn deliver(&self, bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        let _ = (bus, delivery);
        Box::pin(async {
            Err(format!(
                "module `{}` cannot receive channel deliveries",
                self.manifest().id
            ))
        })
    }

    fn deliver_kernel(
        &self,
        bus: &Bus,
        delivery: Delivery,
    ) -> BoxFuture<'_, Result<Vec<u8>, KernelError>> {
        let fut = self.deliver(bus, delivery);
        Box::pin(async move { fut.await.map_err(KernelError::Refused) })
    }

    fn deliver_stream(
        &self,
        bus: &Bus,
        delivery: Delivery,
    ) -> BoxFuture<'_, Result<DeliveryStream, String>> {
        let fut = self.deliver(bus, delivery);
        Box::pin(async move {
            let bytes = fut.await?;
            let stream = if bytes.is_empty() {
                futures::stream::empty().boxed()
            } else {
                futures::stream::once(async move { Ok(bytes) }).boxed()
            };
            Ok(stream)
        })
    }

    fn deliver_publish(&self, bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<(), String>> {
        let fut = self.deliver(bus, delivery);
        Box::pin(async move { fut.await.map(drop) })
    }

    fn drain(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn teardown(&self) -> BoxFuture<'_, Option<Result<(), String>>> {
        Box::pin(async { None })
    }
}

pub(crate) mod bus;
pub(crate) mod dispatch;
mod host;
pub(crate) mod lifecycle;
pub mod manifest;

pub(crate) use bus::Lifecycle;
pub use bus::{Bus, Orchestrator};
pub use manifest::{
    BundleContext, BundlePermissions, DangerousPermission, ModuleManifest, NodeRole,
    wit_interface_matches,
};

#[cfg(test)]
mod tests;
