//! Unified MCP session supervisor for stdio child processes and Streamable HTTP
//! endpoints, serving both dynamic `tools/call` tools and the `inbox/*` dialect.

use crate::config::{McpServerConfig, McpTransport};
use crate::contract::{ContentBlock, ToolSpec};
use crate::http::{self, GetSseOutcome, HttpEndpoint, PostError};
use crate::protocol::{self, IncomingFrame, LineBuffer, RegisteredTool};
use crate::ride::kernel::process::{self, ProcessEvent, SpawnRequest};
use futures::channel::{mpsc, oneshot};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use wit_bindgen::rt::async_support::{JoinHandle, StreamReader, spawn_local};

const INIT_TIMEOUT: Duration = Duration::from_secs(30);
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const STABLE_UPTIME: Duration = Duration::from_secs(60);
const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const MAX_TOOL_PAGES: usize = 32;
const STDIO_TX_BUFFER: usize = 64;
const DEDUP_CAP: usize = 2048;

pub(crate) type InboundHandler =
    Arc<dyn Fn(String, Vec<String>, Option<String>, Value) + Send + Sync>;

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;
type Supervised = (String, JoinHandle<()>);

static NEXT_GEN: AtomicU64 = AtomicU64::new(1);
static RUNNING: LazyLock<Mutex<HashMap<String, Supervised>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static STATES: LazyLock<Mutex<HashMap<String, ServerState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static INBOUND_HANDLER: LazyLock<Mutex<Option<InboundHandler>>> =
    LazyLock::new(|| Mutex::new(None));

pub(crate) fn set_inbound_handler(handler: Option<InboundHandler>) {
    *INBOUND_HANDLER.lock().unwrap_or_else(|e| e.into_inner()) = handler;
}

struct ServerState {
    session_gen: u64,
    connected: bool,
    tools: Vec<RegisteredTool>,
    last_error: Option<String>,
    handle: Option<SessionHandle>,
}

struct CancelOnDrop(Option<JoinHandle<()>>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(mut handle) = self.0.take() {
            handle.cancel();
        }
    }
}

#[derive(Clone)]
enum SessionHandle {
    Stdio {
        tx: mpsc::Sender<String>,
        pending: PendingMap,
        next_id: Arc<AtomicU64>,
    },
    Http {
        endpoint: Arc<Mutex<HttpEndpoint>>,
        pending: PendingMap,
        next_id: Arc<AtomicU64>,
        cancel_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
        ctx: Arc<Mutex<Option<FrameContext>>>,
    },
}

#[derive(Clone)]
struct FrameContext {
    server_name: String,
    subscribers: Vec<String>,
    tips: Option<String>,
    session_gen: u64,
    dedup: Arc<Mutex<VecDeque<String>>>,
    handle: SessionHandle,
}

