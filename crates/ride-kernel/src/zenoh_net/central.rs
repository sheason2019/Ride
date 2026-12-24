//! Central single-port HTTP server + embedded private loopback Zenoh
//! router hosting `auth_usrpwd` and `ride/v1/info`. External peers connect
//! over a single HTTP(S) port (`/zenoh` WebSocket, `/blobs/{sha256}` on apex,
//! and per-module isolated subdomain origins `<storage_key>.*`).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::net::TcpListener;
use tokio::task::AbortHandle;

use crate::auth::{AuthGate, RouterAuth};
use crate::build_info::BUILD_INFO;
use crate::foundation::{KernelError, PROTOCOL_VERSION};
use crate::locator::{allocate_bind_addr, connectable_http_url, socket_addr_to_locator};
use crate::wasm::Orchestrator;
use crate::zenoh_proto::{
    KEY_INFO, NetworkLink, ProbeReply, ZenohGuard, build_router_config, reply_ok_json,
    spawn_queryable,
};

use super::http_server::{AssetsRootResolver, BlobReader, CentralHttpServer, HttpHandlerResolver};

struct CentralTasks {
    handles: Vec<AbortHandle>,
}

impl Drop for CentralTasks {
    fn drop(&mut self) {
        for handle in self.handles.drain(..) {
            handle.abort();
        }
    }
}

pub struct OpenedRouter {
    pub session: zenoh::Session,
    pub port: u16,
    pub url: String,
    pub connectable_url: String,
    listeners: Vec<TcpListener>,
    auth: AuthGate,
    internal_ws_url: String,
}

pub struct ZenohCentral {
    session: ZenohGuard<zenoh::Session>,
    url: String,
    tasks: Mutex<CentralTasks>,
    http_server: Mutex<Option<CentralHttpServer>>,
}

impl ZenohCentral {
    pub async fn open_router(bind: SocketAddr, auth: &AuthGate) -> Result<OpenedRouter, String> {
        let router_auth = auth.router_auth().map_err(|err| err.to_string())?;
        let listener = TcpListener::bind(bind)
            .await
            .map_err(|err| format!("failed to bind {bind}: {err}"))?;
        let bound_addr = listener
            .local_addr()
            .map_err(|err| format!("failed to inspect bound addr {bind}: {err}"))?;
        let mut listeners = vec![listener];
        if matches!(
            bound_addr.ip(),
            IpAddr::V4(Ipv4Addr::LOCALHOST) | IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        ) && let Ok(v6) = TcpListener::bind(SocketAddr::new(
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            bound_addr.port(),
        ))
        .await
        {
            listeners.push(v6);
        }
        let (session, internal_ws_addr) = open_internal_ws_router(&router_auth).await?;
        Ok(OpenedRouter {
            session,
            port: bound_addr.port(),
            url: socket_addr_to_locator(bound_addr),
            connectable_url: connectable_http_url(bound_addr),
            listeners,
            auth: auth.clone(),
            internal_ws_url: format!("ws://{internal_ws_addr}"),
        })
    }

    pub async fn attach_with_http<FB, FA>(
        orchestrator: Orchestrator,
        opened: OpenedRouter,
        read_blob: FB,
        resolve_assets_root: FA,
    ) -> Result<Arc<Self>, String>
    where
        FB: Fn(&str) -> Result<Option<Vec<u8>>, String> + Send + Sync + 'static,
        FA: Fn(&str) -> Result<Option<PathBuf>, String> + Send + Sync + 'static,
    {
        let handles = vec![spawn_info(&opened.session).await?];
        let http_bus = orchestrator.bus();
        let resolve_http_handler: HttpHandlerResolver =
            Arc::new(move |storage_key| http_bus.http_handler_by_storage_key(storage_key));
        let http_server = CentralHttpServer::spawn(
            opened.listeners,
            opened.auth,
            opened.internal_ws_url,
            Arc::new(read_blob) as BlobReader,
            Arc::new(resolve_assets_root) as AssetsRootResolver,
            resolve_http_handler,
        );
        let central = Arc::new(Self {
            session: ZenohGuard::new(opened.session),
            url: opened.url,
            tasks: Mutex::new(CentralTasks { handles }),
            http_server: Mutex::new(Some(http_server)),
        });
        let link: Arc<dyn NetworkLink> = central.clone();
        orchestrator.attach_link(Arc::downgrade(&link));
        Ok(central)
    }

    pub async fn attach(
        orchestrator: Orchestrator,
        opened: OpenedRouter,
    ) -> Result<Arc<Self>, String> {
        Self::attach_with_http(orchestrator, opened, |_| Ok(None), |_| Ok(None)).await
    }

    pub fn locator(&self) -> &str {
        &self.url
    }

    pub async fn shutdown(&self) {
        if let Some(mut server) = self
            .http_server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            server.shutdown();
        }
        let handles =
            std::mem::take(&mut self.tasks.lock().unwrap_or_else(|e| e.into_inner()).handles);
        for handle in handles {
            handle.abort();
        }
        let _ = self.session.close().await;
    }
}

async fn open_internal_ws_router(
    auth: &RouterAuth,
) -> Result<(zenoh::Session, SocketAddr), String> {
    let mut last_err = String::new();
    for _ in 0..3 {
        let addr = allocate_bind_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .map_err(|err| format!("allocate internal Zenoh WS port: {err}"))?;
        let loc = format!("ws/{addr}");
        let cfg = build_router_config(&[loc], auth)?;
        match zenoh::open(cfg).await {
            Ok(session) => return Ok((session, addr)),
            Err(err) => last_err = err.to_string(),
        }
    }
    Err(format!("failed to open internal Zenoh router: {last_err}"))
}

async fn spawn_info(session: &zenoh::Session) -> Result<AbortHandle, String> {
    spawn_queryable(session, KEY_INFO, move |query| async move {
        let reply = ProbeReply {
            protocol: PROTOCOL_VERSION.to_string(),
            version: BUILD_INFO.version.to_string(),
            authenticated: true,
        };
        reply_ok_json(&query, &reply).await;
    })
    .await
}

impl NetworkLink for ZenohCentral {
    fn is_central(&self) -> bool {
        true
    }

    fn peer_uid(&self) -> Option<&str> {
        None
    }

    fn is_linked(&self) -> bool {
        true
    }

    fn linked_watch(&self) -> Option<tokio::sync::watch::Receiver<bool>> {
        None
    }

    fn session(&self) -> Option<zenoh::Session> {
        Some((*self.session).clone())
    }

    fn wait_linked(
        &self,
        _timeout: std::time::Duration,
    ) -> futures::future::BoxFuture<'_, Result<(), KernelError>> {
        Box::pin(async { Ok(()) })
    }
}
