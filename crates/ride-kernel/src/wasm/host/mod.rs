//! The Wasmtime 50 Component Model host: the bindgen world, the per-store
//! `HostState` a module's capabilities read from, and the runtime that
//! compiles and instantiates a component.
//!
//! Everything a guest can reach — `sys`, `process`, the network host, WASI
//! http — is implemented here against the one `HostState` each store owns, so
//! a capability's permission check and the data it reads are the same bundle
//! context. The per-instance actor loop lives in [`actor`].

use super::*;

mod actor;
mod runtime;
mod sqlite;
mod stream;
/// The `sys` interface's host side: what the guest learns about the machine
/// and its connection. (`sys_env`, not `sys`: the bindgen module of that name
/// is what this file is implementing.)
mod sys_env;

pub use actor::WasmModule;
pub use actor::wasm_executor;
use bindings::ride::kernel::{process, sys};
pub use runtime::WasmRuntime;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::task::{Context, Poll};
pub(crate) use stream::TypedProducer;
pub use stream::pipe_stream;
use wasmtime::component::{
    Accessor, Component, Destination, HasSelf, Instance, Linker, ResourceTable, Source,
    StreamConsumer, StreamProducer, StreamReader, StreamResult, TaskGroupHook, TaskGroupId,
};
use wasmtime::{Config, Engine, Store, StoreContextMut};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

pub mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "kernel-module",
        exports: { default: async },
        additional_derives: [
            PartialEq,
            serde::Serialize,
            serde::Deserialize,
        ],
        with: {
            "ride:kernel/ride-network-host.context": crate::wasm::NetworkContext,
            "ride:kernel/sqlite.connection": crate::wasm::host::sqlite::HostSqliteConn,
        },
    });
}

pub struct HostState {
    bus: Bus,
    wasi: WasiCtx,
    http_ctx: wasmtime_wasi_http::WasiHttpCtx,
    http_hooks: RideHttpHooks,
    group_tracker: Arc<std::sync::Mutex<Option<TaskGroupId>>>,
    onion_hops: Arc<std::sync::Mutex<HashMap<TaskGroupId, ActiveOnionHop>>>,
    bundle_ctx: BundleContext,
    module_manifest: ModuleManifest,
    connections: crate::hub::ConnectionHub,
    listener_index: Arc<std::sync::Mutex<Option<ComponentExportIndex>>>,
    table: ResourceTable,
}

/// The live network chain a task group is inside, so `ctx.next()` can
/// resume it. Only the chain id is needed now that typed onion is gone.
#[derive(Clone)]
struct ActiveOnionHop {
    chain_id: u64,
}

struct TaskGroupTracker {
    current: Arc<std::sync::Mutex<Option<TaskGroupId>>>,
    onion_hops: Arc<std::sync::Mutex<HashMap<TaskGroupId, ActiveOnionHop>>>,
}

impl TaskGroupHook for TaskGroupTracker {
    fn handle_start(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        let _ = id;
        Ok(())
    }

    fn handle_enter(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        *self.current.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
        Ok(())
    }

    fn handle_exit(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if *current == Some(id) {
            *current = None;
        }
        Ok(())
    }

