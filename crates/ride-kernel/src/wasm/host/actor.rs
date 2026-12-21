//! Per-module persistent `Store::run_concurrent` actor loop driving
//! `module-guest::start(ctx)`, live stream delivery, readiness probe, and
//! graceful drain/teardown.

use super::{
    ActorChannels, DeliveryResponder, HostModuleContext, HostState, PendingDelivery, SubMap,
    WasmRuntime,
};
use crate::wasm::{
    BundleContext, BundlePermissions, Bus, BusModule, Delivery, KernelError, ModuleManifest,
    wit_interface_matches,
};
use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc::{self, UnboundedSender};
use wasmtime::component::{Accessor, Component, ComponentExportIndex, Instance, ResourceAny, Val};

enum WasmCommand {
    Shutdown,
}

pub(super) struct ActorHandle {
    tx: UnboundedSender<WasmCommand>,
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A compiled WASIp3 isomorphic component implementing `ride:kernel/module-guest@0.1.2`.
pub struct WasmModule {
    pub(super) runtime: WasmRuntime,
    pub(super) component: Component,
    pub(super) manifest: ModuleManifest,
    pub(super) bundle_ctx: BundleContext,
    pub(super) start_index: ComponentExportIndex,
    pub(super) exported_ifaces: Vec<String>,
    pub(super) active_subs: Arc<RwLock<SubMap>>,
    pub(super) draining: Arc<AtomicBool>,
    pub(super) active_deliveries: Arc<AtomicUsize>,
    pub(super) retired: Arc<tokio::sync::Notify>,
    pub(super) teardown_flag: Arc<AtomicBool>,
    pub(super) teardown_notify: Arc<tokio::sync::Notify>,
    pub(super) finished: Arc<AtomicBool>,
    pub(super) finished_notify: Arc<tokio::sync::Notify>,
    pub(super) start_result: Arc<std::sync::Mutex<Option<Result<(), String>>>>,
    pub(super) actor: std::sync::Mutex<Option<ActorHandle>>,
}

pub(crate) fn drop_zenoh_safe<T: Send + 'static>(val: T) {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread)
    {
        wasm_executor().spawn_blocking(move || drop(val));
    } else {
        drop(val);
    }
}

/// Drops any Zenoh RAII handle safely on `RuntimeFlavor::CurrentThread`.
pub(crate) struct ZenohGuard<T: Send + 'static>(Option<T>);

impl<T: Send + 'static> ZenohGuard<T> {
    pub(crate) fn new(val: T) -> Self {
        Self(Some(val))
    }
}

impl<T: Send + 'static> std::ops::Deref for ZenohGuard<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("zenoh guard active")
    }
}

impl<T: Send + 'static> Drop for ZenohGuard<T> {
    fn drop(&mut self) {
        if let Some(val) = self.0.take() {
            drop_zenoh_safe(val);
        }
    }
}

/// Runs a Zenoh async operation on `wasm_executor()` and awaits its result synchronously
/// without panicking on `current_thread` Tokio runtimes.
pub(crate) fn run_zenoh_sync<T: Send + 'static>(
    fut: impl std::future::Future<Output = T> + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    wasm_executor().spawn(async move {
        let _ = tx.send(fut.await);
    });
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| rx.recv().expect("zenoh sync task completed"))
        }
        _ => rx.recv().expect("zenoh sync task completed"),
    }
}

pub fn wasm_executor() -> &'static tokio::runtime::Runtime {
    static EXEC: std::sync::LazyLock<tokio::runtime::Runtime> = std::sync::LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(std::thread::available_parallelism().map_or(4, |n| n.get().clamp(4, 8)))
            .enable_all()
            .build()
            .expect("wasm executor runtime builds")
    });
    &EXEC
}

type SpawnActorOutcome = (
    UnboundedSender<WasmCommand>,
    Option<tokio::sync::oneshot::Receiver<Result<(), String>>>,
);

