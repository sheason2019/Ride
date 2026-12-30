//! Minimal Wasmtime 52 native host binding for `ride:kernel-boot@0.1.2`.
//!
//! Zero Ride business logic lives here: the native host exposes only four
//! physical OS/runtime primitives to `ride-kernel.wasm` (`mq`, `host-monitor`,
//! `host-wasm`, `host-process`) and dispatches Shell/HTTP/sub-module MQ calls
//! into the Kernel hub via a closure channel (`KernelOp`).

use std::sync::Arc;

use futures::StreamExt;
use futures::stream::BoxStream;
use tokio::sync::{mpsc, oneshot};
use wasmtime::Store;
use wasmtime::component::{
    Accessor, Component, HasSelf, Linker, Resource, ResourceTable, StreamReader,
};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::host::{
    HostProcessEvent, HostSpawnRequest, host_machine_code, host_working_dir, spawn_process,
};
use crate::mq::protocol::guest_liveliness_key;
use crate::mq::{MqLivelinessToken, MqTransport, wasm_executor};
use crate::wasm::KernelError;
use crate::wasm::host::{TypedProducer, WasmRuntime, pipe_stream, sample_self_process_stats};

mod sub_wasm;

use sub_wasm::WasmInstance;

pub mod boot_bindings {
    wasmtime::component::bindgen!({
        path: "wit-boot",
        world: "ride-kernel",
        exports: { default: async },
        with: {
            "ride:kernel-boot/mq.liveliness-token": crate::wasm::kernel_host::HostMqLivelinessToken,
            "ride:kernel-boot/host-wasm.instance": crate::wasm::kernel_host::HostWasmInstance,
        },
    });
}

pub use boot_bindings::exports::ride::kernel_boot::http_interceptor::{HttpRequest, HttpResponse};
pub use boot_bindings::ride::kernel_boot::mq::{LivelinessEvent, Message as MqMessage};

use boot_bindings::ride::kernel_boot::host_monitor::{InstanceMetrics, ProcessMetrics, SysInfo};
use boot_bindings::ride::kernel_boot::host_process::{ProcessEvent, SpawnRequest};
use boot_bindings::ride::kernel_boot::host_wasm::SpawnConfig;

/// Host resource backing `ride:kernel-boot/mq.liveliness-token` for external MQ.
pub struct HostMqLivelinessToken {
    _token: MqLivelinessToken,
}

/// Host resource backing `ride:kernel-boot/host-wasm.instance`.
/// Dropping terminates the underlying sub-module Store immediately.
pub struct HostWasmInstance {
    instance: Arc<WasmInstance>,
}

impl Drop for HostWasmInstance {
    fn drop(&mut self) {
        self.instance.kill();
    }
}

pub(super) type KernelOp =
    Box<dyn FnOnce(&Accessor<KernelHostState>, Arc<boot_bindings::RideKernel>) + Send>;

pub(super) struct KernelHostState {
    runtime: WasmRuntime,
    mq: Arc<dyn MqTransport>,
    op_tx: mpsc::UnboundedSender<KernelOp>,
    sys_info: SysInfo,
    wasi: WasiCtx,
    table: ResourceTable,
}

impl WasiView for KernelHostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

fn flatten_trap<T>(res: wasmtime::Result<Result<T, String>>) -> Result<T, String> {
    match res {
        Ok(inner) => inner,
        Err(trap) => Err(format!("kernel-wasm trap: {trap}")),
    }
}

fn finish_stream<T: wasmtime::component::Lift + Send + Sync + Unpin + 'static>(
    acc: &Accessor<KernelHostState>,
    res: wasmtime::Result<Result<StreamReader<T>, String>>,
) -> Result<BoxStream<'static, T>, String> {
    pipe_stream(acc, flatten_trap(res)?).map_err(|e| e.to_string())
}

