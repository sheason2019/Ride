//! The per-module wasm actor: one persistent `Store::run_concurrent` event
//! loop per [`WasmModule`], the commands it answers, and the drain/retire
//! plumbing the module table's lifecycle drives. Split out of `wasm.rs`'s
//! host module; the runtime and resource wiring stay there.

use super::{ActiveOnionHop, HostState, WasmRuntime};
use crate::wasm::{
    BundleContext, BundlePermissions, Bus, BusError, BusModule, InstanceTask, ListenerInvocation,
    ModuleInfo, ModuleManifest, ModulePhase, NETWORK_LISTENER_IFACE, NetworkContext,
    OnionInvocation, OnionSchema, Val,
};
use futures::future::BoxFuture;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::mpsc::{self, UnboundedSender};
use wasmtime::component::{
    Accessor, Component, ComponentExportIndex, Instance, Resource, ResourceAny, Type,
};

enum WasmCommand {
    /// Close the doors on business calls; the loop keeps running so the
    /// retiring instance can still answer `teardown`.
    Drain,
    /// End the actor loop: the store drops when `run_concurrent` returns.
    Shutdown,
    InvokeEvent {
        bus: Bus,
        invocation: OnionInvocation,
        reply: tokio::sync::oneshot::Sender<Result<Vec<Val>, BusError>>,
    },
    InvokeListener {
        invocation: ListenerInvocation,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
    WithInstance {
        task: InstanceTask,
        reply: tokio::sync::oneshot::Sender<Result<Box<dyn std::any::Any + Send>, BusError>>,
    },
}

pub(super) struct ActorHandle {
    tx: UnboundedSender<WasmCommand>,
    bus: Bus,
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A compiled WASIp3 component implementing `ride:kernel/module@0.1.0`,
/// backed by a single persistent `Store::run_concurrent` event loop.
pub struct WasmModule {
    pub(super) runtime: WasmRuntime,
    pub(super) component: Component,
    pub(super) manifest: ModuleManifest,
    pub(super) bundle_ctx: BundleContext,
    pub(super) onion_schema: Arc<OnionSchema>,
    pub(super) listener_index: Option<ComponentExportIndex>,
    pub(super) init_index: Option<ComponentExportIndex>,
    pub(super) teardown_index: Option<ComponentExportIndex>,
    /// Set once the table stopped routing here: no new call is accepted.
    pub(super) draining: Arc<AtomicBool>,
    /// Calls currently running inside this instance's store.
    pub(super) active: Arc<AtomicUsize>,
    /// Woken whenever `active` reaches zero while draining.
    pub(super) retired: Arc<tokio::sync::Notify>,
    /// Set once the actor loop ends and the store is dropped.
    pub(super) finished: Arc<AtomicBool>,
    pub(super) actor: std::sync::Mutex<Option<ActorHandle>>,
}

/// One running call: counts itself on the way in and wakes a drain that
/// is waiting for the instance to fall quiet.
struct ActiveCall {
    active: Arc<AtomicUsize>,
    retired: Arc<tokio::sync::Notify>,
    draining: Arc<AtomicBool>,
}

impl ActiveCall {
    fn enter(module: &WasmModule) -> Self {
        module.active.fetch_add(1, Ordering::AcqRel);
        Self {
            active: module.active.clone(),
            retired: module.retired.clone(),
            draining: module.draining.clone(),
        }
    }
}

impl Drop for ActiveCall {
    fn drop(&mut self) {
        if self.active.fetch_sub(1, Ordering::AcqRel) == 1 && self.draining.load(Ordering::Acquire)
        {
            self.retired.notify_waiters();
        }
    }
}

pub(crate) fn wasm_executor() -> &'static tokio::runtime::Runtime {
    static EXEC: std::sync::LazyLock<tokio::runtime::Runtime> = std::sync::LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("wasm executor runtime builds")
    });
    &EXEC
}

