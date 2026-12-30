//! Per-module persistent `Store::run_concurrent` actor loop driving
//! `module-guest::start(ctx)`, live stream delivery, readiness probe, and
//! graceful drain/teardown.

use super::{
    ActiveDeliveryGuard, ActorChannels, DeliveryResponder, HostModuleContext, HostState,
    ModuleResourceStats, ModuleTelemetry, PendingDelivery, PollTimedFuture, SubMap, WasmRuntime,
};
use crate::wasm::{
    Bus, BusModule, Delivery, HttpDispatchError, HttpRequest, HttpResponse, KernelError,
    ModuleContext, ModuleManifest, PermissionGrants, wit_interface_matches,
};
use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use http::header::HOST;
use http::uri::{Authority, Scheme};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc::{self, UnboundedSender};
use wasmtime::component::{Accessor, Component, ComponentExportIndex, Instance, ResourceAny, Val};
use wasmtime_wasi_http::p3::bindings::Service;

enum WasmCommand {
    Shutdown,
    HttpRequest {
        req: Box<HttpRequest>,
        resp_tx: tokio::sync::oneshot::Sender<Result<HttpResponse, HttpDispatchError>>,
        active: ActiveDeliveryGuard,
    },
}

pub(super) struct ActorHandle {
    tx: UnboundedSender<WasmCommand>,
    abort: tokio::task::AbortHandle,
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct FinishActorGuard {
    active_subs: Arc<RwLock<SubMap>>,
    finished: Arc<AtomicBool>,
    finished_notify: Arc<tokio::sync::Notify>,
}

impl Drop for FinishActorGuard {
    fn drop(&mut self) {
        finish_actor(&self.active_subs, &self.finished, &self.finished_notify);
    }
}

/// A compiled WASIp3 isomorphic component implementing `ride:kernel/module-guest@0.1.2`
/// and/or `wasi:http/handler@0.3.0`.
pub struct WasmModule {
    pub(super) runtime: WasmRuntime,
    pub(super) cache_key: String,
    pub(super) component: Component,
    pub(super) manifest: ModuleManifest,
    pub(super) module_ctx: ModuleContext,
    pub(super) start_index: Option<ComponentExportIndex>,
    pub(super) handles_http: bool,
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
    pub(super) telemetry: Arc<ModuleTelemetry>,
}

pub(crate) use crate::zenoh_proto::{drop_zenoh_safe, wasm_executor};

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
        self.draining.store(false, Ordering::Release);
        self.active_deliveries.store(0, Ordering::Release);
        self.teardown_flag.store(false, Ordering::Release);
        self.finished.store(false, Ordering::Release);
        *self.start_result.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.active_subs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let (tx, rx) = mpsc::unbounded_channel::<WasmCommand>();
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
            telemetry: Arc::clone(&self.telemetry),
        });
        let runtime = self.runtime.clone();
        let cache_key = self.cache_key.clone();
        let component = self.component.clone();
        let init_bus = bus.clone();
        let module_manifest = self.manifest.clone();
        let module_id = module_manifest.id.clone();
        let module_ctx = self.module_ctx.clone();
        let start_index = self.start_index;
        let handles_http = self.handles_http;
        let finished = Arc::clone(&self.finished);
        let finished_notify = Arc::clone(&self.finished_notify);
        let start_result = Arc::clone(&self.start_result);
        let active_subs = Arc::clone(&self.active_subs);
        let telemetry = Arc::clone(&self.telemetry);
        let finish_guard = FinishActorGuard {
            active_subs,
            finished,
            finished_notify,
        };
        let (abort_tx, abort_rx) = tokio::sync::oneshot::channel();
        let loop_tx = tx.clone();
        let abort = wasm_executor()
            .spawn(async move {
                let _finish = finish_guard;
                let _abort = abort_rx.await.ok().map(AbortOnDrop);
                telemetry.mark_started();
                let (mut store, instance) = match runtime
                    .instantiate(
                        &cache_key,
                        &component,
                        init_bus,
                        &module_ctx,
                        module_manifest,
                        Arc::clone(&channels),
                    )
                    .await
                {
                    Ok(value) => value,
                    Err(err) => {
                        fail_startup(&channels, err.clone());
                        return;
                    }
                };
                let (http_service_inst, start_ctx) = match prepare_actor_handles(
                    &mut store,
                    &instance,
                    &channels,
                    start_index,
                    handles_http,
                ) {
                    Ok(handles) => handles,
                    Err(err) => {
                        fail_startup(&channels, err);
                        return;
                    }
                };
                let instance = Arc::new(instance);
                let _ = PollTimedFuture::new(
                    async move {
                        let _ = store
                            .run_concurrent(async move |accessor| {
                                spawn_guest_entry(
                                    accessor,
                                    instance,
                                    start_ctx,
                                    module_id.clone(),
                                    channels,
                                    start_result,
                                    loop_tx,
                                );
                                run_actor_command_loop(accessor, rx, http_service_inst, &module_id)
                                    .await;
                            })
                            .await;
                    },
                    telemetry,
                )
                .await;
                drop(_abort);
            })
            .abort_handle();
        let abort_for_handle = abort.clone();
        let _ = abort_tx.send(abort);
        *guard = Some(ActorHandle {
            tx: tx.clone(),
            abort: abort_for_handle,
        });
        Ok((tx, Some(startup_rx)))
    }
}