pub(super) async fn kernel_rpc<T: Send + 'static>(
    tx: &mpsc::UnboundedSender<KernelOp>,
    run: impl FnOnce(
        &Accessor<KernelHostState>,
        Arc<boot_bindings::RideKernel>,
        oneshot::Sender<Result<T, String>>,
    ) + Send
    + 'static,
) -> Result<T, String> {
    let (reply_tx, reply_rx) = oneshot::channel();
    tx.send(Box::new(move |acc, b| run(acc, b, reply_tx)))
        .map_err(|_| "kernel actor closed".to_string())?;
    reply_rx
        .await
        .map_err(|_| "kernel actor dropped reply".to_string())?
}

// --- Shared MQ-interceptor dispatchers used by BOTH Shell (id=0) & sub-modules (id>=1) ---

pub(super) async fn interceptor_publish(
    tx: &mpsc::UnboundedSender<KernelOp>,
    instance_id: u64,
    topic: String,
    payload: Vec<u8>,
) -> Result<(), String> {
    kernel_rpc(tx, move |acc, b, reply_tx| {
        let _ = acc.spawn(async move |acc| {
            let r = b
                .ride_kernel_boot_mq_interceptor()
                .call_publish(acc, instance_id, topic, payload)
                .await;
            let _ = reply_tx.send(flatten_trap(r));
            Ok(())
        });
    })
    .await
}

pub(super) async fn interceptor_subscribe(
    tx: &mpsc::UnboundedSender<KernelOp>,
    instance_id: u64,
    pattern: String,
) -> Result<BoxStream<'static, MqMessage>, String> {
    kernel_rpc(tx, move |acc, b, reply_tx| {
        let _ = acc.spawn(async move |acc| {
            let r = b
                .ride_kernel_boot_mq_interceptor()
                .call_subscribe(acc, instance_id, pattern)
                .await;
            let _ = reply_tx.send(finish_stream(acc, r));
            Ok(())
        });
    })
    .await
}

pub(super) async fn interceptor_declare_liveliness(
    tx: &mpsc::UnboundedSender<KernelOp>,
    instance_id: u64,
    key: String,
) -> Result<u64, String> {
    kernel_rpc(tx, move |acc, b, reply_tx| {
        let _ = acc.spawn(async move |acc| {
            let r = b
                .ride_kernel_boot_mq_interceptor()
                .call_declare_liveliness(acc, instance_id, key)
                .await;
            let _ = reply_tx.send(flatten_trap(r));
            Ok(())
        });
    })
    .await
}

pub(super) fn interceptor_drop_liveliness(
    tx: &mpsc::UnboundedSender<KernelOp>,
    instance_id: u64,
    token_id: u64,
) {
    let _ = tx.send(Box::new(move |acc, b| {
        let _ = acc.spawn(async move |acc| {
            let _ = b
                .ride_kernel_boot_mq_interceptor()
                .call_drop_liveliness(acc, instance_id, token_id)
                .await;
            Ok(())
        });
    }));
}

pub(super) async fn interceptor_subscribe_liveliness(
    tx: &mpsc::UnboundedSender<KernelOp>,
    instance_id: u64,
    pattern: String,
    history: bool,
) -> Result<BoxStream<'static, LivelinessEvent>, String> {
    kernel_rpc(tx, move |acc, b, reply_tx| {
        let _ = acc.spawn(async move |acc| {
            let r = b
                .ride_kernel_boot_mq_interceptor()
                .call_subscribe_liveliness(acc, instance_id, pattern, history)
                .await;
            let _ = reply_tx.send(finish_stream(acc, r));
            Ok(())
        });
    })
    .await
}

// --- Native Host WIT implementations exposed to `ride-kernel.wasm` ---

impl boot_bindings::ride::kernel_boot::mq::Host for KernelHostState {
    fn is_closed(&mut self) -> bool {
        self.mq.is_closed()
    }
}

impl boot_bindings::ride::kernel_boot::mq::HostLivelinessToken for KernelHostState {
    fn drop(&mut self, rep: Resource<HostMqLivelinessToken>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep)?;
        Ok(())
    }
}