impl WasmModule {
    /// Whether the actor loop has ended and the store is dropped. The
    /// lifecycle's retirement is observed through this, not awaited.
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    /// The channel for business calls: refused once the module is draining.
    fn sender(&self, bus: &Bus) -> Result<UnboundedSender<WasmCommand>, &'static str> {
        if self.draining.load(Ordering::Acquire) {
            return Err("wasm module is draining");
        }
        self.command_sender(bus)
    }

    /// The channel itself, for lifecycle commands (`teardown`, `Shutdown`)
    /// that must reach a draining instance. Starts the actor if it has none.
    fn command_sender(&self, bus: &Bus) -> Result<UnboundedSender<WasmCommand>, &'static str> {
        let mut guard = self.actor.lock().expect("wasm actor lock");
        if let Some(handle) = guard.as_ref()
            && !handle.tx.is_closed()
        {
            return Ok(handle.tx.clone());
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<WasmCommand>();
        let runtime = self.runtime.clone();
        let component = self.component.clone();
        let init_bus = bus.clone();
        let module_name = self.manifest.name.clone();
        let bundle_ctx = self.bundle_ctx.clone();
        let schema = self.onion_schema.clone();
        let listener_index = self.listener_index;
        let phase = self.manifest.phase;
        let finished = self.finished.clone();
        let (abort_tx, abort_rx) = tokio::sync::oneshot::channel();
        let abort = wasm_executor()
            .spawn(async move {
                // The store dies with this task: the actor holds its own
                // abort handle, so an early abort drops the store, and a
                // drained loop releases it when `run_concurrent` returns.
                let _abort = abort_rx.await.ok().map(AbortOnDrop);
                let (mut store, instance) = match runtime
                    .instantiate(
                        &component,
                        init_bus,
                        &bundle_ctx,
                        &schema,
                        listener_index,
                        &module_name,
                    )
                    .await
                {
                    Ok(value) => value,
                    Err(err) => {
                        while let Some(cmd) = rx.recv().await {
                            match cmd {
                                WasmCommand::Drain => {}
                                WasmCommand::Shutdown => break,
                                WasmCommand::WithInstance { reply, .. } => {
                                    let _ = reply
                                        .send(Err(BusError::trapped(&module_name, err.clone())));
                                }
                                WasmCommand::InvokeEvent { reply, .. } => {
                                    let _ = reply
                                        .send(Err(BusError::trapped(&module_name, err.clone())));
                                }
                                WasmCommand::InvokeListener { reply, .. } => {
                                    let _ = reply.send(Err(err.clone()));
                                }
                            }
                        }
                        finished.store(true, Ordering::Release);
                        return;
                    }
                };
                if let Some(url) = bundle_ctx.remote_url.clone() {
                    let bus = store.data().bus.clone();
                    store.data().connections.spawn_remote(bus, url);
                }
                let instance = Arc::new(instance);
                let _ = store
                    .run_concurrent(async move |accessor| {
                        let mut drained = false;
                        while let Some(cmd) = rx.recv().await {
                            match cmd {
                                WasmCommand::Drain => drained = true,
                                WasmCommand::Shutdown => break,
                                WasmCommand::WithInstance { task, reply } => {
                                    let instance = instance.clone();
                                    let _ = accessor.spawn(async move |acc| {
                                        let out = task(acc, &instance).await;
                                        let _ = reply.send(out);
                                        Ok(())
                                    });
                                }
                                WasmCommand::InvokeListener { invocation, reply } => {
                                    if drained {
                                        let _ = reply.send(Err("wasm module is draining".into()));
                                        continue;
                                    }
                                    let instance = instance.clone();
                                    let module_name = module_name.clone();
                                    let _ = accessor.spawn(async move |acc| {
                                        let out = invoke_exported_listener(
                                            acc,
                                            &instance,
                                            &module_name,
                                            invocation,
                                        )
                                        .await;
                                        let _ = reply.send(out);
                                        Ok(())
                                    });
                                }
                                WasmCommand::InvokeEvent {
                                    bus,
                                    invocation,
                                    reply,
                                } => {
                                    if drained {
                                        let _ = reply.send(Err(BusError::new(
                                            "module_stopped",
                                            "wasm module is draining",
                                        )));
                                        continue;
                                    }
                                    let instance = instance.clone();
                                    let schema = schema.clone();
                                    let module_name = module_name.clone();
                                    let _ = accessor.spawn(async move |acc| {
                                        let res = invoke_exported_onion(
                                            acc,
                                            &instance,
                                            &schema,
                                            &module_name,
                                            phase,
                                            bus,
                                            invocation,
                                        )
                                        .await;
                                        let _ = reply.send(res);
                                        Ok(())
                                    });
                                }
                            }
                        }
                    })
                    .await;
                drop(_abort);
                finished.store(true, Ordering::Release);
            })
            .abort_handle();
        let _ = abort_tx.send(abort);
        *guard = Some(ActorHandle {
            tx: tx.clone(),
            bus: bus.clone(),
        });
        Ok(tx)
    }

    /// Call one exported lifecycle hook (`init` / `teardown`) with a
    /// synthetic `borrow<module>` — its representation is unused, like
    /// the listener's context borrow, because the host answers from the
    /// instance's own [`ModuleInfo`].
    async fn invoke_hook(&self, bus: &Bus, index: ComponentExportIndex) -> Result<(), String> {
        let module_name = self.manifest.name.clone();
        let task: InstanceTask = Box::new(move |acc, instance| {
            Box::pin(async move {
                let out = invoke_lifecycle_hook(acc, instance, index, &module_name).await;
                out.map(|()| Box::new(()) as Box<dyn std::any::Any + Send>)
            })
        });
        let sender = self.command_sender(bus)?;
        let (reply, rx) = tokio::sync::oneshot::channel();
        sender
            .send(WasmCommand::WithInstance { task, reply })
            .map_err(|_| "wasm module actor stopped")?;
        let out = rx
            .await
            .map_err(|_| "wasm hook call cancelled".to_string())?
            .map_err(|err| err.message)?;
        out.downcast::<()>()
            .map(|_| ())
            .map_err(|_| "lifecycle hook result type mismatch".to_string())
    }
}