impl SessionHandle {
    fn new_stdio(tx: mpsc::Sender<String>) -> Self {
        Self::Stdio {
            tx,
            pending: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    fn new_http(
        endpoint: Arc<Mutex<HttpEndpoint>>,
        cancel_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    ) -> Self {
        Self::Http {
            endpoint,
            pending: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
            cancel_tx,
            ctx: Arc::new(Mutex::new(None)),
        }
    }

    fn bind_http_context(&self, frame_ctx: FrameContext) {
        if let Self::Http { ctx, .. } = self {
            *ctx.lock().unwrap_or_else(|e| e.into_inner()) = Some(frame_ctx);
        }
    }

    fn next_id(&self) -> u64 {
        match self {
            Self::Stdio { next_id, .. } | Self::Http { next_id, .. } => {
                next_id.fetch_add(1, Ordering::Relaxed)
            }
        }
    }

    fn pending_map(&self) -> &PendingMap {
        match self {
            Self::Stdio { pending, .. } | Self::Http { pending, .. } => pending,
        }
    }

    fn expire_http_session(&self) {
        if let Self::Http { cancel_tx, .. } = self
            && let Some(tx) = cancel_tx.lock().unwrap_or_else(|e| e.into_inner()).take()
        {
            let _ = tx.send(());
        }
    }

    fn http_endpoint_snapshot(&self) -> Option<HttpEndpoint> {
        match self {
            Self::Http { endpoint, .. } => {
                Some(endpoint.lock().unwrap_or_else(|e| e.into_inner()).clone())
            }
            Self::Stdio { .. } => None,
        }
    }

    fn clear_pending(&self, reason: &str) {
        let mut map = self.pending_map().lock().unwrap_or_else(|e| e.into_inner());
        for (_, tx) in map.drain() {
            let _ = tx.send(Err(reason.to_string()));
        }
    }

    async fn send_frame(&self, payload: Value) -> Result<(), String> {
        match self {
            Self::Stdio { tx, .. } => {
                let mut sender = tx.clone();
                sender
                    .send(payload.to_string())
                    .await
                    .map_err(|_| "MCP stdio stdin closed".to_string())
            }
            Self::Http { endpoint, ctx, .. } => {
                let snap = endpoint.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let frame_ctx = ctx.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let mut received = Vec::new();
                let res = http::post_message(&snap, &payload, false, |v| received.push(v)).await;
                if matches!(res, Err(PostError::SessionExpired)) {
                    self.expire_http_session();
                }
                if let Some(frame_ctx) = frame_ctx {
                    for value in received {
                        dispatch_value(&frame_ctx, value);
                    }
                }
                res.map(|_| ()).map_err(|err| err.to_string())
            }
        }
    }

    async fn call_request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.next_id();
        let req = protocol::jsonrpc_request(id, method, params);
        match self {
            Self::Stdio { tx, pending, .. } => {
                let (done_tx, done_rx) = oneshot::channel();
                pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id, done_tx);
                let mut sender = tx.clone();
                if sender.send(req.to_string()).await.is_err() {
                    pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    return Err(format!("MCP stdio closed before sending `{method}`"));
                }
                match wait_within(timeout, done_rx).await {
                    Some(Ok(result)) => result,
                    Some(Err(_)) => Err(format!("MCP stdio closed waiting for `{method}`")),
                    None => {
                        pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        Err(format!(
                            "MCP request `{method}` timed out after {}s",
                            timeout.as_secs()
                        ))
                    }
                }
            }
            Self::Http {
                endpoint,
                pending,
                ctx,
                ..
            } => {
                let (done_tx, done_rx) = oneshot::channel();
                pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id, done_tx);
                let snap = endpoint.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let frame_ctx = ctx.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let mut received = Vec::new();
                let post_res = wait_within(
                    timeout,
                    http::post_message(&snap, &req, false, |v| received.push(v)),
                )
                .await;
                if let Some(frame_ctx) = frame_ctx {
                    for value in received {
                        dispatch_value(&frame_ctx, value);
                    }
                }
                match post_res {
                    None => {
                        pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        return Err(format!(
                            "MCP HTTP request `{method}` timed out after {}s",
                            timeout.as_secs()
                        ));
                    }
                    Some(Err(PostError::SessionExpired)) => {
                        pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        self.expire_http_session();
                        return Err(
                            "MCP HTTP session expired (404); reconnecting server".to_string()
                        );
                    }
                    Some(Err(err)) => {
                        pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        return Err(err.to_string());
                    }
                    Some(Ok(_)) => {}
                }
                match wait_within(Duration::from_secs(5), done_rx).await {
                    Some(Ok(result)) => result,
                    Some(Err(_)) => Err(format!("MCP HTTP stream closed waiting for `{method}`")),
                    None => {
                        pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        Err(format!(
                            "MCP HTTP server returned no response for `{method}`"
                        ))
                    }
                }
            }
        }
    }
}

async fn sleep(dur: Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos > 0 {
        crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
    }
}

async fn wait_within<F: Future>(dur: Duration, fut: F) -> Option<F::Output> {
    match futures::future::select(std::pin::pin!(fut), std::pin::pin!(sleep(dur))).await {
        futures::future::Either::Left((value, _)) => Some(value),
        futures::future::Either::Right(_) => None,
    }
}

fn backoff_delay(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(6);
    BACKOFF_BASE.saturating_mul(1u32 << shift).min(BACKOFF_MAX)
}