    fn handle_finish(&mut self, id: TaskGroupId) -> wasmtime::Result<()> {
        self.onion_hops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        Ok(())
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl wasmtime_wasi_http::WasiHttpView for HostState {
    fn http(&mut self) -> wasmtime_wasi_http::WasiHttpCtxView<'_> {
        wasmtime_wasi_http::WasiHttpCtxView {
            ctx: &mut self.http_ctx,
            table: &mut self.table,
            hooks: &mut self.http_hooks,
        }
    }
}

struct RideHttpHooks {
    allow_net: bool,
    client_auth: Option<crate::auth::ClientCredential>,
}

impl wasmtime_wasi_http::WasiHttpHooks for RideHttpHooks {
    fn send_request(
        &mut self,
        mut request: http::Request<wasmtime_wasi_http::WasiBody>,
        options: Option<wasmtime_wasi_http::RequestOptions>,
        fut: Box<dyn std::future::Future<Output = Result<(), wasmtime_wasi_http::Error>> + Send>,
    ) -> Box<
        dyn std::future::Future<
                Output = Result<
                    (
                        http::Response<wasmtime_wasi_http::WasiBody>,
                        Box<
                            dyn std::future::Future<Output = Result<(), wasmtime_wasi_http::Error>>
                                + Send,
                        >,
                    ),
                    wasmtime_wasi_http::Error,
                >,
            > + Send,
    > {
        let _ = fut;
        if !self.allow_net {
            return Box::new(async { Err(wasmtime_wasi_http::Error::HttpRequestDenied) });
        }
        if let Some(auth) = &self.client_auth
            && !request.headers().contains_key(http::header::COOKIE)
        {
            let token = match auth.token() {
                Ok(token) => token,
                Err(err) => {
                    let message = err.to_string();
                    return Box::new(async move {
                        Err(wasmtime_wasi_http::Error::InternalError(Some(message)))
                    });
                }
            };
            let cookie = format!("{}={token}", crate::auth::SESSION_COOKIE);
            match http::HeaderValue::from_str(&cookie) {
                Ok(value) => {
                    request.headers_mut().insert(http::header::COOKIE, value);
                }
                Err(err) => {
                    let message = err.to_string();
                    return Box::new(async move {
                        Err(wasmtime_wasi_http::Error::InternalError(Some(message)))
                    });
                }
            }
        }
        // `wasmtime-wasi-http`'s p3 client handler polls this future once
        // and spawns it when pending, so the hyper connection is driven
        // even when the guest only reads the response body.
        Box::new(async move {
            use http_body_util::BodyExt;
            // Its client bounds a send only through the request options,
            // and its TLS handshake reads none of them: a connect that
            // hangs would hold the store forever. A send is over once the
            // first body byte lands, so connect and first byte bound it
            // together.
            let sent = options.unwrap_or_default();
            let outer = sent
                .connect_timeout
                .unwrap_or(std::time::Duration::from_secs(30))
                .saturating_add(
                    sent.first_byte_timeout
                        .unwrap_or(std::time::Duration::from_secs(120)),
                );
            let sent = match tokio::time::timeout(
                outer,
                wasmtime_wasi_http::default_send_request(request, Some(sent)),
            )
            .await
            {
                Ok(sent) => sent,
                Err(_) => Err(wasmtime_wasi_http::Error::ConnectionTimeout),
            };
            sent.map(|(response, io)| {
                (
                    response.map(BodyExt::boxed_unsync),
                    Box::new(io)
                        as Box<
                            dyn std::future::Future<Output = Result<(), wasmtime_wasi_http::Error>>
                                + Send,
                        >,
                )
            })
        })
    }
}

impl HostState {
    fn new(
        bus: Bus,
        bundle_ctx: BundleContext,
        module_manifest: ModuleManifest,
        listener_index: Option<ComponentExportIndex>,
        group_tracker: Arc<std::sync::Mutex<Option<TaskGroupId>>>,
        onion_hops: Arc<std::sync::Mutex<HashMap<TaskGroupId, ActiveOnionHop>>>,
    ) -> Self {
        let http_hooks = RideHttpHooks {
            allow_net: bundle_ctx.allows(DangerousPermission::HostNet),
            client_auth: bundle_ctx.client_auth.clone(),
        };
        let takeover_paths = bundle_ctx
            .allow_embedded_takeover
            .then(|| bundle_ctx.paths.clone());
        // The hub belongs to the host, not to one guest instance: a
        // replacement instantiation must keep the links already
        // registered on it (a swap replaces the module under live
        // sockets), so the first hub made is the one every instance
        // shares. Its uid is the identity the sockets were admitted
        // under; a fresh hub would strand every registered peer.
        let connections = bus
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| {
                crate::hub::ConnectionHub::new(bundle_ctx.client_auth.clone(), takeover_paths)
            })
            .clone();
        let mut builder = WasiCtxBuilder::new();
        builder
            .allow_blocking_current_thread(true)
            .stdout(std::io::stderr())
            .inherit_stderr();
        if bundle_ctx.allows(DangerousPermission::HostEnv) {
            // `PWD` must not reach the guest: wasi-libc aliases the
            // preopen prefix to it, and a path exactly equal to `$PWD`
            // strips to an empty relative path, which `wasmtime-wasi`
            // refuses with ENOENT.
            for (k, v) in std::env::vars() {
                if k != "PWD" {
                    builder.env(&k, &v);
                }
            }
        }
        if let Err(err) = std::fs::create_dir_all(&bundle_ctx.sandbox_dir) {
            eprintln!(
                "warning: cannot create sandbox dir `{}`: {err}",
                bundle_ctx.sandbox_dir.display()
            );
        }
        // Canonical spelling: a sandbox reached through a symlink (Android's
        // `/data/user/0/<pkg>` -> `/data/data/<pkg>`) otherwise makes the
        // guest cross an absolute symlink inside its preopen, which the WASI
        // sandbox answers with PERM.
        let sandbox_dir = sys_env::canonical_dir(&bundle_ctx.sandbox_dir);
        if let Err(err) = builder.preopened_dir(&sandbox_dir, "/bundle", FsPerms::ReadWrite) {
            eprintln!(
                "warning: cannot preopen sandbox dir `{}` as `/bundle`: {err}",
                sandbox_dir.display()
            );
        }
        // The guest sees only its own sandbox here. The host's `RIDE_BUNDLE_DIR`
        // names the development bundle directory and must not leak into the
        // guest, where it would mean something entirely different.
        builder.env("RIDE_SANDBOX_DIR", "/bundle");
        if bundle_ctx.allows(DangerousPermission::HostFs) {
            // The ride home in canonical spelling: `RIDE_HOME` reaches the
            // guest as a host path it maps through `/host`, and a spelling
            // that crosses a symlink (Android `/data/user/0/<pkg>`) makes
            // that traversal fail with PERM inside the sandbox.
            let ride_root = sys_env::canonical_dir(bundle_ctx.paths.root());
            #[cfg(unix)]
            let plan = match builder.preopened_dir("/", "/host", FsPerms::ReadWrite) {
                Ok(_) => sys_env::HostMountPlan::SystemRoot,
                Err(err) => {
                    // The Android app sandbox may refuse to open `/` at
                    // all. Shrink the mount to the ride home — the one tree
                    // a host_fs guest must reach — and re-root its paths
                    // there instead of mounting nothing.
                    eprintln!(
                        "warning: cannot preopen `/` as `/host` ({err}); \
                         mounting the ride home `{}` as `/host` instead",
                        ride_root.display()
                    );
                    let _ = std::fs::create_dir_all(ride_root.join("tmp"));
                    if let Err(err) = builder.preopened_dir(&ride_root, "/host", FsPerms::ReadWrite)
                    {
                        eprintln!(
                            "warning: cannot preopen the ride home `{}` as `/host`: {err}",
                            ride_root.display()
                        );
                    }
                    sys_env::HostMountPlan::RideHome
                }
            };
            #[cfg(windows)]
            let plan = {
                for letter in b'A'..=b'Z' {
                    let drive = char::from(letter);
                    let root = format!("{drive}:\\");
                    if std::path::Path::new(&root).is_dir()
                        && let Err(err) = builder.preopened_dir(
                            &root,
                            format!("/host/{drive}"),
                            FsPerms::ReadWrite,
                        )
                    {
                        eprintln!(
                            "warning: cannot preopen drive `{root}` as `/host/{drive}`: {err}"
                        );
                    }
                }
                sys_env::HostMountPlan::SystemRoot
            };
            #[cfg(not(any(unix, windows)))]
            let plan = sys_env::HostMountPlan::SystemRoot;
            // A bundle with the host filesystem may run the workspace: tell
            // it where its home is, so an unparameterised `init()` can open
            // the workspace from disk without a workspace-open channel
            // carrying the path in. It is a host path; the guest maps it
            // through its `/host` mount itself.
            builder.env("RIDE_HOME", sys_env::guest_ride_home(&plan, &ride_root));
            // Temp files land under /host when host_fs is granted so host tool
            // runs can share them, while restricted bundles keep TMPDIR inside
            // /bundle/tmp without leaking host paths. On Android the temp
            // dir is canonicalised for the same symlink reason as the ride
            // home; elsewhere the spelling the host already uses is kept.
            let host_tmp = if cfg!(target_os = "android") {
                sys_env::canonical_dir(&std::env::temp_dir())
            } else {
                std::env::temp_dir()
            };
            builder.env("TMPDIR", sys_env::guest_tmp_dir(&plan, &host_tmp));
        } else {
            let _ = std::fs::create_dir_all(bundle_ctx.sandbox_dir.join("tmp"));
            builder.env("TMPDIR", "/bundle/tmp");
        }
        let table = ResourceTable::new();
        Self {
            bus,
            wasi: builder.build(),
            http_ctx: wasmtime_wasi_http::WasiHttpCtx::new(),
            http_hooks,
            group_tracker,
            onion_hops,
            bundle_ctx,
            module_manifest,
            connections,
            listener_index: Arc::new(std::sync::Mutex::new(listener_index)),
            table,
        }
    }
}

