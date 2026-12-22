//! Center (daemon) embedded Zenoh router hosting TLS 1.3 + `auth_usrpwd`,
//! `ride/v1/info` probe endpoint, and CAS blob reads. Bus RPC, gather,
//! pub/sub, and liveliness all run directly on `Bus`'s single router session.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio::task::AbortHandle;

use crate::auth::{AuthGate, RouterTlsAuth};
use crate::build_info::BUILD_INFO;
use crate::foundation::{KernelError, PROTOCOL_VERSION, is_valid_sha256_hex};
use crate::locator::{allocate_bind_addr, socket_addr_to_locator};
use crate::wasm::Orchestrator;
use crate::zenoh_proto::{
    KEY_BLOBS_SUB, KEY_INFO, NetworkLink, ProbeReply, ZenohGuard, blob_key, build_router_config,
    reply_kernel_err, reply_ok_json, spawn_queryable, trailing_segment,
};

type BlobReader = Arc<dyn Fn(&str) -> Result<Option<Vec<u8>>, String> + Send + Sync>;

struct CenterTasks {
    handles: Vec<AbortHandle>,
}

impl Drop for CenterTasks {
    fn drop(&mut self) {
        for handle in self.handles.drain(..) {
            handle.abort();
        }
    }
}

pub struct OpenedRouter {
    pub session: zenoh::Session,
    pub bound_addr: SocketAddr,
    pub locator: String,
}

pub struct ZenohCenter {
    session: ZenohGuard<zenoh::Session>,
    bound_addr: SocketAddr,
    locator: String,
    tasks: Mutex<CenterTasks>,
}

impl ZenohCenter {
    pub async fn open_router(bind: SocketAddr, auth: &AuthGate) -> Result<OpenedRouter, String> {
        let tls = auth.router_tls_auth().map_err(|err| err.to_string())?;
        let (session, bound_addr, locator) = open_router_with_retry(bind, &tls).await?;
        Ok(OpenedRouter {
            session,
            bound_addr,
            locator,
        })
    }

    pub async fn attach_with_blobs<F>(
        orchestrator: Orchestrator,
        opened: OpenedRouter,
        read_blob: F,
    ) -> Result<Arc<Self>, String>
    where
        F: Fn(&str) -> Result<Option<Vec<u8>>, String> + Send + Sync + 'static,
    {
        let handles = vec![
            spawn_info(&opened.session).await?,
            spawn_blobs(&opened.session, Arc::new(read_blob)).await?,
        ];
        let center = Arc::new(Self {
            session: ZenohGuard::new(opened.session),
            bound_addr: opened.bound_addr,
            locator: opened.locator,
            tasks: Mutex::new(CenterTasks { handles }),
        });
        let link: Arc<dyn NetworkLink> = center.clone();
        orchestrator.attach_link(Arc::downgrade(&link));
        Ok(center)
    }

    pub async fn attach(
        orchestrator: Orchestrator,
        opened: OpenedRouter,
    ) -> Result<Arc<Self>, String> {
        Self::attach_with_blobs(orchestrator, opened, |_| Ok(None)).await
    }

    pub fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    pub fn locator(&self) -> &str {
        &self.locator
    }

    pub async fn shutdown(&self) {
        let handles =
            std::mem::take(&mut self.tasks.lock().unwrap_or_else(|e| e.into_inner()).handles);
        for handle in handles {
            handle.abort();
        }
        let _ = self.session.close().await;
    }
}

async fn open_router_with_retry(
    requested: SocketAddr,
    tls: &RouterTlsAuth,
) -> Result<(zenoh::Session, SocketAddr, String), String> {
    let mut last_err = String::new();
    let tries = if requested.port() == 0 { 3 } else { 1 };
    for _ in 0..tries {
        let addr =
            allocate_bind_addr(requested).map_err(|err| format!("bind {requested}: {err}"))?;
        let locator = socket_addr_to_locator(addr);
        let cfg = build_router_config(&locator, tls)?;
        match zenoh::open(cfg).await {
            Ok(session) => return Ok((session, addr, locator)),
            Err(err) => last_err = err.to_string(),
        }
    }
    Err(format!(
        "failed to open Zenoh router on {requested}: {last_err}"
    ))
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

impl NetworkLink for ZenohCenter {
    fn is_center(&self) -> bool {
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

async fn spawn_blobs(
    session: &zenoh::Session,
    read_blob: BlobReader,
) -> Result<AbortHandle, String> {
    spawn_queryable(session, KEY_BLOBS_SUB, move |query| {
        let read_blob = Arc::clone(&read_blob);
        async move {
            let Some(sha) = trailing_segment(query.key_expr().as_str()) else {
                reply_kernel_err(&query, &KernelError::invalid("missing blob digest")).await;
                return;
            };
            if !is_valid_sha256_hex(sha) {
                reply_kernel_err(&query, &KernelError::invalid("invalid sha256 digest")).await;
                return;
            }
            match read_blob(sha) {
                Ok(Some(bytes)) => {
                    let _ = query.reply(blob_key(sha), bytes).await;
                }
                Ok(None) => {
                    reply_kernel_err(&query, &KernelError::not_found(format!("blob {sha}"))).await;
                }
                Err(err) => {
                    reply_kernel_err(&query, &KernelError::internal(err)).await;
                }
            }
        }
    })
    .await
}