fn update_error(name: &str, session_gen: u64, err: String) {
    let mut states = STATES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state) = states.get_mut(name) {
        if state.session_gen != session_gen {
            return;
        }
        state.connected = false;
        state.tools.clear();
        state.handle = None;
        state.last_error = Some(err);
    } else {
        states.insert(
            name.to_string(),
            ServerState {
                session_gen,
                connected: false,
                tools: Vec::new(),
                last_error: Some(err),
                handle: None,
            },
        );
    }
}

fn set_connected(name: &str, session_gen: u64, handle: SessionHandle, tools: Vec<RegisteredTool>) {
    STATES.lock().unwrap_or_else(|e| e.into_inner()).insert(
        name.to_string(),
        ServerState {
            session_gen,
            connected: true,
            tools,
            last_error: None,
            handle: Some(handle),
        },
    );
}

fn remove_server_state(name: &str) {
    let removed = STATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(name);
    if let Some(state) = removed
        && let Some(handle) = state.handle
    {
        handle.clear_pending("MCP server stopped");
        if let Some(endpoint) = handle.http_endpoint_snapshot()
            && endpoint.session_id.is_some()
        {
            spawn_local(async move {
                http::delete_session(&endpoint).await;
            });
        }
    }
}

pub(crate) fn reconcile(servers: BTreeMap<String, McpServerConfig>) {
    let desired: HashMap<String, String> = servers
        .iter()
        .filter(|(_, cfg)| cfg.enabled)
        .map(|(name, cfg)| {
            (
                name.clone(),
                serde_json::to_string(&(name, cfg)).unwrap_or_default(),
            )
        })
        .collect();
    let stale: Vec<String> = RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(id, (fp, _))| desired.get(*id).is_none_or(|want| want != fp))
        .map(|(id, _)| id.clone())
        .collect();
    for id in stale {
        if let Some((_, mut guard)) = RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
        {
            guard.cancel();
        }
        remove_server_state(&id);
    }
    for (name, fp) in desired {
        if RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&name)
        {
            continue;
        }
        let Some(cfg) = servers.get(&name).cloned() else {
            continue;
        };
        let session_gen = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
        let guard = spawn_local(supervise(name.clone(), cfg, session_gen));
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name, (fp, guard));
    }
}

pub(crate) fn stop_all() {
    let names: Vec<String> = RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(name, (_, mut guard))| {
            guard.cancel();
            name
        })
        .collect();
    for name in names {
        remove_server_state(&name);
    }
    STATES.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

async fn supervise(name: String, cfg: McpServerConfig, session_gen: u64) {
    let mut attempt = 0u32;
    loop {
        let began = Instant::now();
        let res = match &cfg.transport {
            McpTransport::Stdio { command, args, env } => {
                if !crate::query_permission(crate::HOST_EXEC_PERMISSION, "check", false)
                    .await
                    .unwrap_or(false)
                {
                    Err("waiting for `kernel/host/exec` permission".into())
                } else {
                    run_stdio_session(&name, &cfg, session_gen, command, args, env).await
                }
            }
            McpTransport::Http { url, headers } => {
                run_http_session(&name, &cfg, session_gen, url, headers).await
            }
        };
        if let Err(err) = res {
            eprintln!("mcp `{name}`: {err}");
            update_error(&name, session_gen, err);
            attempt = attempt.saturating_add(1);
        } else {
            attempt = if began.elapsed() >= STABLE_UPTIME {
                0
            } else {
                attempt.saturating_add(1)
            };
        }
        sleep(backoff_delay(attempt)).await;
    }
}

fn dispatch_value(ctx: &FrameContext, value: Value) {
    for frame in protocol::classify_jsonrpc(value) {
        match frame {
            IncomingFrame::Response { id, result } => {
                if let Some(tx) = ctx
                    .handle
                    .pending_map()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id)
                {
                    let _ = tx.send(result);
                }
            }
            IncomingFrame::ServerRequest { id, method, params } => {
                let ctx = ctx.clone();
                spawn_local(async move {
                    handle_server_request(&ctx, id, &method, params).await;
                });
            }
            IncomingFrame::Notification { method, params } => {
                handle_notification(ctx, &method, params);
            }
        }
    }
}