pub(in crate::wasm) fn placeholder_val(ty: &Type) -> Val {
    match ty {
        Type::S8 => Val::S8(0),
        Type::U8 => Val::U8(0),
        Type::S16 => Val::S16(0),
        Type::U16 => Val::U16(0),
        Type::S32 => Val::S32(0),
        Type::U32 => Val::U32(0),
        Type::S64 => Val::S64(0),
        Type::U64 => Val::U64(0),
        Type::Float32 => Val::Float32(0.0),
        Type::Float64 => Val::Float64(0.0),
        Type::Char => Val::Char('\0'),
        Type::String => Val::String(String::new()),
        Type::List(_) => Val::List(Vec::new()),
        Type::Map(_) => Val::Map(Vec::new()),
        Type::Record(record) => Val::Record(
            record
                .fields()
                .map(|field| (field.name.to_string(), placeholder_val(&field.ty)))
                .collect(),
        ),
        Type::Tuple(tuple) => Val::Tuple(tuple.types().map(|ty| placeholder_val(&ty)).collect()),
        Type::Variant(variant) => variant
            .cases()
            .next()
            .map(|case| {
                Val::Variant(
                    case.name.to_string(),
                    case.ty.map(|ty| Box::new(placeholder_val(&ty))),
                )
            })
            .unwrap_or_else(|| Val::Variant(String::new(), None)),
        Type::Enum(enumeration) => {
            Val::Enum(enumeration.names().next().unwrap_or_default().to_string())
        }
        Type::Option(_) => Val::Option(None),
        Type::Result(result) => {
            Val::Result(Ok(result.ok().map(|ty| Box::new(placeholder_val(&ty)))))
        }
        Type::Flags(_) => Val::Flags(Vec::new()),
        Type::FixedLengthList(list) => Val::FixedLengthList(
            (0..list.len())
                .map(|_| placeholder_val(&list.ty()))
                .collect(),
        ),
        _ => Val::Bool(false),
    }
}

/// Call one module's `handle(channel, ctx)`. The `ctx` borrow is rebuilt
/// inside this store from the chain id, so the same chain's bytes are seen
/// by every listener regardless of which store they run in.
async fn invoke_exported_listener(
    accessor: &Accessor<HostState>,
    instance: &Instance,
    module_name: &str,
    invocation: ListenerInvocation,
) -> Result<(), String> {
    let index = accessor.with(|mut store| {
        *store
            .get()
            .listener_index
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    });
    let index = index.ok_or_else(|| {
        format!("module `{module_name}` does not export `{NETWORK_LISTENER_IFACE}`")
    })?;
    let func = accessor
        .with(|mut store| instance.get_func(&mut store, index))
        .ok_or_else(|| format!("module `{module_name}` listener is not callable"))?;
    // A synthetic borrow carries its chain id as the representation and
    // needs no table entry, which is what lets the same chain be borrowed
    // by a listener living in a different store.
    let ctx: Resource<NetworkContext> = Resource::new_borrow(invocation.chain_id as u32);
    let ctx = accessor
        .with(|mut store| ResourceAny::try_from_resource(ctx, &mut store))
        .map_err(|err| err.to_string())?;
    let params = vec![Val::String(invocation.channel), Val::Resource(ctx)];
    let mut results = vec![Val::Result(Ok(None))];
    let call = accessor
        .with(|mut store| func.start_call_concurrent(&mut store, &params, &mut results))
        .map_err(|err| BusError::trapped(module_name, err.to_string()).message)?;
    let group = call.group();
    let (hops, bus) = accessor.with(|mut access| {
        let state = access.get();
        (state.onion_hops.clone(), state.bus.clone())
    });
    hops.lock().unwrap_or_else(|e| e.into_inner()).insert(
        group,
        ActiveOnionHop {
            chain_id: invocation.chain_id,
            next_step: 0,
            iface: NETWORK_LISTENER_IFACE.to_string(),
            func: "handle".to_string(),
            bus,
        },
    );
    let finished = func.finish_call_concurrent(accessor, call).await;
    hops.lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&group);
    finished.map_err(|err| BusError::trapped(module_name, err.to_string()).message)?;
    match results.into_iter().next() {
        Some(Val::Result(Ok(_))) => Ok(()),
        Some(Val::Result(Err(Some(err)))) => match *err {
            Val::String(message) => Err(message),
            other => Err(format!("listener returned a non-string error: {other:?}")),
        },
        Some(Val::Result(Err(None))) => Err("listener failed without a message".into()),
        _ => Err(format!(
            "module `{module_name}` listener returned no result"
        )),
    }
}

