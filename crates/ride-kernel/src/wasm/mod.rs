//! Minimal WASIp3 protocol `ride:kernel@0.1.2`: WIT-generated typed
//! records, Wasmtime 52 Component Model sandbox ([`WasmRuntime`]), and an
//! in-memory NATS-Core-style message bus (`request` / `gather` / `publish`).

use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

pub use crate::asyncapi::{
    AsyncApiSpec, ChannelLocality, CompiledAsyncApi, DefaultPermission, OperationAction,
    OperationMode, PayloadValidator,
};
pub use crate::foundation::{
    KernelError, LINK_UP_CHANNEL, MODULE_GUEST_IFACE, ModuleKey, NodeRole, PROTOCOL_VERSION,
};
pub use crate::permissions::{
    PermissionDecision, PermissionDefinitionView, PermissionGrantView, PermissionGrants,
    RuntimeApprovalDecision,
};
pub use crate::zenoh_proto::wasm_executor;
pub use crate::zenoh_proto::{
    BusCongestion, BusPriority, ContributionData, DeliveryStream, GatherOptions, GatherScope,
    LivelinessEventData, PublishTarget, RequestNode, RequestOptions,
};
pub(crate) use crate::zenoh_proto::{ZenohGuard, run_zenoh_sync};
pub use bindings::ride::kernel::{process, sys};
pub use host::HostState;
#[cfg(test)]
pub(crate) use host::cwasm_file_prefix;
pub use host::pipe_stream;
pub(crate) use host::telemetry;
pub use host::{
    ClusterResourceSnapshot, ModuleResourceStats, NodeResourceSnapshot, ProcessResourceStats,
    RESOURCE_LOG_INTERVAL, RESOURCE_LOG_RETENTION_MS, ResourceLogEntry, ResourceLogStore,
    ShellProcessOverlay, WasmModule, WasmRuntime, bindings, sample_process_stats,
    sample_self_process_stats,
};

/// Host extension injected into [`WasmRuntime`] outside `ride-kernel`
/// (e.g. `ride:ratatui@0.1.2`).
pub trait HostExtension: Send + Sync + 'static {
    fn name(&self) -> &str;

    fn add_to_linker(
        &self,
        linker: &mut wasmtime::component::Linker<HostState>,
    ) -> wasmtime::Result<()>;

    fn on_store_init(&self, _state: &mut HostState) {}
}

/// Grace window waiting for active deliveries during graceful retirement.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Grace window waiting for `start(ctx)` to return after teardown signal.
pub const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryMeta {
    pub channel: String,
    pub caller: ModuleKey,
    pub peer: Option<String>,
    pub call_chain: Vec<ModuleKey>,
}

#[derive(Debug, Clone)]
pub struct Delivery {
    pub meta: DeliveryMeta,
    pub subscription: String,
    pub payload: Vec<u8>,
}

/// Options governing `Bus::publish_from`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublishOptions {
    pub target: PublishTarget,
    pub ordering_key: Option<String>,
    pub congestion: BusCongestion,
    pub priority: BusPriority,
    pub express: bool,
    pub trace_id: Option<u64>,
}

pub type HttpRequest = http::Request<axum::body::Body>;
pub type HttpResponse = http::Response<axum::body::Body>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpDispatchError {
    Unavailable(String),
    BadGateway(String),
}

/// Unified declarative module interface for WASM components and native stubs.
pub trait BusModule: Send + Sync + 'static {
    fn manifest(&self) -> ModuleManifest;

    fn grants(&self) -> PermissionGrants {
        PermissionGrants::new()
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

    fn is_active(&self) -> bool {
        true
    }

    fn handles_http(&self) -> bool {
        false
    }

    fn handle_http(
        &self,
        req: HttpRequest,
    ) -> BoxFuture<'_, Result<HttpResponse, HttpDispatchError>> {
        let _ = req;
        Box::pin(async {
            Err(HttpDispatchError::BadGateway(format!(
                "module `{}` does not export `wasi:http/handler@0.3.0`",
                self.manifest().id
            )))
        })
    }

    fn subscriptions(&self) -> Vec<String> {
        Vec::new()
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

    fn abort_actor(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn resource_stats(&self) -> Option<ModuleResourceStats> {
        None
    }
}

mod authz;
pub(crate) mod bus;
pub(crate) mod dispatch;
mod host;
mod inbound;
pub(crate) mod lifecycle;
pub mod manifest;

pub(crate) use bus::Lifecycle;
pub use bus::{Bus, Orchestrator, WeakBus};
pub use manifest::{
    ModuleContext, ModuleManifest, kernel_protocol_mismatch_warning, module_compatibility_warnings,
    wit_interface_matches,
};

pub(crate) fn until_retired(
    stream: DeliveryStream,
    retired: Option<tokio::sync::watch::Receiver<bool>>,
) -> DeliveryStream {
    let Some(retired) = retired else {
        return stream;
    };
    futures::stream::unfold(
        (Some(stream), retired),
        |(mut stream_opt, mut retired)| async move {
            if *retired.borrow() {
                return None;
            }
            let stream = stream_opt.as_mut()?;
            tokio::select! {
                _ = retired.changed() => None,
                item = stream.next() => item.map(|chunk| (chunk, (stream_opt, retired))),
            }
        },
    )
    .boxed()
}

pub(crate) fn guard_peer_stream(
    inner: DeliveryStream,
    linked: tokio::sync::watch::Receiver<bool>,
) -> DeliveryStream {
    futures::stream::unfold(Some(inner), move |mut stream_opt| {
        let mut linked = linked.clone();
        async move {
            loop {
                if !*linked.borrow() {
                    return None;
                }
                let stream = stream_opt.as_mut()?;
                tokio::select! {
                    res = linked.changed() => {
                        if res.is_err() || !*linked.borrow() {
                            return None;
                        }
                    }
                    item = stream.next() => {
                        return item.map(|chunk| (chunk, stream_opt));
                    }
                }
            }
        }
    })
    .boxed()
}

#[cfg(test)]
pub(crate) mod tests;