async fn handle_server_request(ctx: &FrameContext, id: Value, method: &str, params: Value) {
    match method {
        "ping" => {
            let _ = ctx
                .handle
                .send_frame(protocol::jsonrpc_result(id, json!({})))
                .await;
        }
        "inbox/submit" | "notifications/inbox/submit" => {
            let _ = ctx
                .handle
                .send_frame(protocol::jsonrpc_result(id, json!({ "accepted": true })))
                .await;
            enqueue_inbox(ctx, params);
        }
        _ => {
            let _ = ctx
                .handle
                .send_frame(protocol::jsonrpc_error(
                    id,
                    -32601,
                    &format!("method `{method}` not supported"),
                ))
                .await;
        }
    }
}

fn handle_notification(ctx: &FrameContext, method: &str, params: Value) {
    match method {
        "inbox/submit" | "notifications/inbox/submit" => enqueue_inbox(ctx, params),
        "notifications/tools/list_changed" => {
            let ctx = ctx.clone();
            spawn_local(async move {
                match fetch_all_tools(&ctx.server_name, &ctx.handle).await {
                    Ok(tools) => {
                        let mut states = STATES.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(state) = states.get_mut(&ctx.server_name)
                            && state.session_gen == ctx.session_gen
                        {
                            state.tools = tools;
                        }
                    }
                    Err(err) => {
                        eprintln!("mcp `{}`: tools refresh failed: {err}", ctx.server_name);
                    }
                }
            });
        }
        _ => {}
    }
}

fn record_dedup(dedup: &mut VecDeque<String>, params: &Value) -> bool {
    let Some(key) = params.get("dedup").and_then(Value::as_str) else {
        return true;
    };
    if dedup.iter().any(|seen| seen == key) {
        return false;
    }
    dedup.push_back(key.to_string());
    if dedup.len() > DEDUP_CAP {
        dedup.pop_front();
    }
    true
}

fn enqueue_inbox(ctx: &FrameContext, params: Value) {
    let accepted = {
        let mut dedup = ctx.dedup.lock().unwrap_or_else(|e| e.into_inner());
        record_dedup(&mut dedup, &params)
    };
    if !accepted {
        return;
    }
    let handler = INBOUND_HANDLER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(handler) = handler {
        handler(
            ctx.server_name.clone(),
            ctx.subscribers.clone(),
            ctx.tips.clone(),
            params,
        );
    }
}

async fn fetch_all_tools(
    server: &str,
    handle: &SessionHandle,
) -> Result<Vec<RegisteredTool>, String> {
    let mut used = HashSet::new();
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_TOOL_PAGES {
        let params = match &cursor {
            Some(c) => json!({ "cursor": c }),
            None => json!({}),
        };
        let result = handle
            .call_request("tools/list", params, INIT_TIMEOUT)
            .await?;
        let (page, next) = protocol::parse_tools_page(server, &result, &mut used)?;
        all.extend(page);
        match next {
            Some(next_cursor) => cursor = Some(next_cursor),
            None => break,
        }
    }
    Ok(all)
}

async fn run_stdio_session(
    name: &str,
    cfg: &McpServerConfig,
    session_gen: u64,
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
) -> Result<(), String> {
    let (mut writer, reader) = crate::wit_stream::new::<String>();
    let (tx, mut rx) = mpsc::channel::<String>(STDIO_TX_BUFFER);
    let _writer_guard = CancelOnDrop(Some(spawn_local(async move {
        while let Some(line) = rx.next().await {
            if writer.write_one(line).await.is_some() {
                break;
            }
        }
    })));
    let events = process::spawn(
        SpawnRequest {
            command: command.to_string(),
            args: args.to_vec(),
            env: env.clone(),
            cwd: None,
        },
        Some(reader),
    )
    .await
    .map_err(|err| match err {
        process::SpawnError::Forbidden(m) | process::SpawnError::Failed(m) => m,
    })?;

    let handle = SessionHandle::new_stdio(tx);
    let frame_ctx = FrameContext {
        server_name: name.to_string(),
        subscribers: cfg.subscribers.clone(),
        tips: cfg.tips.clone(),
        session_gen,
        dedup: Arc::new(Mutex::new(VecDeque::new())),
        handle: handle.clone(),
    };
    let (done_tx, done_rx) = oneshot::channel::<()>();
    let reader_name = name.to_string();
    let _reader_guard = CancelOnDrop(Some(spawn_local(async move {
        read_stdio_loop(reader_name, events, frame_ctx).await;
        let _ = done_tx.send(());
    })));

    let init_res = handle
        .call_request(
            "initialize",
            protocol::initialize_request(0)["params"].clone(),
            INIT_TIMEOUT,
        )
        .await;
    let init_val = match init_res {
        Ok(val) => val,
        Err(err) => {
            handle.clear_pending(&err);
            return Err(err);
        }
    };
    let init = protocol::parse_initialize_result(&init_val)?;
    let _ = handle
        .send_frame(protocol::initialized_notification())
        .await;
    let tools = if init.has_tools {
        fetch_all_tools(name, &handle).await?
    } else {
        Vec::new()
    };
    set_connected(name, session_gen, handle.clone(), tools);
    let _ = done_rx.await;
    handle.clear_pending("MCP stdio process exited");
    Ok(())
}