impl boot_bindings::ride::kernel_boot::mq::HostWithStore<KernelHostState>
    for HasSelf<KernelHostState>
{
    async fn publish(
        accessor: &Accessor<KernelHostState, Self>,
        topic: String,
        payload: Vec<u8>,
    ) -> Result<(), String> {
        let mq = accessor.with(|mut access| Arc::clone(&access.get().mq));
        mq.publish(&topic, payload).await
    }

    async fn subscribe(
        accessor: &Accessor<KernelHostState, Self>,
        pattern: String,
    ) -> Result<StreamReader<MqMessage>, String> {
        let mq = accessor.with(|mut access| Arc::clone(&access.get().mq));
        let (tx, rx) = mpsc::unbounded_channel();
        let sub = mq
            .subscribe(
                &pattern,
                Arc::new(move |topic, payload| {
                    let _ = tx.send(MqMessage {
                        topic: topic.to_string(),
                        payload,
                    });
                }),
            )
            .await?;
        let stream: BoxStream<'static, Result<MqMessage, KernelError>> =
            futures::stream::unfold((rx, sub), |(mut rx, sub)| async move {
                rx.recv().await.map(|msg| (Ok(msg), (rx, sub)))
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
        accessor: &Accessor<KernelHostState, Self>,
        key: String,
    ) -> Result<Resource<HostMqLivelinessToken>, String> {
        let mq = accessor.with(|mut access| Arc::clone(&access.get().mq));
        let token = mq.declare_liveliness(&key).await?;
        accessor
            .with(|mut access| {
                access
                    .get()
                    .table
                    .push(HostMqLivelinessToken { _token: token })
            })
            .map_err(|err| err.to_string())
    }

    async fn subscribe_liveliness(
        accessor: &Accessor<KernelHostState, Self>,
        pattern: String,
        history: bool,
    ) -> Result<StreamReader<LivelinessEvent>, String> {
        let mq = accessor.with(|mut access| Arc::clone(&access.get().mq));
        let stream: BoxStream<'static, Result<LivelinessEvent, KernelError>> = mq
            .subscribe_liveliness(&pattern, history)
            .await?
            .filter_map(|ev| {
                let node = ev.peer.as_deref().unwrap_or("central");
                let res = guest_liveliness_key(node, ev.caller.as_str(), &ev.channel)
                    .ok()
                    .map(|key| {
                        Ok(LivelinessEvent {
                            key,
                            alive: ev.alive,
                        })
                    });
                std::future::ready(res)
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

impl boot_bindings::ride::kernel_boot::host_monitor::Host for KernelHostState {
    fn sys(&mut self) -> SysInfo {
        self.sys_info.clone()
    }

    fn host_metrics(&mut self) -> ProcessMetrics {
        let stats = sample_self_process_stats();
        ProcessMetrics {
            memory_bytes: stats.memory_bytes,
            cpu_time_us: stats.cpu_time_us,
        }
    }
}

impl boot_bindings::ride::kernel_boot::host_process::Host for KernelHostState {}

impl boot_bindings::ride::kernel_boot::host_process::HostWithStore<KernelHostState>
    for HasSelf<KernelHostState>
{
    async fn spawn(
        accessor: &Accessor<KernelHostState, Self>,
        req: SpawnRequest,
        stdin: Option<StreamReader<String>>,
    ) -> Result<StreamReader<ProcessEvent>, String> {
        let stdin_stream = match stdin {
            Some(reader) => Some(pipe_stream(accessor, reader).map_err(|e| e.to_string())?),
            None => None,
        };
        let host_req = HostSpawnRequest {
            command: req.command,
            args: req.args,
            env: req.env.into_iter().collect(),
            cwd: req.cwd,
        };
        let events: BoxStream<'static, Result<ProcessEvent, KernelError>> =
            spawn_process(host_req, stdin_stream)
                .map_err(|e| e.to_string())?
                .map(|res| {
                    res.map(|ev| match ev {
                        HostProcessEvent::Stdout(s) => ProcessEvent::Stdout(s),
                        HostProcessEvent::Stderr(s) => ProcessEvent::Stderr(s),
                        HostProcessEvent::Exit(code) => ProcessEvent::Exit(code),
                    })
                })
                .boxed();
        accessor
            .with(|mut access| {
                StreamReader::new(
                    &mut access,
                    TypedProducer {
                        stream: events,
                        on_error: None,
                    },
                )
            })
            .map_err(|err| err.to_string())
    }
}

impl boot_bindings::ride::kernel_boot::host_wasm::Host for KernelHostState {}

impl boot_bindings::ride::kernel_boot::host_wasm::HostWithStore<KernelHostState>
    for HasSelf<KernelHostState>
{
    async fn spawn(
        accessor: &Accessor<KernelHostState, Self>,
        wasm: Vec<u8>,
        config: SpawnConfig,
    ) -> Result<Resource<HostWasmInstance>, String> {
        let (runtime, op_tx) = accessor.with(|mut access| {
            let st = access.get();
            (st.runtime.clone(), st.op_tx.clone())
        });
        let instance = WasmInstance::spawn(&runtime, wasm, config, op_tx).await?;
        accessor
            .with(|mut access| access.get().table.push(HostWasmInstance { instance }))
            .map_err(|err| err.to_string())
    }
}

impl boot_bindings::ride::kernel_boot::host_wasm::HostInstance for KernelHostState {
    fn metrics(&mut self, self_: Resource<HostWasmInstance>) -> InstanceMetrics {
        self.table
            .get(&self_)
            .expect("valid wasm instance")
            .instance
            .metrics()
    }

    fn kill(&mut self, self_: Resource<HostWasmInstance>) {
        self.table
            .get(&self_)
            .expect("valid wasm instance")
            .instance
            .kill();
    }

    fn drop(&mut self, rep: Resource<HostWasmInstance>) -> wasmtime::Result<()> {
        let _ = self.table.delete(rep)?;
        Ok(())
    }
}

impl boot_bindings::ride::kernel_boot::host_wasm::HostInstanceWithStore<KernelHostState>
    for HasSelf<KernelHostState>
{
    async fn wait_exit(
        accessor: &Accessor<KernelHostState, Self>,
        self_: Resource<HostWasmInstance>,
    ) -> Result<(), String> {
        let inst = accessor.with(|mut access| {
            Arc::clone(
                &access
                    .get()
                    .table
                    .get(&self_)
                    .expect("valid wasm instance")
                    .instance,
            )
        });
        inst.wait_exit().await
    }
}

/// Native Shell handle driving a booted `ride-kernel.wasm` hub.
///
/// The Shell communicates with Kernel via the exact same 4-primitive MQ
/// interceptor as sub-modules (`instance_id = 0`) plus `http_handle` and
/// `shutdown`.
pub struct WasmKernelHandle {
    op_tx: mpsc::UnboundedSender<KernelOp>,
    abort: tokio::task::AbortHandle,
}

impl Drop for WasmKernelHandle {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

impl WasmKernelHandle {
    pub async fn start(
        runtime: WasmRuntime,
        mq: Arc<dyn MqTransport>,
        kernel_wasm_bytes: &[u8],
        config_json: Vec<u8>,
    ) -> Result<Self, String> {
        runtime.ensure_epoch_ticker();
        let runtime_c = runtime.clone();
        let kernel_bytes = kernel_wasm_bytes.to_vec();
        let component: Component = wasm_executor()
            .spawn_blocking(move || runtime_c.compile_bytes(&kernel_bytes))
            .await
            .map_err(|err| format!("compile kernel-wasm task failed: {err}"))??;
        let engine = runtime.engine().clone();
        let (op_tx, mut op_rx) = mpsc::unbounded_channel::<KernelOp>();
        let (init_tx, init_rx) = oneshot::channel();

        let sys_info = SysInfo {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            cwd: host_working_dir(),
            machine_code: host_machine_code(),
        };

        let op_tx_inner = op_tx.clone();
        let abort = wasm_executor()
            .spawn(async move {
                let state = KernelHostState {
                    runtime,
                    mq,
                    op_tx: op_tx_inner,
                    sys_info,
                    wasi: WasiCtxBuilder::new().build(),
                    table: ResourceTable::new(),
                };
                let mut linker = Linker::<KernelHostState>::new(&engine);
                if let Err(err) = wasmtime_wasi::p3::add_to_linker(&mut linker).and_then(|()| {
                    boot_bindings::RideKernel::add_to_linker::<_, HasSelf<KernelHostState>>(
                        &mut linker,
                        |s| s,
                    )
                }) {
                    let _ = init_tx.send(Err(err.to_string()));
                    return;
                }
                let mut store = Store::new(&engine, state);
                store.set_epoch_deadline(400);
                store.epoch_deadline_async_yield_and_update(4);

                let bindings = match boot_bindings::RideKernel::instantiate_async(
                    &mut store, &component, &linker,
                )
                .await
                {
                    Ok(b) => Arc::new(b),
                    Err(err) => {
                        let _ = init_tx.send(Err(format!("instantiate kernel-wasm: {err}")));
                        return;
                    }
                };
                let _ = init_tx.send(Ok(()));
                let _ = store
                    .run_concurrent(async move |accessor| {
                        while let Some(op) = op_rx.recv().await {
                            op(accessor, Arc::clone(&bindings));
                        }
                    })
                    .await;
            })
            .abort_handle();

        init_rx
            .await
            .map_err(|_| "kernel actor terminated before init".to_string())??;

        let handle = Self { op_tx, abort };
        kernel_rpc(&handle.op_tx, move |acc, b, reply_tx| {
            let _ = acc.spawn(async move |acc| {
                let r = b
                    .ride_kernel_boot_kernel_boot()
                    .call_boot(acc, config_json)
                    .await;
                let _ = reply_tx.send(flatten_trap(r));
                Ok(())
            });
        })
        .await?;
        Ok(handle)
    }

    /// Shell (`instance_id = 0`) MQ publish.
    pub async fn publish(&self, topic: impl Into<String>, payload: Vec<u8>) -> Result<(), String> {
        interceptor_publish(&self.op_tx, 0, topic.into(), payload).await
    }

    /// Shell (`instance_id = 0`) MQ subscribe.
    pub async fn subscribe(
        &self,
        pattern: impl Into<String>,
    ) -> Result<BoxStream<'static, MqMessage>, String> {
        interceptor_subscribe(&self.op_tx, 0, pattern.into()).await
    }

    /// Shell (`instance_id = 0`) MQ liveliness declaration.
    pub async fn declare_liveliness(&self, key: impl Into<String>) -> Result<u64, String> {
        interceptor_declare_liveliness(&self.op_tx, 0, key.into()).await
    }

    /// Shell (`instance_id = 0`) MQ liveliness retraction.
    pub fn drop_liveliness(&self, token_id: u64) {
        interceptor_drop_liveliness(&self.op_tx, 0, token_id);
    }

    /// Shell (`instance_id = 0`) MQ liveliness subscription.
    pub async fn subscribe_liveliness(
        &self,
        pattern: impl Into<String>,
        history: bool,
    ) -> Result<BoxStream<'static, LivelinessEvent>, String> {
        interceptor_subscribe_liveliness(&self.op_tx, 0, pattern.into(), history).await
    }

    /// Forward an HTTP request into Kernel's HTTP interceptor.
    pub async fn handle_http(&self, req: HttpRequest) -> Result<HttpResponse, String> {
        kernel_rpc(&self.op_tx, move |acc, b, reply_tx| {
            let _ = acc.spawn(async move |acc| {
                let r = b
                    .ride_kernel_boot_http_interceptor()
                    .call_handle(acc, req)
                    .await
                    .map_err(|e| format!("kernel-wasm trap: {e}"));
                let _ = reply_tx.send(r);
                Ok(())
            });
        })
        .await
    }

    /// Gracefully shut down Kernel (allowing retiring sub-modules to finish MQ traffic).
    pub async fn shutdown(&self) {
        let _ = kernel_rpc(&self.op_tx, move |acc, b, reply_tx| {
            let _ = acc.spawn(async move |acc| {
                let _ = b.ride_kernel_boot_kernel_boot().call_shutdown(acc).await;
                let _ = reply_tx.send(Ok(()));
                Ok(())
            });
        })
        .await;
    }
}