type ActorHandles = (
    Option<Arc<Service>>,
    Option<(ComponentExportIndex, ResourceAny)>,
);

fn prepare_actor_handles(
    store: &mut wasmtime::Store<HostState>,
    instance: &Instance,
    channels: &Arc<ActorChannels>,
    start_index: Option<ComponentExportIndex>,
    handles_http: bool,
) -> Result<ActorHandles, String> {
    let http_service = if handles_http {
        Some(Arc::new(
            Service::new(&mut *store, instance).map_err(|err| err.to_string())?,
        ))
    } else {
        None
    };
    let start_ctx = if let Some(idx) = start_index {
        let res = store
            .data_mut()
            .table
            .push(HostModuleContext {
                channels: Arc::clone(channels),
            })
            .map_err(|err| err.to_string())?;
        let val = ResourceAny::try_from_resource(res, store).map_err(|err| err.to_string())?;
        Some((idx, val))
    } else {
        None
    };
    Ok((http_service, start_ctx))
}

fn spawn_guest_entry(
    accessor: &Accessor<HostState>,
    instance: Arc<Instance>,
    start_ctx: Option<(ComponentExportIndex, ResourceAny)>,
    module_id: String,
    channels: Arc<ActorChannels>,
    start_result: Arc<std::sync::Mutex<Option<Result<(), String>>>>,
    shutdown_tx: UnboundedSender<WasmCommand>,
) {
    let Some((start_idx, ctx_val)) = start_ctx else {
        channels.ready_done.store(true, Ordering::Release);
        if let Some(tx) = channels
            .startup_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(Ok(()));
        }
        return;
    };
    let _ = accessor.spawn(async move |acc| {
        let res = invoke_start(acc, &instance, start_idx, &module_id, ctx_val).await;
        *start_result.lock().unwrap_or_else(|e| e.into_inner()) = Some(res.clone());
        // If `start()` exited before calling `ready()`, resolve the probe
        // with its clean return (dormant) or error.
        if let Some(tx) = channels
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
}

async fn run_actor_command_loop(
    accessor: &Accessor<HostState>,
    mut rx: mpsc::UnboundedReceiver<WasmCommand>,
    http_service: Option<Arc<Service>>,
    module_id: &str,
) {
    while let Some(cmd) = rx.recv().await {
        match cmd {
            WasmCommand::Shutdown => break,
            WasmCommand::HttpRequest {
                req,
                resp_tx,
                active,
            } => {
                let Some(service) = http_service.as_ref().map(Arc::clone) else {
                    let _ = resp_tx.send(Err(HttpDispatchError::BadGateway(format!(
                        "module `{module_id}` does not export `wasi:http/handler@0.3.0`"
                    ))));
                    continue;
                };
                let mod_name = module_id.to_string();
                let _ = accessor.spawn(async move |acc| {
                    let res = invoke_http_handler(acc, &service, &mod_name, *req, active).await;
                    let _ = resp_tx.send(res);
                    Ok(())
                });
            }
        }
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

async fn invoke_http_handler(
    accessor: &Accessor<HostState>,
    service: &Service,
    module_name: &str,
    req: HttpRequest,
    active: ActiveDeliveryGuard,
) -> Result<HttpResponse, HttpDispatchError> {
    use http_body_util::BodyExt;

    let inferred_scheme = req
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(',').next())
        .map(str::trim)
        .and_then(|s| Scheme::from_str(s).ok())
        .unwrap_or(Scheme::HTTP);
    let inferred_authority = req
        .headers()
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| Authority::from_str(raw.trim()).ok());

    let req = req.map(|body| {
        body.map_err(|err| wasmtime_wasi_http::Error::InternalError(Some(err.to_string())))
    });
    let (mut wasi_req, request_io_result) = accessor.with(|mut store| {
        let view = wasmtime_wasi_http::WasiHttpView::http(store.data_mut());
        wasmtime_wasi_http::p3::Request::from_http(view.hooks, req)
    });
    if wasi_req.scheme.is_none() {
        wasi_req.scheme = Some(inferred_scheme);
    }
    if wasi_req.authority.is_none() {
        wasi_req.authority = inferred_authority;
    }

    let wasi_resp = service
        .handle(accessor, wasi_req)
        .await
        .map_err(|err| {
            HttpDispatchError::BadGateway(
                KernelError::trapped(module_name, err.to_string()).reason(),
            )
        })?
        .map_err(|code| {
            HttpDispatchError::BadGateway(format!(
                "module `{module_name}` http handler failed: {code:?}"
            ))
        })?;
    let (resp_done_tx, resp_done_rx) = tokio::sync::oneshot::channel::<()>();
    let io_done = async move {
        let _ = resp_done_rx.await;
        request_io_result.await
    };
    let http_resp = accessor
        .with(|mut store| wasi_resp.into_http(&mut store, io_done))
        .map_err(|err| {
            HttpDispatchError::BadGateway(format!(
                "module `{module_name}` returned invalid http response: {err}"
            ))
        })?;
    // Hold `ActiveDeliveryGuard` across body streaming only for bounded responses
    // (`Content-Length` present). Unbounded streams (such as SSE) drop the guard as
    // soon as `service.handle()` returns so `drain()` proceeds to graceful teardown
    // immediately instead of stalling until `DRAIN_TIMEOUT`.
    let body_active = if http_resp
        .headers()
        .contains_key(http::header::CONTENT_LENGTH)
    {
        Some(active)
    } else {
        drop(active);
        None
    };
    Ok(http_resp.map(move |body| {
        let guard = (resp_done_tx, body_active);
        axum::body::Body::new(body.map_err(move |err| {
            let _keep = &guard;
            err
        }))
    }))
}

impl BusModule for WasmModule {
    fn manifest(&self) -> ModuleManifest {
        self.manifest.clone()
    }

    fn grants(&self) -> PermissionGrants {
        self.module_ctx.grants.clone()
    }

    fn sandbox_dir(&self) -> Option<std::path::PathBuf> {
        Some(self.module_ctx.sandbox_dir.clone())
    }

    fn assets_dir(&self) -> Option<std::path::PathBuf> {
        self.module_ctx.assets_dir.clone()
    }

    fn exports_interface(&self, iface: &str) -> bool {
        self.exported_ifaces
            .iter()
            .any(|exported| wit_interface_matches(exported, iface))
    }

    fn is_active(&self) -> bool {
        !self.finished.load(Ordering::Acquire)
            && !self.draining.load(Ordering::Acquire)
            && self
                .start_result
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
    }

    fn handles_http(&self) -> bool {
        self.handles_http && self.is_active()
    }

    fn handle_http(
        &self,
        req: HttpRequest,
    ) -> BoxFuture<'_, Result<HttpResponse, HttpDispatchError>> {
        let module_name = self.manifest.id.clone();
        Box::pin(async move {
            if !self.handles_http {
                return Err(HttpDispatchError::BadGateway(format!(
                    "module `{module_name}` does not export `wasi:http/handler@0.3.0`"
                )));
            }
            // Enter the active-delivery guard BEFORE reading `draining` (Dekker SeqCst pair
            // with `drain()`) so `drain()` can never observe `active_deliveries == 0` while
            // an accepted HTTP request is about to be enqueued.
            let active =
                ActiveDeliveryGuard::enter(&self.active_deliveries, &self.retired, &self.draining);
            if self.draining.load(Ordering::SeqCst) {
                return Err(HttpDispatchError::Unavailable(format!(
                    "module `{module_name}` is draining"
                )));
            }
            let tx = self
                .actor
                .lock()
                .expect("wasm actor lock")
                .as_ref()
                .filter(|handle| !handle.tx.is_closed())
                .map(|handle| handle.tx.clone())
                .ok_or_else(|| {
                    HttpDispatchError::Unavailable(format!("module `{module_name}` is not running"))
                })?;
            let (resp_tx, resp_rx) = tokio::sync::oneshot::channel();
            self.telemetry.record_http_in();
            tx.send(WasmCommand::HttpRequest {
                req: Box::new(req),
                resp_tx,
                active,
            })
            .map_err(|_| {
                HttpDispatchError::Unavailable(format!("module `{module_name}` actor stopped"))
            })?;
            resp_rx.await.map_err(|_| {
                HttpDispatchError::BadGateway(format!(
                    "module `{module_name}` dropped http request"
                ))
            })?
        })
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

    fn start(&self, bus: &Bus) -> BoxFuture<'_, Result<(), String>> {
        let bus = bus.clone();
        let key = crate::wasm::ModuleKey::new(&self.manifest.id);
        Box::pin(async move {
            let (_tx, startup_rx) = self.spawn_actor(&bus).map_err(|e| e.to_string())?;
            let Some(startup_rx) = startup_rx else {
                return Ok(());
            };
            startup_rx.await.map_err(|_| {
                format!("module `{}` actor aborted during startup", self.manifest.id)
            })??;
            bus.sync_module_subscriptions_async(&key).await;
            Ok(())
        })
    }

    fn deliver(&self, _bus: &Bus, delivery: Delivery) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        let module_name = self.manifest.id.clone();
        let target_tx = self.active_sub_sender(&delivery.subscription);
        let telemetry = Arc::clone(&self.telemetry);
        Box::pin(async move {
            let tx = target_tx?;
            let payload_len = delivery.payload.len();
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
            telemetry.record_bus_rx(payload_len);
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
        let telemetry = Arc::clone(&self.telemetry);
        Box::pin(async move {
            let tx = target_tx?;
            let payload_len = delivery.payload.len();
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
            telemetry.record_bus_rx(payload_len);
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
        let telemetry = Arc::clone(&self.telemetry);
        Box::pin(async move {
            if draining && self.teardown_flag.load(Ordering::Acquire) {
                return Err("wasm module is tearing down".to_string());
            }
            let payload_len = delivery.payload.len();
            for tx in senders {
                let (reply, _) = tokio::sync::oneshot::channel();
                if tx
                    .send(PendingDelivery {
                        meta: delivery.meta.clone(),
                        payload: delivery.payload.clone(),
                        responder: DeliveryResponder::Unary(reply),
                    })
                    .is_ok()
                {
                    telemetry.record_bus_rx(payload_len);
                }
            }
            Ok(())
        })
    }

    fn drain(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.draining.store(true, Ordering::SeqCst);
            if self.actor.lock().expect("wasm actor lock").is_none() {
                return;
            }
            wait_for_flag(&self.retired, || {
                self.active_deliveries.load(Ordering::SeqCst) == 0
            })
            .await;
            self.active_subs
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.teardown_flag.store(true, Ordering::Release);
            self.teardown_notify.notify_waiters();
            if self.start_index.is_none()
                && let Some(handle) = self.actor.lock().expect("wasm actor lock").as_ref()
            {
                let _ = handle.tx.send(WasmCommand::Shutdown);
            }
            wait_for_flag(&self.finished_notify, || {
                self.finished.load(Ordering::Acquire)
            })
            .await;
        })
    }

    fn teardown(&self) -> BoxFuture<'_, Option<Result<(), String>>> {
        Box::pin(async move {
            self.draining.store(true, Ordering::SeqCst);
            self.active_subs
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.teardown_flag.store(true, Ordering::Release);
            self.teardown_notify.notify_waiters();
            let has_actor = {
                let guard = self.actor.lock().expect("wasm actor lock");
                if let Some(handle) = guard.as_ref() {
                    let _ = handle.tx.send(WasmCommand::Shutdown);
                    true
                } else {
                    false
                }
            };
            if has_actor {
                wait_for_flag(&self.finished_notify, || {
                    self.finished.load(Ordering::Acquire)
                })
                .await;
            }
            self.start_result
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
    }

    fn abort_actor(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let handle = self.actor.lock().expect("wasm actor lock").take();
            if let Some(handle) = handle {
                handle.abort.abort();
                wait_for_flag(&self.finished_notify, || {
                    self.finished.load(Ordering::Acquire)
                })
                .await;
            }
        })
    }

    fn resource_stats(&self) -> Option<ModuleResourceStats> {
        Some(self.telemetry.snapshot(
            &self.manifest.id,
            self.is_active(),
            self.active_deliveries.load(Ordering::Relaxed),
            self.subscriptions().len(),
        ))
    }
}

