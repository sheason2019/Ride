//! Central single-port HTTP gateway + pluggable MQ transport hub.
//! External peers connect over a single HTTP(S) port (`/mq` WebSocket,
//! `/blobs/{sha256}` on apex, and per-module isolated subdomain origins
//! `<storage_key>.*`).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use crate::auth::AuthGate;
use crate::foundation::KernelError;
use crate::wasm::Orchestrator;

use super::http_server::{
    BlobReader, CentralApex, GatewayMode, HttpHandlerResolver, KernelHttpServer,
};
use super::{MqBackend, MqLink, MqTransport, OpenedCentralMq, default_mq_backend};

pub struct MqCentral {
    transport: Arc<dyn MqTransport>,
    url: String,
    http_server: Mutex<Option<KernelHttpServer>>,
}

impl MqCentral {
    pub async fn open_router(bind: SocketAddr, auth: &AuthGate) -> Result<OpenedCentralMq, String> {
        let backend = default_mq_backend().map_err(|err| err.to_string())?;
        Self::open_router_with(backend.as_ref(), bind, auth).await
    }

    pub async fn open_router_with(
        backend: &dyn MqBackend,
        bind: SocketAddr,
        auth: &AuthGate,
    ) -> Result<OpenedCentralMq, String> {
        backend.open_central(bind, auth).await
    }

    pub async fn attach_with_http<FB>(
        orchestrator: Orchestrator,
        opened: OpenedCentralMq,
        read_blob: FB,
    ) -> Result<Arc<Self>, String>
    where
        FB: Fn(&str) -> Result<Option<Vec<u8>>, String> + Send + Sync + 'static,
    {
        let http_bus = orchestrator.bus();
        let resolve_http_handler: HttpHandlerResolver =
            Arc::new(move |storage_key| http_bus.http_handler_by_storage_key(storage_key));
        let http_server = KernelHttpServer::spawn(
            opened.listeners,
            GatewayMode::Central(CentralApex {
                auth: opened.auth,
                mq_ws_handler: opened.ws_handler,
                read_blob: Arc::new(read_blob) as BlobReader,
            }),
            resolve_http_handler,
        );
        let central = Arc::new(Self {
            transport: opened.transport,
            url: opened.url,
            http_server: Mutex::new(Some(http_server)),
        });
        let link: Arc<dyn MqLink> = central.clone();
        orchestrator.attach_link(Arc::downgrade(&link));
        Ok(central)
    }

    pub async fn attach(
        orchestrator: Orchestrator,
        opened: OpenedCentralMq,
    ) -> Result<Arc<Self>, String> {
        Self::attach_with_http(orchestrator, opened, |_| Ok(None)).await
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
        self.transport.close().await;
    }
}

impl MqLink for MqCentral {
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

    fn wait_linked(
        &self,
        _timeout: std::time::Duration,
    ) -> futures::future::BoxFuture<'_, Result<(), KernelError>> {
        Box::pin(async { Ok(()) })
    }
}