/// Run one exported lifecycle hook inside the module's own store. The
/// `borrow<module>` is synthetic (representation unused): the host answers
/// from the instance's fixed [`ModuleInfo`], never from a table entry.
async fn invoke_lifecycle_hook(
    accessor: &Accessor<HostState>,
    instance: &Instance,
    index: ComponentExportIndex,
    module_name: &str,
) -> Result<(), BusError> {
    let func = accessor
        .with(|mut store| instance.get_func(&mut store, index))
        .ok_or_else(|| BusError::internal("lifecycle hook is not callable"))?;
    let rep = accessor.with(|mut store| store.get().module_rep);
    let m: Resource<ModuleInfo> = Resource::new_borrow(rep);
    let m = accessor
        .with(|mut store| ResourceAny::try_from_resource(m, &mut store))
        .map_err(|err| BusError::internal(err.to_string()))?;
    let params = vec![Val::Resource(m)];
    let mut results = vec![Val::Result(Ok(None))];
    let call = accessor
        .with(|mut store| func.start_call_concurrent(&mut store, &params, &mut results))
        .map_err(|err| BusError::trapped(module_name, err.to_string()))?;
    func.finish_call_concurrent(accessor, call)
        .await
        .map_err(|err| BusError::trapped(module_name, err.to_string()))?;
    match results.into_iter().next() {
        Some(Val::Result(Ok(_))) => Ok(()),
        Some(Val::Result(Err(Some(err)))) => match *err {
            Val::String(message) => Err(BusError::internal(message)),
            other => Err(BusError::internal(format!(
                "lifecycle hook returned a non-string error: {other:?}"
            ))),
        },
        _ => Err(BusError::internal("lifecycle hook returned no result")),
    }
}

async fn invoke_exported_onion(
    accessor: &Accessor<HostState>,
    instance: &Instance,
    schema: &OnionSchema,
    module_name: &str,
    phase: ModulePhase,
    bus: Bus,
    invocation: OnionInvocation,
) -> Result<Vec<Val>, BusError> {
    let function = schema
        .export(&invocation.iface, &invocation.func)
        .ok_or_else(|| {
            BusError::internal(format!(
                "module `{module_name}` does not export onion `{}`/`{}`",
                invocation.iface, invocation.func
            ))
        })?;
    let index = function.export_index.ok_or_else(|| {
        BusError::internal(format!(
            "module `{module_name}` onion `{}`/`{}` has no export index",
            invocation.iface, invocation.func
        ))
    })?;
    let func = accessor
        .with(|mut store| instance.get_func(&mut store, index))
        .ok_or_else(|| {
            BusError::internal(format!(
                "module `{module_name}` onion `{}`/`{}` is not callable",
                invocation.iface, invocation.func
            ))
        })?;
    let mut results: Vec<Val> = function.results.iter().map(placeholder_val).collect();
    let call = accessor
        .with(|mut store| func.start_call_concurrent(&mut store, &invocation.params, &mut results))
        .map_err(|err| BusError::trapped(module_name, err.to_string()))?;
    let group = call.group();
    let wraps_next = function.imports_same_iface && phase != ModulePhase::Core;
    if wraps_next {
        accessor.with(|mut access| {
            access
                .get()
                .onion_hops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    group,
                    ActiveOnionHop {
                        chain_id: invocation.chain_id,
                        next_step: invocation.next_step,
                        iface: invocation.iface.clone(),
                        func: invocation.func.clone(),
                        bus,
                    },
                );
        });
    }
    let finished = func.finish_call_concurrent(accessor, call).await;
    if wraps_next {
        accessor.with(|mut access| {
            access
                .get()
                .onion_hops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&group);
        });
    }
    finished.map_err(|err| BusError::trapped(module_name, err.to_string()))?;
    Ok(results)
}

