//! Ultra-thin Wasmtime 52 sub-module instance primitive (`ride:kernel-boot/host-wasm`).
//!
//! Instantiates a pure-MQ `ride-module` component inside an isolated Store with
//! preopens, env, memory limiter, and real telemetry counters. Every `mq` call
//! is forwarded directly to Kernel's `mq-interceptor` stamped with the
//! unforgeable `instance_id`. Zero Ride protocol or lifecycle state lives here.

use std::sync::Arc;

use futures::StreamExt;
use futures::stream::BoxStream;
use tokio::sync::{mpsc, watch};
use wasmtime::Store;
use wasmtime::component::{
    Accessor, Component, HasSelf, Linker, Resource, ResourceTable, StreamReader,
};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::mq::wasm_executor;
use crate::wasm::KernelError;
use crate::wasm::host::telemetry::{ModuleTelemetry, PollTimedFuture, TrackedResourceLimiter};
use crate::wasm::host::{TypedProducer, WasmRuntime};

use super::boot_bindings::ride::kernel_boot::host_monitor::InstanceMetrics;
use super::boot_bindings::ride::kernel_boot::host_wasm::SpawnConfig;
use super::{
    KernelOp, interceptor_declare_liveliness, interceptor_drop_liveliness, interceptor_publish,
    interceptor_subscribe, interceptor_subscribe_liveliness,
};

mod sub_bindings {
    wasmtime::component::bindgen!({
        path: "wit-boot",
        world: "ride-module",
        exports: { default: async },
        with: {
            "ride:kernel-boot/mq.liveliness-token": crate::wasm::kernel_host::sub_wasm::SubLivelinessToken,
        },
    });
}

use sub_bindings::ride::kernel_boot::mq as smq;

/// Host resource backing `ride:kernel-boot/mq.liveliness-token` inside a sub-module Store.
pub struct SubLivelinessToken {
    instance_id: u64,
    token_id: u64,
    op_tx: mpsc::UnboundedSender<KernelOp>,
}

impl Drop for SubLivelinessToken {
    fn drop(&mut self) {
        interceptor_drop_liveliness(&self.op_tx, self.instance_id, self.token_id);
    }
}

struct SubWasmState {
    instance_id: u64,
    op_tx: mpsc::UnboundedSender<KernelOp>,
    wasi: WasiCtx,
    table: ResourceTable,
    limiter: TrackedResourceLimiter,
}

impl WasiView for SubWasmState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl smq::Host for SubWasmState {
    fn is_closed(&mut self) -> bool {
        self.op_tx.is_closed()
    }
}

impl smq::HostLivelinessToken for SubWasmState {
    fn drop(&mut self, rep: Resource<SubLivelinessToken>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep)?;
        Ok(())
    }
}

fn caller(
    accessor: &Accessor<SubWasmState, HasSelf<SubWasmState>>,
) -> (u64, mpsc::UnboundedSender<KernelOp>) {
    accessor.with(|mut access| {
        let st = access.get();
        (st.instance_id, st.op_tx.clone())
    })
}

impl smq::HostWithStore<SubWasmState> for HasSelf<SubWasmState> {
    async fn publish(
        accessor: &Accessor<SubWasmState, Self>,
        topic: String,
        payload: Vec<u8>,
    ) -> Result<(), String> {
        let (instance_id, op_tx) = caller(accessor);
        interceptor_publish(&op_tx, instance_id, topic, payload).await
    }

    async fn subscribe(
        accessor: &Accessor<SubWasmState, Self>,
        pattern: String,
    ) -> Result<StreamReader<smq::Message>, String> {
        let (instance_id, op_tx) = caller(accessor);
        let stream: BoxStream<'static, Result<smq::Message, KernelError>> =
            interceptor_subscribe(&op_tx, instance_id, pattern)
                .await?
                .map(|m| {
                    Ok(smq::Message {
                        topic: m.topic,
                        payload: m.payload,
                    })
                })
                .boxed();
        accessor
            .with(|mut access| {
                StreamReader::new(
                    &mut access,
                    TypedProducer {
                        stream,
                        on_error: None,
                    },
                )
            })
            .map_err(|err| err.to_string())
    }

    async fn declare_liveliness(
        accessor: &Accessor<SubWasmState, Self>,
        key: String,
    ) -> Result<Resource<SubLivelinessToken>, String> {
        let (instance_id, op_tx) = caller(accessor);
        let token_id = interceptor_declare_liveliness(&op_tx, instance_id, key).await?;
        accessor
            .with(|mut access| {
                access.get().table.push(SubLivelinessToken {
                    instance_id,
                    token_id,
                    op_tx,
                })
            })
            .map_err(|err| err.to_string())
    }

    async fn subscribe_liveliness(
        accessor: &Accessor<SubWasmState, Self>,
        pattern: String,
        history: bool,
    ) -> Result<StreamReader<smq::LivelinessEvent>, String> {
        let (instance_id, op_tx) = caller(accessor);
        let stream: BoxStream<'static, Result<smq::LivelinessEvent, KernelError>> =
            interceptor_subscribe_liveliness(&op_tx, instance_id, pattern, history)
                .await?
                .map(|ev| {
                    Ok(smq::LivelinessEvent {
                        key: ev.key,
                        alive: ev.alive,
                    })
                })
                .boxed();
        accessor
            .with(|mut access| {
                StreamReader::new(
                    &mut access,
                    TypedProducer {
                        stream,
                        on_error: None,
                    },
                )
            })
            .map_err(|err| err.to_string())
    }
}

