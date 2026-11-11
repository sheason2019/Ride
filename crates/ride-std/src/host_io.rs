//! Wire envelopes and pluggable native host interface (`HostIo`).
//!
//! Inside `ride_std.wasm`, all OS/network operations flow through the WIT
//! `ride:kernel/bus` imports. When `ride-std` is linked natively into a
//! client (`ride-cli`, `ride-ratatui`, `ride-flutter`, or integration tests),
//! [`HostIo`] lets the native microkernel (`ride-kernel`) supply socket,
//! lock, and Wasm-daemon hosting without `ride-std` depending on `ride-kernel`
//! or any native OS/network crates.

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::any::Any;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireFrame {
    pub head: String,
    pub body: Vec<u8>,
}

impl WireFrame {
    pub fn new(head: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            head: head.into(),
            body,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpSseRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireHttpRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireWsOpen {
    pub conn_id: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireBashRequest {
    pub command: String,
    pub timeout_ms: u64,
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireStdioRequest {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct ResourceSnapshot {
    pub pid: u32,
    pub process_cpu_pct: f32,
    pub process_mem_bytes: u64,
    pub host_cpu_pct: f32,
    pub host_mem_used_bytes: u64,
}

pub struct HostedServer {
    pub port: u16,
    pub handle: Box<dyn Any + Send + Sync>,
}

pub trait HostIo: Send + Sync + 'static {
    fn spawn(&self, fut: BoxFuture<'static, ()>);

    fn sleep(&self, dur: Duration) -> BoxFuture<'static, ()>;

    fn acquire_lock(
        &self,
        lock_path: &Path,
    ) -> std::io::Result<Result<Box<dyn Any + Send + Sync>, ()>>;

    fn is_lock_held(&self, lock_path: &Path) -> bool;

    fn serve_wasm_daemon(
        &self,
        wasm_bytes: Vec<u8>,
        init_json: Vec<u8>,
        bind: SocketAddr,
    ) -> BoxFuture<'static, Result<HostedServer, String>>;

    fn http_request(
        &self,
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> BoxFuture<'static, Result<(u16, Vec<(String, String)>, Vec<u8>), String>>;

    fn http_post_stream(
        &self,
        url: &str,
        headers: Vec<(String, String)>,
        chunks: BoxStream<'static, Result<Vec<u8>, std::io::Error>>,
    ) -> BoxFuture<'static, Result<(u16, Vec<u8>), String>>;

    fn ws_connect(
        &self,
        ws_url: &str,
        headers: Vec<(String, String)>,
    ) -> BoxFuture<
        'static,
        Result<
            (
                BoxStream<'static, Result<String, String>>,
                mpsc::Sender<String>,
            ),
            (Option<u16>, String),
        >,
    >;

    fn bash_stream(&self, req: WireBashRequest) -> BoxStream<'static, Result<WireFrame, String>>;

    fn sse_stream(&self, req: HttpSseRequest) -> BoxStream<'static, Result<WireFrame, String>>;

    fn stdio_stream(
        &self,
        req: WireStdioRequest,
    ) -> BoxFuture<'static, Result<BoxStream<'static, Result<WireFrame, String>>, String>>;

    fn sys_info(&self) -> ResourceSnapshot;

    fn machine_code(&self) -> String;
}

static HOST_IO: OnceLock<Arc<dyn HostIo>> = OnceLock::new();

pub fn install_host_io(host: Arc<dyn HostIo>) {
    let _ = HOST_IO.set(host);
}

pub fn try_host_io() -> Option<&'static Arc<dyn HostIo>> {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    {
        crate::install_kernel_host!();
    }
    HOST_IO.get()
}

pub fn host_io() -> &'static Arc<dyn HostIo> {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    {
        crate::install_kernel_host!();
    }
    HOST_IO
        .get()
        .expect("native HostIo has not been installed; call ride_std::install_kernel_host!() first")
}

pub mod __private {
    pub use futures::Stream;
}

/// Installs the [`HostIo`] implementation backed by `ride_kernel::host` in
/// any native crate (`ride-cli`, `ride-ratatui`, `ride-flutter`, or tests).
#[macro_export]
macro_rules! install_kernel_host {
    () => {{
        static ONCE: ::std::sync::Once = ::std::sync::Once::new();
        ONCE.call_once(|| {
            use $crate::host_io::{
                HostIo, HostedServer, HttpSseRequest, ResourceSnapshot, WireBashRequest, WireFrame,
                WireStdioRequest, install_host_io,
            };

            fn make_wire_frame(head: String, body: Vec<u8>) -> WireFrame {
                WireFrame::new(head, body)
            }

            struct KernelBridge {
                socket: ::ride_kernel::host::ClientSocket,
                http_mod: ::ride_kernel::host::HttpHostModule,
                orch: ::ride_kernel::Orchestrator,
                sampler: ::std::sync::Mutex<::ride_kernel::host::ResourceSampler>,
            }

            impl HostIo for KernelBridge {
                fn spawn(
                    &self,
                    fut: ::std::pin::Pin<Box<dyn ::std::future::Future<Output = ()> + Send>>,
                ) {
                    if let Ok(handle) = ::tokio::runtime::Handle::try_current() {
                        handle.spawn(fut);
                    } else {
                        let _ = ::std::thread::spawn(move || {
                            if let Ok(rt) = ::tokio::runtime::Builder::new_current_thread()
                                .enable_all()
                                .build()
                            {
                                rt.block_on(fut);
                            }
                        });
                    }
                }

                fn sleep(
                    &self,
                    dur: ::std::time::Duration,
                ) -> ::std::pin::Pin<Box<dyn ::std::future::Future<Output = ()> + Send>>
                {
                    Box::pin(::tokio::time::sleep(dur))
                }

                fn acquire_lock(
                    &self,
                    lock_path: &::std::path::Path,
                ) -> ::std::io::Result<Result<Box<dyn ::std::any::Any + Send + Sync>, ()>>
                {
                    ::ride_kernel::host::acquire_exclusive_lock(lock_path).map(|res| {
                        res.map(|f| Box::new(f) as Box<dyn ::std::any::Any + Send + Sync>)
                    })
                }

                fn is_lock_held(&self, lock_path: &::std::path::Path) -> bool {
                    ::ride_kernel::host::is_file_locked(lock_path)
                }

                fn serve_wasm_daemon(
                    &self,
                    wasm_bytes: Vec<u8>,
                    init_json: Vec<u8>,
                    bind: ::std::net::SocketAddr,
                ) -> ::std::pin::Pin<
                    Box<dyn ::std::future::Future<Output = Result<HostedServer, String>> + Send>,
                > {
                    Box::pin(async move {
                        let init = ::ride_kernel::Frame::new("workspace.open", init_json);
                        let server =
                            ::ride_kernel::host::serve_wasm_daemon(&wasm_bytes, init, bind).await?;
                        Ok(HostedServer {
                            port: server.port,
                            handle: Box::new(server),
                        })
                    })
                }

                fn http_request(
                    &self,
                    method: &str,
                    url: &str,
                    headers: Vec<(String, String)>,
                    body: Option<Vec<u8>>,
                ) -> ::std::pin::Pin<
                    Box<
                        dyn ::std::future::Future<
                                Output = Result<(u16, Vec<(String, String)>, Vec<u8>), String>,
                            > + Send,
                    >,
                > {
                    let socket = self.socket.clone();
                    let method = method.to_string();
                    let url = url.to_string();
                    Box::pin(async move { socket.request(&method, &url, &headers, body).await })
                }

                fn http_post_stream(
                    &self,
                    url: &str,
                    headers: Vec<(String, String)>,
                    chunks: ::std::pin::Pin<
                        Box<
                            dyn $crate::host_io::__private::Stream<
                                    Item = Result<Vec<u8>, ::std::io::Error>,
                                > + Send,
                        >,
                    >,
                ) -> ::std::pin::Pin<
                    Box<dyn ::std::future::Future<Output = Result<(u16, Vec<u8>), String>> + Send>,
                > {
                    let socket = self.socket.clone();
                    let url = url.to_string();
                    Box::pin(async move { socket.post_stream_vec(&url, &headers, chunks).await })
                }

                fn ws_connect(
                    &self,
                    ws_url: &str,
                    headers: Vec<(String, String)>,
                ) -> ::std::pin::Pin<
                    Box<
                        dyn ::std::future::Future<
                                Output = Result<
                                    (
                                        ::std::pin::Pin<
                                            Box<
                                                dyn $crate::host_io::__private::Stream<
                                                        Item = Result<String, String>,
                                                    > + Send,
                                            >,
                                        >,
                                        ::tokio::sync::mpsc::Sender<String>,
                                    ),
                                    (Option<u16>, String),
                                >,
                            > + Send,
                    >,
                > {
                    let socket = self.socket.clone();
                    let ws_url = ws_url.to_string();
                    Box::pin(async move { socket.connect_ws(&ws_url, &headers).await })
                }

                fn bash_stream(
                    &self,
                    req: WireBashRequest,
                ) -> ::std::pin::Pin<
                    Box<
                        dyn $crate::host_io::__private::Stream<Item = Result<WireFrame, String>>
                            + Send,
                    >,
                > {
                    ::ride_kernel::host::bridge_bash_stream(
                        ::ride_kernel::host::WireBashRequest {
                            command: req.command,
                            timeout_ms: req.timeout_ms,
                            cwd: req.cwd,
                        },
                        make_wire_frame,
                    )
                }

                fn sse_stream(
                    &self,
                    req: HttpSseRequest,
                ) -> ::std::pin::Pin<
                    Box<
                        dyn $crate::host_io::__private::Stream<Item = Result<WireFrame, String>>
                            + Send,
                    >,
                > {
                    ::ride_kernel::host::bridge_sse_stream(
                        self.http_mod.clone(),
                        self.orch.bus(),
                        ::ride_kernel::host::HttpSseRequest {
                            url: req.url,
                            headers: req.headers,
                            body: req.body,
                        },
                        make_wire_frame,
                    )
                }

                fn stdio_stream(
                    &self,
                    req: WireStdioRequest,
                ) -> ::std::pin::Pin<
                    Box<
                        dyn ::std::future::Future<
                                Output = Result<
                                    ::std::pin::Pin<
                                        Box<
                                            dyn $crate::host_io::__private::Stream<
                                                    Item = Result<WireFrame, String>,
                                                > + Send,
                                        >,
                                    >,
                                    String,
                                >,
                            > + Send,
                    >,
                > {
                    let bus = self.orch.bus();
                    let kreq = ::ride_kernel::host::WireStdioRequest {
                        name: req.name,
                        command: req.command,
                        args: req.args,
                        env: req.env,
                        cwd: req.cwd,
                    };
                    Box::pin(async move {
                        ::ride_kernel::host::bridge_stdio_stream(bus, kreq, make_wire_frame).await
                    })
                }

                fn sys_info(&self) -> ResourceSnapshot {
                    let s = self
                        .sampler
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .refresh();
                    ResourceSnapshot {
                        pid: s.pid,
                        process_cpu_pct: s.process_cpu_pct,
                        process_mem_bytes: s.process_mem_bytes,
                        host_cpu_pct: s.host_cpu_pct,
                        host_mem_used_bytes: s.host_mem_used_bytes,
                    }
                }

                fn machine_code(&self) -> String {
                    ::ride_kernel::host::host_machine_code()
                }
            }

            install_host_io(::std::sync::Arc::new(KernelBridge {
                socket: ::ride_kernel::host::ClientSocket::new(),
                http_mod: ::ride_kernel::host::HttpHostModule::new(),
                orch: ::ride_kernel::Orchestrator::new(),
                sampler: ::std::sync::Mutex::new(::ride_kernel::host::ResourceSampler::new()),
            }));
        });
    }};
}