impl WasmModule {
    /// Whether the actor loop has ended and the store is dropped.
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    fn active_sub_sender(
        &self,
        subscription: &str,
    ) -> Result<UnboundedSender<PendingDelivery>, String> {
        if self.draining.load(Ordering::Acquire) && self.teardown_flag.load(Ordering::Acquire) {
            return Err("wasm module is tearing down".to_string());
        }
        self.active_subs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(subscription)
            .and_then(|list| {
                list.iter()
                    .find(|(_, tx)| !tx.is_closed())
                    .map(|(_, tx)| tx.clone())
            })
            .ok_or_else(|| {
                format!(
                    "module `{}` is not subscribed to `{subscription}`",
                    self.manifest.id
                )
            })
    }

    fn spawn_actor(&self, bus: &Bus) -> Result<SpawnActorOutcome, &'static str> {
        let mut guard = self.actor.lock().expect("wasm actor lock");
        if let Some(handle) = guard.as_ref()
            && !handle.tx.is_closed()
        {
            return Ok((handle.tx.clone(), None));
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<WasmCommand>();
        let (startup_tx, startup_rx) = tokio::sync::oneshot::channel();
        let channels = Arc::new(ActorChannels {
            staged_subs: std::sync::Mutex::new(HashMap::new()),
            active_subs: Arc::clone(&self.active_subs),
            ready_done: Arc::new(AtomicBool::new(false)),
            startup_tx: std::sync::Mutex::new(Some(startup_tx)),
            teardown_flag: Arc::clone(&self.teardown_flag),
            teardown_notify: Arc::clone(&self.teardown_notify),
            active_deliveries: Arc::clone(&self.active_deliveries),
            retired: Arc::clone(&self.retired),
            draining: Arc::clone(&self.draining),
        });
        let runtime = self.runtime.clone();
        let component = self.component.clone();
        let init_bus = bus.clone();
        let module_manifest = self.manifest.clone();
        let module_id = module_manifest.id.clone();
        let bundle_ctx = self.bundle_ctx.clone();
        let start_index = self.start_index;
        let finished = Arc::clone(&self.finished);
        let finished_notify = Arc::clone(&self.finished_notify);
        let start_result = Arc::clone(&self.start_result);
        let active_subs = Arc::clone(&self.active_subs);
        let (abort_tx, abort_rx) = tokio::sync::oneshot::channel();
        let loop_tx = tx.clone();
        let abort = wasm_executor()
            .spawn(async move {
                let _abort = abort_rx.await.ok().map(AbortOnDrop);
                let tick_engine = runtime.engine().clone();
                let _ticker = AbortOnDrop(
                    wasm_executor()
                        .spawn(async move {
                            let mut interval =
                                tokio::time::interval(std::time::Duration::from_millis(25));
                            interval
                                .set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                            loop {
                                interval.tick().await;
                                tick_engine.increment_epoch();
                            }
                        })
                        .abort_handle(),
                );
                let (mut store, instance) = match runtime
                    .instantiate(
                        &component,
                        init_bus,
                        &bundle_ctx,
                        module_manifest,
                        Some(Arc::clone(&channels)),
                    )
                    .await
                {
                    Ok(value) => value,
                    Err(err) => {
                        fail_startup(&channels, err.clone());
                        finish_actor(&active_subs, &finished, &finished_notify);
                        return;
                    }
                };
                let instance = Arc::new(instance);
                let ctx_res = match store.data_mut().table.push(HostModuleContext {
                    channels: Arc::clone(&channels),
                }) {
                    Ok(res) => ResourceAny::try_from_resource(res, &mut store)
                        .map_err(|err| err.to_string()),
                    Err(err) => Err(err.to_string()),
                };
                let ctx_val = match ctx_res {
                    Ok(val) => val,
                    Err(err) => {
                        fail_startup(&channels, err.to_string());
                        finish_actor(&active_subs, &finished, &finished_notify);
                        return;
                    }
                };
                let _ = store
                    .run_concurrent(async move |accessor| {
                        let start_inst = Arc::clone(&instance);
                        let start_name = module_id.clone();
                        let start_channels = Arc::clone(&channels);
                        let start_res_slot = Arc::clone(&start_result);
                        let shutdown_tx = loop_tx.clone();
                        let _ = accessor.spawn(async move |acc| {
                            let res =
                                invoke_start(acc, &start_inst, start_index, &start_name, ctx_val)
                                    .await;
                            *start_res_slot.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(res.clone());
                            // If `start()` exited before calling `ready()`, resolve the probe
                            // with its clean return (dormant) or error.
                            if let Some(tx) = start_channels
                                .startup_tx
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .take()
                            {
                                let _ = tx.send(res);
                            }
                            let _ = shutdown_tx.send(WasmCommand::Shutdown);
                            Ok(())
                        });
                        let _ = rx.recv().await;
                    })
                    .await;
                drop(_abort);
                finish_actor(&active_subs, &finished, &finished_notify);
            })
            .abort_handle();
        let _ = abort_tx.send(abort);
        *guard = Some(ActorHandle { tx: tx.clone() });
        Ok((tx, Some(startup_rx)))
    }
}