async fn read_stdio_loop(name: String, mut events: StreamReader<ProcessEvent>, ctx: FrameContext) {
    let mut buf = LineBuffer::default();
    loop {
        while let Some(line) = buf.next() {
            match serde_json::from_str::<Value>(&line) {
                Ok(value) => dispatch_value(&ctx, value),
                Err(_) => eprintln!("mcp `{name}`: unreadable line: {line}"),
            }
        }
        match events.next().await {
            Some(ProcessEvent::Stdout(chunk)) => buf.push(&chunk),
            Some(ProcessEvent::Stderr(line)) => eprintln!("mcp `{name}`: {line}"),
            _ => {
                if let Some(last) = buf.finish()
                    && let Ok(value) = serde_json::from_str::<Value>(&last)
                {
                    dispatch_value(&ctx, value);
                }
                eprintln!("mcp `{name}`: process closed");
                return;
            }
        }
    }
}

async fn run_http_session(
    name: &str,
    cfg: &McpServerConfig,
    session_gen: u64,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<(), String> {
    let endpoint = Arc::new(Mutex::new(HttpEndpoint::new(
        url.to_string(),
        headers.clone(),
    )));
    let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
    let cancel_slot = Arc::new(Mutex::new(Some(cancel_tx)));
    let handle = SessionHandle::new_http(endpoint.clone(), cancel_slot);
    let frame_ctx = FrameContext {
        server_name: name.to_string(),
        subscribers: cfg.subscribers.clone(),
        tips: cfg.tips.clone(),
        session_gen,
        dedup: Arc::new(Mutex::new(VecDeque::new())),
        handle: handle.clone(),
    };
    handle.bind_http_context(frame_ctx.clone());

    let init_snap = endpoint.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let init_id = handle.next_id();
    let init_req = protocol::initialize_request(init_id);
    let mut init_frames = Vec::new();
    let session_id = wait_within(
        INIT_TIMEOUT,
        http::post_message(&init_snap, &init_req, true, |v| init_frames.push(v)),
    )
    .await
    .ok_or_else(|| {
        format!(
            "MCP HTTP initialize timed out after {}s",
            INIT_TIMEOUT.as_secs()
        )
    })?
    .map_err(|err| err.to_string())?;

    let mut init_result = None;
    for value in init_frames {
        for frame in protocol::classify_jsonrpc(value) {
            if let IncomingFrame::Response { id, result } = frame
                && id == init_id
            {
                init_result = Some(result);
            }
        }
    }
    let init_val = init_result.ok_or("MCP HTTP initialize returned no JSON-RPC response")??;
    let init = protocol::parse_initialize_result(&init_val)?;
    {
        let mut ep = endpoint.lock().unwrap_or_else(|e| e.into_inner());
        ep.session_id = session_id;
        ep.protocol_version = Some(init.protocol_version);
    }

    let _ = handle
        .send_frame(protocol::initialized_notification())
        .await;
    let tools = if init.has_tools {
        fetch_all_tools(name, &handle).await?
    } else {
        Vec::new()
    };
    set_connected(name, session_gen, handle.clone(), tools);

    let sse_ep = endpoint.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let sse_ctx = frame_ctx.clone();
    let sse_fut = http::open_get_sse(&sse_ep, move |v| dispatch_value(&sse_ctx, v));
    match futures::future::select(std::pin::pin!(sse_fut), std::pin::pin!(cancel_rx)).await {
        futures::future::Either::Left((Ok(GetSseOutcome::Unsupported), cancel_rem)) => {
            let _ = cancel_rem.await;
        }
        futures::future::Either::Left((Ok(GetSseOutcome::Closed), _))
        | futures::future::Either::Right(_) => {}
        futures::future::Either::Left((Err(err), _)) => {
            handle.clear_pending(&err);
            return Err(err);
        }
    }
    handle.clear_pending("MCP HTTP session closed");
    Ok(())
}

pub(crate) fn discovered_tools() -> Vec<ToolSpec> {
    let states = STATES.lock().unwrap_or_else(|e| e.into_inner());
    let mut names: Vec<&String> = states.keys().collect();
    names.sort();
    let mut seen = HashSet::new();
    let mut specs = Vec::new();
    for server in names {
        let Some(state) = states.get(server) else {
            continue;
        };
        if !state.connected {
            continue;
        }
        for tool in &state.tools {
            if seen.insert(tool.spec.name.clone()) {
                specs.push(tool.spec.clone());
            }
        }
    }
    specs
}

pub(crate) async fn call_discovered_tool(
    tool_name: &str,
    arguments_json: &str,
) -> Result<(Vec<ContentBlock>, bool), String> {
    let args = protocol::parse_tool_arguments(arguments_json)?;
    let (server, raw_name, handle) = {
        let states = STATES.lock().unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<&String> = states.keys().collect();
        names.sort();
        let mut seen = HashSet::new();
        let mut found = None;
        for name in names {
            let Some(state) = states.get(name) else {
                continue;
            };
            if !state.connected {
                continue;
            }
            for tool in &state.tools {
                if !seen.insert(tool.spec.name.clone()) {
                    continue;
                }
                if tool.spec.name == tool_name {
                    found = state
                        .handle
                        .clone()
                        .map(|h| (name.clone(), tool.raw_name.clone(), h));
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        found.ok_or_else(|| format!("unknown MCP tool `{tool_name}`"))?
    };
    let params = json!({
        "name": raw_name,
        "arguments": args,
    });
    let result = handle
        .call_request("tools/call", params, CALL_TIMEOUT)
        .await
        .map_err(|err| format!("MCP server `{server}` tool `{raw_name}`: {err}"))?;
    Ok(protocol::convert_call_tool_result(&result))
}

pub(crate) async fn send_notification(server: &str, payload: Value) -> Result<(), String> {
    let handle = STATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(server)
        .and_then(|s| s.connected.then(|| s.handle.clone()).flatten())
        .ok_or_else(|| format!("MCP server `{server}` is not connected"))?;
    handle.send_frame(payload).await
}

pub(crate) fn server_statuses(configured: &BTreeMap<String, McpServerConfig>) -> Vec<Value> {
    let states = STATES.lock().unwrap_or_else(|e| e.into_inner());
    configured
        .iter()
        .map(|(name, cfg)| {
            let state = states.get(name);
            let connected = state.is_some_and(|s| s.connected);
            let tool_names: Vec<&str> = state
                .map(|s| s.tools.iter().map(|t| t.spec.name.as_str()).collect())
                .unwrap_or_default();
            let mut entry = json!({
                "name": name,
                "enabled": cfg.enabled,
                "type": cfg.transport.kind(),
                "connected": connected,
                "tool_count": tool_names.len(),
                "tools": tool_names,
                "subscribers": cfg.subscribers,
                "tips": cfg.tips,
                "last_error": state.and_then(|s| s.last_error.as_deref()),
            });
            match &cfg.transport {
                McpTransport::Stdio { command, args, env } => {
                    entry["command"] = json!(command);
                    entry["args"] = json!(args);
                    entry["env_keys"] = json!(env.keys().collect::<Vec<_>>());
                }
                McpTransport::Http { url, headers } => {
                    entry["url"] = json!(url);
                    entry["header_keys"] = json!(headers.keys().collect::<Vec<_>>());
                }
            }
            entry
        })
        .collect()
}