impl BusModule for WasmModule {
    fn manifest(&self) -> ModuleManifest {
        self.manifest.clone()
    }

    fn permissions(&self) -> BundlePermissions {
        self.bundle_ctx.permissions.clone()
    }

    fn onion_schema(&self) -> OnionSchema {
        (*self.onion_schema).clone()
    }

    fn invoke_onion(
        &self,
        bus: &Bus,
        invocation: OnionInvocation,
    ) -> BoxFuture<'_, Result<Vec<Val>, BusError>> {
        let sender = self
            .sender(bus)
            .map_err(|err| BusError::new("module_stopped", err));
        let call = ActiveCall::enter(self);
        let bus = bus.clone();
        Box::pin(async move {
            let _call = call;
            let sender = sender?;
            let (reply, rx) = tokio::sync::oneshot::channel();
            sender
                .send(WasmCommand::InvokeEvent {
                    bus,
                    invocation,
                    reply,
                })
                .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
            rx.await.map_err(|_| {
                BusError::new("module_cancelled", "wasm module onion call cancelled")
            })?
        })
    }

    fn invoke_listener(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        let sender = self.sender(bus);
        let call = ActiveCall::enter(self);
        Box::pin(async move {
            let _call = call;
            let sender = sender?;
            let (reply, rx) = tokio::sync::oneshot::channel();
            sender
                .send(WasmCommand::InvokeListener { invocation, reply })
                .map_err(|_| "wasm module actor stopped".to_string())?;
            rx.await
                .map_err(|_| "wasm module listener call cancelled".to_string())?
        })
    }

    fn run_instance(
        &self,
        bus: &Bus,
        task: InstanceTask,
    ) -> BoxFuture<'_, Result<Box<dyn std::any::Any + Send>, BusError>> {
        let sender = self
            .sender(bus)
            .map_err(|err| BusError::new("module_stopped", err));
        let call = ActiveCall::enter(self);
        Box::pin(async move {
            let _call = call;
            let sender = sender?;
            let (reply, rx) = tokio::sync::oneshot::channel();
            sender
                .send(WasmCommand::WithInstance { task, reply })
                .map_err(|_| BusError::new("module_stopped", "wasm module actor stopped"))?;
            rx.await.map_err(|_| {
                BusError::new("module_cancelled", "wasm module instance call cancelled")
            })?
        })
    }

    fn init(&self, bus: &Bus) -> BoxFuture<'_, Option<Result<(), String>>> {
        let Some(index) = self.init_index else {
            return Box::pin(async { None });
        };
        let bus = bus.clone();
        Box::pin(async move { Some(self.invoke_hook(&bus, index).await) })
    }

    fn teardown(&self) -> BoxFuture<'_, Option<Result<(), String>>> {
        let index = self.teardown_index;
        Box::pin(async move {
            // An instance that never ran has nothing to tear down, and
            // teardown must not instantiate one just to say goodbye.
            let bus = self
                .actor
                .lock()
                .expect("wasm actor lock")
                .as_ref()
                .map(|h| h.bus.clone());
            let out = match (index, bus) {
                // Lifecycle commands go through the raw channel inside
                // `invoke_hook`: `sender` refuses a draining module.
                (Some(index), Some(bus)) => Some(self.invoke_hook(&bus, index).await),
                _ => None,
            };
            // Done speaking: end the actor loop so the store drops.
            if let Some(handle) = self.actor.lock().expect("wasm actor lock").as_ref() {
                let _ = handle.tx.send(WasmCommand::Shutdown);
            }
            out
        })
    }

    fn drain(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            // Business doors close; the actor loop keeps running so the
            // instance can still answer `teardown`, and the store keeps
            // driving the calls already inside it.
            self.draining.store(true, Ordering::Release);
            let sender = self
                .actor
                .lock()
                .expect("wasm actor lock")
                .as_ref()
                .map(|handle| handle.tx.clone());
            let Some(sender) = sender else {
                // Never instantiated: nothing is running, nothing to wait for.
                return;
            };
            let _ = sender.send(WasmCommand::Drain);
            loop {
                let quiet = self.retired.notified();
                if self.active.load(Ordering::Acquire) == 0 {
                    break;
                }
                quiet.await;
            }
        })
    }
}