fn fail_startup(channels: &ActorChannels, err: String) {
    if let Some(tx) = channels
        .startup_tx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        let _ = tx.send(Err(err));
    }
}

fn finish_actor(
    active_subs: &Arc<RwLock<SubMap>>,
    finished: &Arc<AtomicBool>,
    finished_notify: &Arc<tokio::sync::Notify>,
) {
    active_subs
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    finished.store(true, Ordering::Release);
    finished_notify.notify_waiters();
}

async fn invoke_start(
    accessor: &Accessor<HostState>,
    instance: &Instance,
    index: ComponentExportIndex,
    module_name: &str,
    ctx: ResourceAny,
) -> Result<(), String> {
    let func = accessor
        .with(|mut store| instance.get_func(&mut store, index))
        .ok_or_else(|| format!("module `{module_name}` start export is not callable"))?;
    let params = vec![Val::Resource(ctx)];
    let mut results = vec![Val::Result(Ok(None))];
    let call = accessor
        .with(|mut store| func.start_call_concurrent(&mut store, &params, &mut results))
        .map_err(|err| KernelError::trapped(module_name, err.to_string()).reason())?;
    func.finish_call_concurrent(accessor, call)
        .await
        .map_err(|err| KernelError::trapped(module_name, err.to_string()).reason())?;
    match results.into_iter().next() {
        Some(Val::Result(Ok(_))) => Ok(()),
        Some(Val::Result(Err(Some(err)))) => match *err {
            Val::String(message) => Err(message),
            other => Err(format!("start returned a non-string error: {other:?}")),
        },
        Some(Val::Result(Err(None))) => Err("start failed without a message".into()),
        _ => Err(format!("module `{module_name}` start returned no result")),
    }
}

impl BusModule for WasmModule {
    fn manifest(&self) -> ModuleManifest {
        self.manifest.clone()
    }

    fn permissions(&self) -> BundlePermissions {
        self.bundle_ctx.permissions.clone()
    }

    fn sandbox_dir(&self) -> Option<std::path::PathBuf> {
        Some(self.bundle_ctx.sandbox_dir.clone())
    }

    fn assets_dir(&self) -> Option<std::path::PathBuf> {
        self.bundle_ctx.assets_dir.clone()
    }

    fn exports_interface(&self, iface: &str) -> bool {
        self.exported_ifaces
            .iter()
            .any(|exported| wit_interface_matches(exported, iface))
    }

