//! Bus-backed RPC and stream client session (`Session`).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use super::{ApiError, Failure};

/// One live stream of daemon updates, as every domain reads it.
pub type LiveStream<T> = BoxStream<'static, Result<T, ApiError>>;
const STEADY: Duration = Duration::from_secs(10);
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(2);
/// How long one daemon call may take to come back. An ask that outruns it has
/// lost its answer — a response after this is someone else's — and the caller
/// hears that instead of waiting on a daemon that stopped speaking.
const RPC_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Session {
    base_url: String,
    rpc: Arc<RpcPending>,
}

enum RpcAnswer {
    Provider(Box<crate::ride::std_provider::rpc::RpcOutcome>),
    Agent(Box<crate::ride::std_agent::api::ApiResponse>),
    Transport(Failure),
}

#[derive(Default)]
struct RpcPending {
    waiters: Mutex<std::collections::HashMap<String, tokio::sync::oneshot::Sender<RpcAnswer>>>,
    /// The refusal the host's transport last gave a write — a daemon's 401
    /// for a token it did not sign. Kept so every request fails with it while
    /// it stands; a response that arrives clears it.
    refused: Mutex<Option<Failure>>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl Session {
    pub(crate) fn new(base_url: impl Into<String>) -> Self {
        let rpc = Arc::new(RpcPending::default());
        let pending = rpc.clone();
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            use crate::protocol::wire::{AGENT_RPC_CHANNEL, RPC_CHANNEL};
            use crate::ride::std_agent::api::AgentRpcResponse;
            use crate::ride::std_provider::rpc::RpcResponse;
            let mut answers_ws = crate::network::read(RPC_CHANNEL);
            let mut answers_agent = crate::network::read(AGENT_RPC_CHANNEL);
            // The link coming back is what un-refuses this session: a refusal
            // that a working link mends — anything but the gate's own
            // 401/403 — retires the moment the dialer says one opened, and
            // the asks this session had given up on go out on the new link.
            let mut relinks = crate::network::read(crate::network::LINK_UP_CH);
            loop {
                enum Inbound {
                    Ws(String),
                    Agent(String),
                }
                let inbound = tokio::select! {
                    text = answers_ws.recv() => {
                        let Some(text) = text else { break };
                        Inbound::Ws(text)
                    }
                    text = answers_agent.recv() => {
                        let Some(text) = text else { break };
                        Inbound::Agent(text)
                    }
                    frame = relinks.recv() => {
                        let Some(_) = frame else { break };
                        let permanent = pending
                            .refused
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_ref()
                            .and_then(|failure| failure.status)
                            .is_some_and(|status| status == 401 || status == 403);
                        if !permanent {
                            *pending.refused.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        }
                        continue;
                    }
                };
                match inbound {
                    Inbound::Ws(text) => {
                        if let Ok(crate::protocol::wire::StreamError::Error { failure }) =
                            serde_json::from_str::<crate::protocol::wire::StreamError>(&text)
                        {
                            // A goodbye is the transport's, not the daemon's: what was
                            // asked of that link fails, but the door is not shut — the
                            // next ask goes out on the next link as if nothing had
                            // been refused.
                            let dropped = failure.code == crate::protocol::wire::LINK_GONE_FAILURE;
                            if !dropped {
                                *pending.refused.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(failure.clone());
                            }
                            let mut waiters =
                                pending.waiters.lock().unwrap_or_else(|e| e.into_inner());
                            for (_, tx) in waiters.drain() {
                                let _ = tx.send(RpcAnswer::Transport(failure.clone()));
                            }
                            continue;
                        }
                        if let Ok(resp) = serde_json::from_str::<RpcResponse>(&text) {
                            *pending.refused.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            if let Some(tx) = pending
                                .waiters
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&resp.id)
                            {
                                let _ = tx.send(RpcAnswer::Provider(Box::new(resp.outcome)));
                            }
                        }
                    }
                    Inbound::Agent(text) => {
                        if let Ok(resp) = serde_json::from_str::<AgentRpcResponse>(&text) {
                            *pending.refused.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            if let Some(tx) = pending
                                .waiters
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&resp.id)
                            {
                                let _ = tx.send(RpcAnswer::Agent(Box::new(resp.response)));
                            }
                        }
                    }
                }
            }
        }));
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            rpc,
        }
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    async fn ask(&self, channel: &str, id: String, frame: String) -> Result<RpcAnswer, ApiError> {
        // A refusal the transport already heard answers at once: the door is
        // shut, and asking again would only hear it shut again.
        if let Some(failure) = self
            .rpc
            .refused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Err(ApiError::from(failure));
        }
        let mut attempt = 0u32;
        let answered = loop {
            // The waiter goes in just before the ask: a goodbye for a link the
            // request never travelled on has to find nothing to cancel here,
            // or the next link's answer would land on a request already
            // declared dead.
            let (tx, rx) = tokio::sync::oneshot::channel();
            self.rpc
                .waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.clone(), tx);
            if crate::network::emit(channel, None, frame.clone()).await {
                let rx = std::pin::pin!(rx);
                let timer = std::pin::pin!(crate::network::sleep(RPC_TIMEOUT));
                break match futures::future::select(rx, timer).await {
                    futures::future::Either::Left((reply, _)) => Some(reply),
                    futures::future::Either::Right(_) => None,
                };
            }
            // The ask went nowhere. Take the waiter back before hearing
            // whether the door is shut for good, then let the link that is
            // here now carry the next ask.
            self.rpc
                .waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            // The transport carries a dialer's refusal to this session as an
            // error frame: once it lands, stop asking — the door is shut.
            if let Some(failure) = self
                .rpc
                .refused
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            {
                return Err(ApiError::from(failure));
            }
            attempt += 1;
            if attempt >= 100 {
                return Err(ApiError::Other("no daemon took the request".into()));
            }
            crate::network::sleep(Duration::from_millis(50)).await;
        };
        // The wait is over either way: a waiter left behind would answer a
        // response that comes after this caller gave up on it, and hold the
        // map entry for a request nobody is reading.
        self.rpc
            .waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        match answered {
            Some(Ok(answer)) => Ok(answer),
            Some(Err(_)) => Err(ApiError::Other("rpc response cancelled".into())),
            None => Err(ApiError::Other("rpc timed out".into())),
        }
    }

    pub(crate) async fn agent_call(
        &self,
        request: crate::ride::std_agent::api::ApiRequest,
    ) -> Result<crate::ride::std_agent::api::ApiReply, ApiError> {
        use crate::protocol::wire::AGENT_RPC_CHANNEL;
        use crate::ride::std_agent::api::{AgentRpcRequest, ApiResponse};
        let id = Uuid::new_v4().to_string();
        let frame = serde_json::to_string(&AgentRpcRequest {
            id: id.clone(),
            request,
        })?;
        match self.ask(AGENT_RPC_CHANNEL, id, frame).await? {
            RpcAnswer::Agent(resp) => match *resp {
                ApiResponse::Ok(reply) => Ok(reply),
                ApiResponse::Err(failure) => Err(ApiError::from(failure)),
            },
            RpcAnswer::Transport(failure) => Err(ApiError::from(failure)),
            RpcAnswer::Provider(_) => Err(ApiError::Other(
                "unexpected provider response on agent rpc".into(),
            )),
        }
    }

    pub(crate) async fn provider_call(
        &self,
        op: crate::ride::std_provider::rpc::RpcOp,
    ) -> Result<crate::ride::std_provider::rpc::RpcReply, ApiError> {
        use crate::protocol::wire::RPC_CHANNEL;
        use crate::ride::std_provider::rpc::{RpcOutcome, RpcRequest};
        let id = Uuid::new_v4().to_string();
        let frame = serde_json::to_string(&RpcRequest { id: id.clone(), op })?;
        match self.ask(RPC_CHANNEL, id, frame).await? {
            RpcAnswer::Provider(outcome) => match *outcome {
                RpcOutcome::Ok(reply) => Ok(reply),
                RpcOutcome::Err(failure) => Err(ApiError::from(failure)),
            },
            RpcAnswer::Transport(failure) => Err(ApiError::from(failure)),
            RpcAnswer::Agent(_) => Err(ApiError::Other(
                "unexpected agent response on provider rpc".into(),
            )),
        }
    }

    pub(crate) fn write_file(dest: &std::path::Path, bytes: &[u8]) -> Result<(), ApiError> {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|err| io_error(parent, err))?;
        }
        let temp = dest.with_extension(format!("tmp-{}", Uuid::new_v4()));
        std::fs::write(&temp, bytes).map_err(|err| io_error(&temp, err))?;
        std::fs::rename(&temp, dest).map_err(|err| io_error(dest, err))
    }

    pub(crate) fn live<T: DeserializeOwned + Send + 'static>(
        self: &Arc<Self>,
        channel: &'static str,
        subscribe: impl Fn() -> String + Send + Sync + 'static,
    ) -> LiveStream<T> {
        let opening = self.clone();
        self.retrying(move || {
            let opening = opening.clone();
            let subscribe = subscribe();
            Box::pin(async move { opening.socket::<T>(channel, subscribe).await })
        })
    }

    pub(crate) async fn socket<T: DeserializeOwned + Send + 'static>(
        &self,
        channel: &str,
        subscribe: String,
    ) -> Result<LiveStream<T>, ApiError> {
        // Open the reader before asking, so a frame the daemon answers at once
        // still finds it; a reader nothing was sent to is dropped with the
        // stream it belongs to.
        let mut inbound = crate::network::read(channel);
        if !crate::network::emit(channel, None, subscribe).await {
            return Err(ApiError::Other("no daemon took the subscription".into()));
        }
        let first = wait_first_frame::<T, _>(
            channel,
            &mut inbound,
            crate::network::sleep(FIRST_FRAME_TIMEOUT),
        )
        .await?;
        let stream = async_stream::stream! {
            yield Ok(first);
            while let Some(text) = inbound.recv().await {
                match serde_json::from_str::<T>(&text) {
                    Ok(val) => yield Ok(val),
                    Err(err) => {
                        // A goodbye the stream's own type cannot read is still
                        // a goodbye: a replaced daemon module ends every
                        // stream it served, and a listing's reader learns it
                        // here — the frame's shape is the listing's, but the
                        // refusal is the wire's. End so the retrying reopens
                        // on the successor; the aborted instance cannot end
                        // this reader itself.
                        if is_stream_gone(&text) {
                            break;
                        }
                        eprintln!("warning: a socket frame did not read: {err}");
                    }
                }
            }
        }
        .boxed();
        Ok(stream)
    }

    fn retrying<T: DeserializeOwned + Send + 'static>(
        self: &Arc<Self>,
        open: impl Fn() -> BoxFuture<'static, Result<LiveStream<T>, ApiError>> + Send + Sync + 'static,
    ) -> LiveStream<T> {
        async_stream::stream! {
            let mut attempt = 0u32;
            loop {
                match open().await {
                    Ok(mut events) => {
                        let opened = Instant::now();
                        let mut heard_any = false;
                        while let Some(event) = events.next().await {
                            match event {
                                Ok(item) => {
                                    heard_any = true;
                                    yield Ok(item);
                                }
                                Err(err) if !retryable(&err) => {
                                    yield Err(err);
                                    return;
                                }
                                Err(_) => break,
                            }
                        }
                        if heard_any || opened.elapsed() >= STEADY {
                            attempt = 0;
                        }
                    }
                    Err(err) => {
                        if !retryable(&err) {
                            yield Err(err);
                            return;
                        }
                        if attempt > 1 {
                            yield Err(err);
                        }
                    }
                }
                attempt = attempt.saturating_add(1);
                // The wait hears the link: the dialer announces a fresh one,
                // and the subscription this stream exists for goes out again
                // at once. The failure was the link's, and the link is back —
                // waiting out a backoff against a door that just opened is
                // what turned a one-second break into a long one.
                let link = crate::network::link_up();
                tokio::select! {
                    _ = crate::network::sleep(backoff(attempt)) => {}
                    _ = link.notified() => attempt = 0,
                }
            }
        }
        .boxed()
    }
}