/// Live local WASM instance scheduled by `ride-kernel.wasm`.
/// Dropping terminates its Store immediately.
pub(super) struct WasmInstance {
    telemetry: Arc<ModuleTelemetry>,
    exit_rx: watch::Receiver<Option<Result<(), String>>>,
    abort: tokio::task::AbortHandle,
}

impl Drop for WasmInstance {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

impl WasmInstance {
    pub(super) fn spawn(
        runtime: &WasmRuntime,
        wasm: &[u8],
        config: SpawnConfig,
        op_tx: mpsc::UnboundedSender<KernelOp>,
    ) -> Result<Arc<Self>, String> {
        runtime.ensure_epoch_ticker();
        let component: Component = runtime.compile_bytes(wasm)?;
        let engine = runtime.engine().clone();
        let telemetry = Arc::new(ModuleTelemetry::new());
        telemetry.mark_started();

        let (exit_tx, exit_rx) = watch::channel(None);
        let telemetry_c = Arc::clone(&telemetry);
        let abort = wasm_executor()
            .spawn(async move {
                let res = run_instance(&engine, component, config, op_tx, telemetry_c).await;
                let _ = exit_tx.send(Some(res));
            })
            .abort_handle();

        Ok(Arc::new(Self {
            telemetry,
            exit_rx,
            abort,
        }))
    }

    pub(super) async fn wait_exit(&self) -> Result<(), String> {
        let mut rx = self.exit_rx.clone();
        loop {
            if let Some(res) = rx.borrow().clone() {
                return res;
            }
            if rx.changed().await.is_err() {
                return Err("wasm instance terminated".to_string());
            }
        }
    }

    pub(super) fn metrics(&self) -> InstanceMetrics {
        let snap = self.telemetry.snapshot("", true, 0, 0);
        InstanceMetrics {
            memory_bytes: snap.wasm_memory_bytes,
            memory_peak_bytes: snap.wasm_memory_peak_bytes,
            cpu_time_us: snap.cpu_time_us,
        }
    }
}

async fn run_instance(
    engine: &wasmtime::Engine,
    component: Component,
    config: SpawnConfig,
    op_tx: mpsc::UnboundedSender<KernelOp>,
    telemetry: Arc<ModuleTelemetry>,
) -> Result<(), String> {
    let mut wasi_builder = WasiCtxBuilder::new();
    for (k, v) in &config.env {
        wasi_builder.env(k, v);
    }
    for dir in &config.preopens {
        if !dir.read_only {
            std::fs::create_dir_all(&dir.host_path)
                .map_err(|err| format!("create preopen dir `{}`: {err}", dir.host_path))?;
        }
        let perms = if dir.read_only {
            FsPerms::ReadOnly
        } else {
            FsPerms::ReadWrite
        };
        wasi_builder
            .preopened_dir(&dir.host_path, &dir.guest_path, perms)
            .map_err(|err| format!("preopen `{}`: {err}", dir.guest_path))?;
    }
    let mem_limit = usize::try_from(config.memory_limit_bytes)
        .ok()
        .filter(|&n| n > 0)
        .unwrap_or(256 * 1024 * 1024);
    let store_limits = wasmtime::StoreLimitsBuilder::new()
        .memory_size(mem_limit)
        .build();
    let limiter = TrackedResourceLimiter::new(store_limits, Arc::clone(&telemetry));

    let state = SubWasmState {
        instance_id: config.instance_id,
        op_tx,
        wasi: wasi_builder.build(),
        table: ResourceTable::new(),
        limiter,
    };

    let mut linker = Linker::<SubWasmState>::new(engine);
    wasmtime_wasi::p3::add_to_linker(&mut linker).map_err(|err| err.to_string())?;
    sub_bindings::RideModule::add_to_linker::<_, HasSelf<SubWasmState>>(&mut linker, |s| s)
        .map_err(|err| err.to_string())?;

    let mut store = Store::new(engine, state);
    store.limiter(|s| &mut s.limiter);
    store.set_epoch_deadline(400);
    store.epoch_deadline_async_yield_and_update(4);

    let bindings = sub_bindings::RideModule::instantiate_async(&mut store, &component, &linker)
        .await
        .map_err(|err| format!("instantiate sub-module #{}: {err}", config.instance_id))?;

    let outcome = PollTimedFuture::new(
        async move {
            store
                .run_concurrent(async move |accessor| {
                    bindings
                        .ride_kernel_boot_module_entry()
                        .call_run(accessor)
                        .await
                })
                .await
        },
        telemetry,
    )
    .await
    .map_err(|err| format!("sub-module run_concurrent: {err}"))?;

    match outcome {
        Ok(Ok(())) => Ok(()),
        Ok(Err(guest_err)) => Err(guest_err),
        Err(trap) => Err(format!("sub-module trap: {trap}")),
    }
}