    fn subscriptions(&self) -> Vec<String> {
        self.active_subs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, list)| list.iter().any(|(_, tx)| !tx.is_closed()))
            .map(|(ch, _)| ch.clone())
            .collect()
    }

    fn is_subscribed(&self, channel: &str) -> bool {
        self.active_subs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(channel)
            .is_some_and(|list| list.iter().any(|(_, tx)| !tx.is_closed()))
    }

    fn start(&self, bus: &Bus) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        Box::pin(async move {
            let (_tx, startup_rx) = self.spawn_actor(&bus).map_err(|e| e.to_string())?;
            let Some(startup_rx) = startup_rx else {
                return Ok(());
            };
            startup_rx.await.map_err(|_| {
                format!("module `{}` actor aborted during startup", self.manifest.id)
            })?
        })
    }

    fn deliver(&self, _bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        let module_name = self.manifest.id.clone();
        let target_tx = self.active_sub_sender(&delivery.subscription);
        Box::pin(async move {
            let tx = target_tx?;
            let (reply, rx) = tokio::sync::oneshot::channel();
            let msg = PendingDelivery {
                meta: delivery.meta,
                payload: delivery.payload,
                responder: DeliveryResponder::Unary(reply),
            };
            tx.send(msg).map_err(|_| {
                format!(
                    "module `{module_name}` closed subscription `{}`",
                    delivery.subscription
                )
            })?;
            rx.await
                .map_err(|_| format!("module `{module_name}` dropped delivery before completing"))?
        })
    }

    fn deliver_stream(
        &self,
        _bus: &Bus,
        delivery: Delivery,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Vec<u8>, String>>, String>> {
        let module_name = self.manifest.id.clone();
        let target_tx = self.active_sub_sender(&delivery.subscription);
        Box::pin(async move {
            let tx = target_tx?;
            let (chunk_tx, chunk_rx) = mpsc::unbounded_channel();
            let msg = PendingDelivery {
                meta: delivery.meta,
                payload: delivery.payload,
                responder: DeliveryResponder::Stream(chunk_tx),
            };
            tx.send(msg).map_err(|_| {
                format!(
                    "module `{module_name}` closed subscription `{}`",
                    delivery.subscription
                )
            })?;
            Ok(futures::stream::unfold(chunk_rx, |mut rx| async move {
                rx.recv().await.map(|item| (item, rx))
            })
            .boxed())
        })
    }

    fn deliver_publish(&self, _bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<(), String>> {
        let draining = self.draining.load(Ordering::Acquire);
        let senders: Vec<UnboundedSender<PendingDelivery>> = self
            .active_subs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&delivery.subscription)
            .map(|list| {
                list.iter()
                    .filter(|(_, tx)| !tx.is_closed())
                    .map(|(_, tx)| tx.clone())
                    .collect()
            })
            .unwrap_or_default();
        Box::pin(async move {
            if draining && self.teardown_flag.load(Ordering::Acquire) {
                return Err("wasm module is tearing down".to_string());
            }
            for tx in senders {
                let (reply, _) = tokio::sync::oneshot::channel();
                let _ = tx.send(PendingDelivery {
                    meta: delivery.meta.clone(),
                    payload: delivery.payload.clone(),
                    responder: DeliveryResponder::Unary(reply),
                });
            }
            Ok(())
        })
    }

    fn drain(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.draining.store(true, Ordering::Release);
            if self.actor.lock().expect("wasm actor lock").is_none() {
                return;
            }
            loop {
                let wait = self.retired.notified();
                if self.active_deliveries.load(Ordering::Acquire) == 0 {
                    break;
                }
                wait.await;
            }
            self.active_subs
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.teardown_flag.store(true, Ordering::Release);
            self.teardown_notify.notify_waiters();
            loop {
                let wait = self.finished_notify.notified();
                if self.finished.load(Ordering::Acquire) {
                    break;
                }
                wait.await;
            }
        })
    }

    fn teardown(&self) -> BoxFuture<'_, Option<Result<(), String>>> {
        Box::pin(async move {
            if let Some(handle) = self.actor.lock().expect("wasm actor lock").as_ref() {
                let _ = handle.tx.send(WasmCommand::Shutdown);
            }
            self.start_result
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
    }
}