fn io_error(path: &std::path::Path, err: std::io::Error) -> ApiError {
    ApiError::Other(format!("{}: {err}", path.display()))
}

fn backoff(attempt: u32) -> Duration {
    const BASE_MS: u64 = 250;
    const MAX_MS: u64 = 2_000;
    if attempt <= 1 {
        return Duration::ZERO;
    }
    let shift = attempt.saturating_sub(2).min(3);
    Duration::from_millis((BASE_MS << shift).min(MAX_MS))
}

fn retryable(err: &ApiError) -> bool {
    match err {
        ApiError::Other(_) => true,
        ApiError::Api { status, .. } => matches!(status, 408 | 425 | 429 | 500..=599),
        ApiError::Json(_) => false,
    }
}

fn is_stream_gone(text: &str) -> bool {
    matches!(
        serde_json::from_str::<crate::protocol::wire::StreamError>(text),
        Ok(crate::protocol::wire::StreamError::Error { failure }) if failure.code == "stream_gone"
    )
}

async fn wait_first_frame<T: DeserializeOwned, F: std::future::Future<Output = ()>>(
    channel: &str,
    inbound: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
    timeout: F,
) -> Result<T, ApiError> {
    let mut deadline = std::pin::pin!(timeout);
    loop {
        tokio::select! {
            biased;
            incoming = inbound.recv() => {
                let Some(text) = incoming else {
                    return Err(ApiError::Other(format!("stream `{channel}` closed")));
                };
                match serde_json::from_str::<T>(&text) {
                    Ok(val) => return Ok(val),
                    Err(err) => {
                        if is_stream_gone(&text) {
                            return Err(ApiError::Other(format!(
                                "stream `{channel}` closed before snapshot"
                            )));
                        }
                        eprintln!("warning: a socket frame did not read: {err}");
                    }
                }
            }
            () = &mut deadline => {
                return Err(ApiError::Other(format!("stream `{channel}` did not answer")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_first_frame_returns_snapshot_before_timeout() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(r#"["glm-5.4"]"#.to_string()).unwrap();
        let res = futures::executor::block_on(wait_first_frame::<Vec<String>, _>(
            "models",
            &mut rx,
            std::future::pending::<()>(),
        ));
        assert_eq!(res.unwrap(), vec!["glm-5.4".to_string()]);
    }

    #[test]
    fn wait_first_frame_errors_when_no_snapshot_arrives() {
        let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let res = futures::executor::block_on(wait_first_frame::<Vec<String>, _>(
            "models",
            &mut rx,
            std::future::ready(()),
        ));
        assert!(res.is_err());
    }

    #[test]
    fn wait_first_frame_errors_immediately_on_stream_gone() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let gone = serde_json::to_string(&crate::protocol::wire::StreamError::Error {
            failure: Failure::new("stream_gone", "module replaced"),
        })
        .unwrap();
        tx.send(gone).unwrap();
        let res = futures::executor::block_on(wait_first_frame::<Vec<String>, _>(
            "models",
            &mut rx,
            std::future::pending::<()>(),
        ));
        assert!(res.is_err());
    }
}