async fn wait_for_flag(notify: &tokio::sync::Notify, ready: impl Fn() -> bool) {
    loop {
        let wait = notify.notified();
        tokio::pin!(wait);
        wait.as_mut().enable();
        if ready() {
            break;
        }
        wait.await;
    }
}

#[cfg(test)]
mod tests {
    use super::wait_for_flag;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[tokio::test]
    async fn wait_for_flag_catches_notify_waiters_fired_before_await() {
        let notify = tokio::sync::Notify::new();
        let flag = AtomicBool::new(false);
        let fired = AtomicBool::new(false);

        tokio::time::timeout(
            Duration::from_secs(1),
            wait_for_flag(&notify, || {
                if flag.load(Ordering::Acquire) {
                    return true;
                }
                // Simulate the notifier firing `notify_waiters()` between the
                // atomic check returning `false` and `wait.await`. Without
                // `wait.as_mut().enable()`, this deterministically deadlocks.
                if !fired.swap(true, Ordering::AcqRel) {
                    flag.store(true, Ordering::Release);
                    notify.notify_waiters();
                }
                false
            }),
        )
        .await
        .expect("wait_for_flag must not lose notify_waiters() fired before await");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_for_flag_survives_concurrent_notify_waiters_stress() {
        for _ in 0..200 {
            let notify = Arc::new(tokio::sync::Notify::new());
            let flag = Arc::new(AtomicBool::new(false));
            let n2 = Arc::clone(&notify);
            let f2 = Arc::clone(&flag);
            let h = tokio::spawn(async move {
                f2.store(true, Ordering::Release);
                n2.notify_waiters();
            });
            tokio::time::timeout(
                Duration::from_secs(1),
                wait_for_flag(&notify, || flag.load(Ordering::Acquire)),
            )
            .await
            .expect("concurrent notify_waiters must never deadlock wait_for_flag");
            h.await.unwrap();
        }
    }
}