impl bindings::ride::kernel::process::Host for HostState {}
impl bindings::ride::kernel::ride_network_host::Host for HostState {}

impl bindings::ride::kernel::ride_network_host::HostContext for HostState {
    fn new(&mut self) -> Resource<NetworkContext> {
        Resource::new_own(self.bus.network.open() as u32)
    }

    fn get_value(&mut self, self_: Resource<NetworkContext>, key: String) -> Option<Vec<u8>> {
        self.bus.network.get(u64::from(self_.rep()), &key)
    }

    fn set_value(&mut self, self_: Resource<NetworkContext>, key: String, value: Vec<u8>) {
        if crate::wasm::network::is_reserved_chain_key(&key) {
            return;
        }
        self.bus.network.set(u64::from(self_.rep()), key, value);
    }

    fn drop(&mut self, rep: Resource<NetworkContext>) -> wasmtime::Result<()> {
        self.bus.network.close(u64::from(rep.rep()));
        Ok(())
    }
}

/// `next` resumes the chain where the listener running under this task
/// group left it. Called outside a listening chain there is no hop and no
/// channel, which is the guest's mistake, so it answers with an error.
impl<T: 'static> bindings::ride::kernel::ride_network_host::HostContextWithStore<T>
    for HasSelf<HostState>
{
    async fn next(
        accessor: &Accessor<T, Self>,
        self_: Resource<NetworkContext>,
    ) -> Result<(), String> {
        let (hop, bus) = accessor.with(|mut access| {
            let state = access.get();
            let hop = state
                .group_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .and_then(|group| {
                    state
                        .onion_hops
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&group)
                        .cloned()
                });
            (hop, state.bus.clone())
        });
        let hop = hop.ok_or_else(|| "`next` was called outside a listening chain".to_string())?;
        let _ = self_;
        let step = bus
            .network
            .cursor(hop.chain_id)
            .map_err(|err| err.reason())?;
        bus.run_network(hop.chain_id, step).await
    }
}

