//! Center (daemon) embedded Zenoh router hosting TLS 1.3 + `auth_usrpwd`,
//! `ride/v1/info` probe endpoint, and CAS blob reads. Bus RPC, gather,
//! pub/sub, and liveliness all run directly on `Bus`'s single router session.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio::task::AbortHandle;

use super::locator::{allocate_bind_addr, socket_addr_to_locator};
use super::protocol::{
    KEY_BLOBS_SUB, KEY_INFO, ProbeReply, blob_key, build_router_config, reply_kernel_err,
    reply_ok_json, spawn_queryable, trailing_segment,
};
use crate::auth::{AuthGate, RouterTlsAuth};
use crate::build_info::BUILD_INFO;
use crate::bundle::is_valid_sha256_hex;
use crate::wasm::{KernelError, Orchestrator, PROTOCOL_VERSION, ZenohGuard};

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

    pub async fn attach(
        orchestrator: Orchestrator,
        opened: OpenedRouter,
    ) -> Result<Arc<Self>, String> {
        let handles = vec![
            spawn_info(&opened.session).await?,
            spawn_blobs(&opened.session, orchestrator.clone()).await?,
        ];
        let center = Arc::new(Self {
            session: ZenohGuard::new(opened.session),
            bound_addr: opened.bound_addr,
            locator: opened.locator,
            tasks: Mutex::new(CenterTasks { handles }),
        });
        orchestrator.attach_center(&center);
        Ok(center)
    }

    pub fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    pub fn locator(&self) -> &str {
        &self.locator
    }

    pub(crate) fn session(&self) -> &zenoh::Session {
        &self.session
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

async fn spawn_blobs(
    session: &zenoh::Session,
    orchestrator: Orchestrator,
) -> Result<AbortHandle, String> {
    spawn_queryable(session, KEY_BLOBS_SUB, move |query| {
        let orchestrator = orchestrator.clone();
        async move {
            let Some(sha256) = trailing_segment(query.key_expr().as_str()) else {
                reply_kernel_err(&query, &KernelError::invalid("missing blob digest")).await;
                return;
            };
            if !is_valid_sha256_hex(sha256) {
                reply_kernel_err(&query, &KernelError::invalid("invalid sha256 digest")).await;
                return;
            }
            let Some(loader) = orchestrator.bus().loader() else {
                reply_kernel_err(
                    &query,
                    &KernelError::NotFound("no bundle loader on this daemon".into()),
                )
                .await;
                return;
            };
            match loader.peer_blob(sha256) {
                Ok(Some(bytes)) => {
                    let _ = query.reply(blob_key(sha256), bytes).await;
                }
                Ok(None) => {
                    reply_kernel_err(&query, &KernelError::NotFound("blob not found".into())).await;
                }
                Err(err) => reply_kernel_err(&query, &KernelError::internal(err)).await,
            }
        }
    })
    .await
}
