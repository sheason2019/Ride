//! Center (daemon) embedded Zenoh router hosting `auth_usrpwd`,
//! `ride/v1/info` probe endpoint, and CAS blob reads. Bus RPC, gather,
//! pub/sub, and liveliness all run directly on `Bus`'s single router session.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio::task::AbortHandle;

use crate::auth::{AuthGate, RouterAuth};
use crate::build_info::BUILD_INFO;
use crate::foundation::{KernelError, PROTOCOL_VERSION, is_valid_sha256_hex};
use crate::locator::{normalize_listen_locator, resolve_listen_locator, socket_addr_to_locator};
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
    pub port: Option<u16>,
    pub locators: Vec<String>,
}

pub struct ZenohCenter {
    session: ZenohGuard<zenoh::Session>,
    locators: Vec<String>,
    tasks: Mutex<CenterTasks>,
}

impl ZenohCenter {
    pub async fn open_router(
        bind: SocketAddr,
        listen: &[String],
        auth: &AuthGate,
    ) -> Result<OpenedRouter, String> {
        let router_auth = auth.router_auth().map_err(|err| err.to_string())?;
        let mut requested = Vec::with_capacity(listen.len().max(1));
        if listen.is_empty() {
            requested.push(socket_addr_to_locator(bind));
        } else {
            for raw in listen {
                let loc = normalize_listen_locator(raw)?;
                if !requested.contains(&loc) {
                    requested.push(loc);
                }
            }
        }
        let (session, port, locators) = open_router_with_retry(&requested, &router_auth).await?;
        Ok(OpenedRouter {
            session,
            port,
            locators,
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
            locators: opened.locators,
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

    pub fn locator(&self) -> &str {
        &self.locators[0]
    }

    pub fn locators(&self) -> &[String] {
        &self.locators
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
    requested: &[String],
    auth: &RouterAuth,
) -> Result<(zenoh::Session, Option<u16>, Vec<String>), String> {
    let mut last_err = String::new();
    for attempt in 0..3 {
        let mut resolved = Vec::with_capacity(requested.len());
        let mut first_port = None;
        for loc in requested {
            let (r, port) = resolve_listen_locator(loc)?;
            first_port = first_port.or(port);
            resolved.push(r);
        }
        let cfg = build_router_config(&resolved, auth)?;
        match zenoh::open(cfg).await {
            Ok(session) => return Ok((session, first_port, resolved)),
            Err(err) if attempt < 2 && resolved != requested => last_err = err.to_string(),
            Err(err) => {
                last_err = err.to_string();
                break;
            }
        }
    }
    Err(format!(
        "failed to open Zenoh router on {}: {last_err}",
        requested.join(", ")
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