impl<T: 'static> bindings::ride::kernel::process::HostWithStore<T> for HasSelf<HostState> {
    async fn spawn(
        accessor: &Accessor<T, Self>,
        req: process::SpawnRequest,
        stdin: Option<StreamReader<String>>,
    ) -> Result<StreamReader<process::ProcessEvent>, process::SpawnError> {
        let allowed = accessor.with(|mut access| {
            access
                .get()
                .bundle_ctx
                .allows(DangerousPermission::HostExec)
        });
        if !allowed {
            return Err(process::SpawnError::Forbidden(
                "bundle lacks dangerous permission `host_exec`".into(),
            ));
        }
        let stdin = match stdin {
            None => None,
            Some(reader) => Some(
                pipe_stream(accessor, reader)
                    .map_err(|err| process::SpawnError::Failed(err.reason()))?,
            ),
        };
        let stream = crate::host::spawn_process(req, stdin)
            .map_err(|err| process::SpawnError::Failed(err.reason()))?;
        accessor
            .with(|mut access| {
                StreamReader::new(
                    &mut access,
                    TypedProducer {
                        stream,
                        on_error: Some(process::ProcessEvent::Exit(-1)),
                    },
                )
            })
            .map_err(|err| process::SpawnError::Failed(err.to_string()))
    }
}

impl<T: 'static + Send> bindings::ride::kernel::ride_network_host::HostWithStore<T>
    for HasSelf<HostState>
{
    async fn emit(
        accessor: &Accessor<T, Self>,
        channel: String,
        ctx: Resource<NetworkContext>,
    ) -> Result<(), String> {
        let (bus, caller_bundle, caller_module, allowed) = accessor.with(|mut access| {
            let state = access.get();
            let caller_bundle = state.bundle_ctx.bundle_name.clone();
            let caller_module = if state.bundle_ctx.module_name.is_empty() {
                state.module_manifest.name.clone()
            } else {
                state.bundle_ctx.module_name.clone()
            };
            let allowed = state.module_manifest.allows_emit_channel(&channel);
            (state.bus.clone(), caller_bundle, caller_module, allowed)
        });
        if !allowed {
            return Err(format!(
                "module `{caller_bundle}::{caller_module}` is not permitted to emit on channel `{channel}`"
            ));
        }
        let chain_id = u64::from(ctx.rep());
        // Unforgeable caller identity stamped by the host; `set_value` drops
        // guest writes to these keys.
        bus.network.set(
            chain_id,
            crate::wasm::network::CHAIN_CALLER_BUNDLE.to_string(),
            caller_bundle.into_bytes(),
        );
        bus.network.set(
            chain_id,
            crate::wasm::network::CHAIN_CALLER_MODULE.to_string(),
            caller_module.into_bytes(),
        );
        // The context is the chain, so a marker the emitter wrote is a
        // value on it. One rule reads them, and both this and a test go
        // through it.
        let route = bus.route_of(chain_id);
        match route {
            Route::Callback => {
                // An event, not a request: every listener that declared
                // the channel sees it — the mounted ones and the ones still
                // draining, each of which may own streams the event
                // belongs to. Nobody owns the chain, so there is no `next`
                // to walk; the delivery is done when the last listener has
                // seen it.
                let target = bus.target_of(chain_id);
                let target_ref = target
                    .as_ref()
                    .map(|(bundle, module)| (bundle.as_str(), module.as_str()));
                let steps = match bus.network_steps_for(&channel, true, target_ref) {
                    Ok(steps) => steps,
                    Err(err) => return Err(err.reason()),
                };
                for module in steps {
                    let invocation = ListenerInvocation {
                        channel: channel.clone(),
                        chain_id,
                    };
                    let _ = module.invoke_listener(&bus, invocation).await;
                }
                bus.network.retire(chain_id);
                Ok(())
            }
            Route::Continue | Route::Request => {
                // A request walks the chain. `continue` only decides
                // whether the instances still draining are among the
                // steps, so the answer can come back from the one that
                // still holds the conversation. An optional hook with no
                // listener is a no-op: an extension point nobody subscribed
                // to must not break its caller.
                let reaches_draining = route.reaches_draining();
                if bus.optional_has_no_listener(chain_id, &channel, reaches_draining)? {
                    bus.network.retire(chain_id);
                    return Ok(());
                }
                bus.open_network_steps(chain_id, &channel, reaches_draining)?;
                let out = bus.run_network(chain_id, 0).await;
                bus.network.retire(chain_id);
                out
            }
        }
    }
}
