use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ride_kernel::bundle::{CanonicalId, parse_interface_target};
use ride_kernel::{
    KernelRuntime, MODULE_RPC_CHANNEL, ModuleAddress, ModuleStreamSubscription, ScopedHttpRequest,
    ScopedStreamEvent, SyncedModule, authorize_module_call,
};
use serde::Serialize;
use serde_json::Value;
use tauri::State;
use tauri::ipc::{Channel, Response};
use tokio::sync::watch;

use crate::error::Failure;
use crate::events::encode_frame;

use super::HostState;

#[derive(Debug, Clone, Serialize)]
pub struct ExtHttpReplyDto {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Value,
}

fn encode_body(body: Option<Value>) -> Result<Vec<u8>, Failure> {
    match body {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(text)) => Ok(text.into_bytes()),
        Some(other) => serde_json::to_vec(&other).map_err(Failure::from),
    }
}

fn decode_body(raw: &[u8]) -> Value {
    if raw.is_empty() {
        Value::Null
    } else if let Ok(json_val) = serde_json::from_slice::<Value>(raw) {
        json_val
    } else {
        Value::String(String::from_utf8_lossy(raw).into_owned())
    }
}

fn validate_caller_address(raw: &str) -> Result<ModuleAddress, Failure> {
    let trimmed = raw.trim();
    if trimmed == "host"
        || trimmed == "shell"
        || trimmed.starts_with("host/")
        || trimmed.starts_with("shell/")
    {
        return Ok(ModuleAddress::new(trimmed));
    }
    let cid = CanonicalId::parse(trimmed).map_err(Failure::invalid)?;
    Ok(ModuleAddress::new(cid.as_str()))
}

fn validate_target_address(raw: &str) -> Result<ModuleAddress, Failure> {
    let trimmed = raw.trim();
    if parse_interface_target(trimmed).is_some() {
        return Ok(ModuleAddress::new(trimmed));
    }
    let cid = CanonicalId::parse(trimmed).map_err(Failure::invalid)?;
    Ok(ModuleAddress::new(cid.as_str()))
}

pub fn authorize_ui_call(
    modules: &[SyncedModule],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    kind: &str,
) -> Result<(), Failure> {
    let c = caller.as_str();
    if caller.is_host() || c == "shell" || c.starts_with("shell/") {
        return Err(Failure {
            code: "forbidden".into(),
            message: format!("reserved caller `{c}` cannot invoke scoped module IPC"),
            status: Some(403),
            detail: None,
        });
    }
    authorize_module_call(caller, target, kind, modules).map_err(Failure::from)
}

pub async fn dispatch_module_ext_http(
    client: &KernelRuntime,
    modules: &[SyncedModule],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    request: ScopedHttpRequest,
) -> Result<ExtHttpReplyDto, Failure> {
    authorize_ui_call(modules, caller, target, "ext_http")?;
    let reply = client.ext_http(caller, target, request).await?;
    let mut headers: HashMap<String, String> = reply.headers.into_iter().collect();
    if !reply.content_type.is_empty() {
        headers
            .entry("content-type".to_string())
            .or_insert(reply.content_type);
    }
    Ok(ExtHttpReplyDto {
        status: reply.status,
        headers,
        body: decode_body(&reply.body),
    })
}

pub async fn dispatch_module_rpc(
    client: &KernelRuntime,
    modules: &[SyncedModule],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    channel: Option<&str>,
    request: Value,
) -> Result<Value, Failure> {
    authorize_ui_call(modules, caller, target, "module_rpc")?;
    let target_channel = channel
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MODULE_RPC_CHANNEL);
    client
        .module_rpc(caller, target, target_channel, request)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn module_ext_http(
    state: State<'_, HostState>,
    caller: String,
    target: String,
    method: String,
    path: String,
    query: HashMap<String, String>,
    body: Option<Value>,
) -> Result<ExtHttpReplyDto, Failure> {
    let client = state.client()?;
    let caller = validate_caller_address(&caller)?;
    let target = validate_target_address(&target)?;
    let modules = client.current_modules();
    let request = ScopedHttpRequest {
        method,
        path,
        query: query.into_iter().collect(),
        headers: Vec::new(),
        body: encode_body(body)?,
    };
    dispatch_module_ext_http(&client, &modules, &caller, &target, request).await
}

#[tauri::command]
pub async fn module_rpc(
    state: State<'_, HostState>,
    caller: String,
    target: String,
    channel: Option<String>,
    request: Value,
) -> Result<Value, Failure> {
    let client = state.client()?;
    let caller = validate_caller_address(&caller)?;
    let target = validate_target_address(&target)?;
    let modules = client.current_modules();
    dispatch_module_rpc(
        &client,
        &modules,
        &caller,
        &target,
        channel.as_deref(),
        request,
    )
    .await
}

#[tauri::command]
pub async fn module_stream_subscribe(
    state: State<'_, HostState>,
    caller: String,
    target: String,
    channel: String,
    filter: Option<Value>,
    on_event: Channel<Response>,
) -> Result<String, Failure> {
    let client = state.client()?;
    let caller = validate_caller_address(&caller)?;
    let target = validate_target_address(&target)?;
    let clean_channel = channel.trim().to_string();
    if clean_channel.is_empty() {
        return Err(Failure::invalid("stream channel cannot be empty"));
    }
    let modules = client.current_modules();
    authorize_ui_call(&modules, &caller, &target, "module_stream")?;

    let initial_sub = client
        .subscribe_module_stream(&caller, &target, &clean_channel, filter.clone())
        .await?;
    let handle_id = initial_sub.subscription_id().to_string();
    let (stop_tx, stop_rx) = watch::channel(false);
    state.insert_module_stream(handle_id.clone(), stop_tx);
    let streams_map = state.module_streams_handle();

    let auth_caller = caller.clone();
    let auth_target = target.clone();
    spawn_resilient_module_stream(
        ResilientStreamTarget {
            client,
            caller,
            target,
            channel: clean_channel,
            filter,
            sub: initial_sub,
            stop_rx,
            streams_map,
            handle_id: handle_id.clone(),
        },
        move |modules| authorize_ui_call(modules, &auth_caller, &auth_target, "module_stream"),
        move |ev| {
            let frame = serde_json::to_value(&ev).unwrap_or(Value::Null);
            on_event.send(Response::new(encode_frame(&frame))).is_ok()
        },
    );

    Ok(handle_id)
}

struct ResilientStreamTarget {
    client: KernelRuntime,
    caller: ModuleAddress,
    target: ModuleAddress,
    channel: String,
    filter: Option<Value>,
    sub: ModuleStreamSubscription,
    stop_rx: watch::Receiver<bool>,
    streams_map: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    handle_id: String,
}

fn spawn_resilient_module_stream(
    params: ResilientStreamTarget,
    authorize: impl Fn(&[SyncedModule]) -> Result<(), Failure> + Send + 'static,
    send_frame: impl Fn(ScopedStreamEvent) -> bool + Send + 'static,
) -> tauri::async_runtime::JoinHandle<()> {
    let ResilientStreamTarget {
        client,
        caller,
        target,
        channel,
        filter,
        mut sub,
        mut stop_rx,
        streams_map,
        handle_id,
    } = params;
    tauri::async_runtime::spawn(async move {
        let mut modules_rx = client.modules();
        let mut conn_rx = client.connection_state();
        'outer: loop {
            let ended_by_stop = loop {
                if *stop_rx.borrow() {
                    break true;
                }
                tokio::select! {
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break true;
                        }
                    }
                    maybe_ev = sub.recv() => {
                        let Some(ev) = maybe_ev else {
                            break false;
                        };
                        if !send_frame(ev) {
                            break true;
                        }
                    }
                }
            };
            sub.unsubscribe().await;
            if ended_by_stop {
                break 'outer;
            }
            let mut attempt: u32 = 0;
            loop {
                if *stop_rx.borrow() {
                    break 'outer;
                }
                if let Err(err) = authorize(&client.current_modules())
                    && err.status == Some(403)
                {
                    break 'outer;
                }
                match client
                    .subscribe_module_stream(&caller, &target, &channel, filter.clone())
                    .await
                {
                    Ok(next_sub) => {
                        sub = next_sub;
                        break;
                    }
                    Err(_) => {
                        let delay_ms = (50u64 << attempt.min(4)).min(1_000);
                        attempt = attempt.saturating_add(1);
                        tokio::select! {
                            _ = stop_rx.changed() => {
                                if *stop_rx.borrow() {
                                    break 'outer;
                                }
                            }
                            _ = modules_rx.changed() => {}
                            _ = conn_rx.changed() => {}
                            _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                        }
                    }
                }
            }
        }
        streams_map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle_id);
    })
}

#[tauri::command]
pub async fn module_stream_unsubscribe(
    state: State<'_, HostState>,
    stream_id: String,
) -> Result<bool, Failure> {
    Ok(state.stop_module_stream(&stream_id))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn test_mod(id: &str, provides: &[&str], capabilities: &[&str]) -> SyncedModule {
        SyncedModule {
            id: id.to_string(),
            storage_key: ride_kernel::storage_key(id),
            version: "0.2.0".to_string(),
            provides: provides.iter().map(|s| (*s).to_string()).collect(),
            wasm_sha256: "0".repeat(64),
            assets_sha256: None,
            assets_dir: None,
            capabilities: capabilities.iter().map(|s| (*s).to_string()).collect(),
            sandbox_dir: PathBuf::new(),
        }
    }

    #[test]
    fn scoped_ipc_capability_checks_enforce_self_and_cross_module_rules() {
        let modules = vec![
            test_mod(
                "local/notes-ui",
                &[],
                &["ext_http:self", "rpc:self", "module_stream:self"],
            ),
            test_mod(
                "local/panel-ui",
                &[],
                &[
                    "ext_http:local/notes-api",
                    "rpc:local/notes-api",
                    "module_stream:interface:ghcr.io/ride/api/notes",
                ],
            ),
            test_mod("local/notes-api", &["ghcr.io/ride/api/notes@0.1.0"], &[]),
        ];
        let notes_ui = ModuleAddress::new("local/notes-ui");
        let suite_ui = ModuleAddress::new("local/panel-ui");
        let notes_api = ModuleAddress::new("local/notes-api");
        let notes_iface = ModuleAddress::new("interface:ghcr.io/ride/api/notes");

        assert!(authorize_ui_call(&modules, &notes_ui, &notes_ui, "ext_http").is_ok());
        assert!(authorize_ui_call(&modules, &notes_ui, &notes_ui, "module_rpc").is_ok());
        assert!(authorize_ui_call(&modules, &notes_ui, &notes_ui, "module_stream").is_ok());

        let denied = authorize_ui_call(&modules, &notes_ui, &notes_api, "ext_http").unwrap_err();
        assert_eq!(denied.status, Some(403));

        let denied_rpc =
            authorize_ui_call(&modules, &notes_ui, &suite_ui, "module_rpc").unwrap_err();
        assert_eq!(denied_rpc.status, Some(403));

        let denied_stream =
            authorize_ui_call(&modules, &notes_ui, &notes_api, "module_stream").unwrap_err();
        assert_eq!(denied_stream.status, Some(403));

        assert!(authorize_ui_call(&modules, &suite_ui, &notes_api, "ext_http").is_ok());
        assert!(authorize_ui_call(&modules, &suite_ui, &notes_api, "module_rpc").is_ok());
        assert!(authorize_ui_call(&modules, &suite_ui, &notes_iface, "module_stream").is_ok());
        assert_eq!(
            authorize_ui_call(&modules, &suite_ui, &notes_ui, "module_rpc")
                .unwrap_err()
                .status,
            Some(403)
        );

        let spoofed = ModuleAddress::host();
        assert_eq!(
            authorize_ui_call(&modules, &spoofed, &notes_ui, "ext_http")
                .unwrap_err()
                .status,
            Some(403)
        );
    }

    struct StreamProducer {
        id: String,
        tag: &'static str,
        ops: Arc<Mutex<Vec<(&'static str, String)>>>,
        start_delay: Duration,
    }

    impl ride_kernel::wasm::BusModule for StreamProducer {
        fn manifest(&self) -> ride_kernel::wasm::ModuleManifest {
            ride_kernel::wasm::ModuleManifest::new(&self.id)
        }

        fn subscriptions(&self) -> Vec<String> {
            vec![format!("{}#stream", self.id)]
        }

        fn start(
            &self,
            _bus: &ride_kernel::wasm::Bus,
        ) -> futures::future::BoxFuture<'_, Result<(), String>> {
            let delay = self.start_delay;
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                Ok(())
            })
        }

        fn deliver(
            &self,
            _bus: &ride_kernel::wasm::Bus,
            delivery: ride_kernel::wasm::Delivery,
        ) -> futures::future::BoxFuture<'_, Result<Vec<u8>, String>> {
            let tag = self.tag;
            let ops = Arc::clone(&self.ops);
            Box::pin(async move {
                if let Ok(val) = serde_json::from_slice::<Value>(&delivery.payload)
                    && let Some(op) = val.get("op").and_then(Value::as_str)
                {
                    ops.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((tag, op.to_string()));
                }
                Ok(serde_json::to_vec(&serde_json::json!({ "ok": true })).unwrap())
            })
        }
    }

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("ride-tauri-stream-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resilient_module_stream_resubscribes_after_target_swap_and_cleans_up_on_stop() {
        let home = TempDirGuard::new();
        let ops: Arc<Mutex<Vec<(&'static str, String)>>> = Arc::default();
        let server = KernelRuntime::start(
            ride_kernel::KernelConfig::center(&home.0)
                .with_bind("127.0.0.1:0".parse().unwrap())
                .with_initial_config(serde_json::json!({})),
        )
        .await
        .expect("center boots");
        server
            .orchestrator()
            .mount_and_start(Arc::new(StreamProducer {
                id: "local/resilient-stream".to_string(),
                tag: "v1",
                ops: Arc::clone(&ops),
                start_delay: Duration::ZERO,
            }))
            .await
            .expect("mount v1");

        let url = format!("http://127.0.0.1:{}", server.port().unwrap());
        let peer = KernelRuntime::start(
            ride_kernel::KernelConfig::peer(url).with_paths(ride_kernel::RidePaths::new(&home.0)),
        )
        .await
        .expect("peer boots");
        let mut linked = peer.bundle_channel().unwrap().linked_watch();
        while !*linked.borrow() {
            linked.changed().await.unwrap();
        }

        let caller = ModuleAddress::host();
        let target = ModuleAddress::new("local/resilient-stream");
        let channel = "local/resilient-stream#stream".to_string();
        let initial_sub = peer
            .subscribe_module_stream(&caller, &target, &channel, None)
            .await
            .expect("initial subscribe succeeds");
        let handle_id = initial_sub.subscription_id().to_string();

        let state = HostState::default();
        let (stop_tx, stop_rx) = watch::channel(false);
        state.insert_module_stream(handle_id.clone(), stop_tx);
        let streams_map = state.module_streams_handle();

        let task = spawn_resilient_module_stream(
            ResilientStreamTarget {
                client: peer.clone(),
                caller,
                target,
                channel,
                filter: None,
                sub: initial_sub,
                stop_rx,
                streams_map: Arc::clone(&streams_map),
                handle_id: handle_id.clone(),
            },
            |_| Ok(()),
            |_| true,
        );

        server
            .orchestrator()
            .swap_module(
                "local/resilient-stream",
                Arc::new(StreamProducer {
                    id: "local/resilient-stream".to_string(),
                    tag: "v2",
                    ops: Arc::clone(&ops),
                    start_delay: Duration::ZERO,
                }),
            )
            .await
            .expect("swap succeeds");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let has_v2_sub = ops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|(tag, op)| *tag == "v2" && op == "subscribe");
            if has_v2_sub {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected automatic resubscribe on v2 after swap; ops = {:?}",
                *ops.lock().unwrap_or_else(|e| e.into_inner())
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        assert!(state.stop_module_stream(&handle_id));
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("stream task exits after stop")
            .expect("task joins cleanly");
        assert!(
            !streams_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&handle_id)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resilient_module_stream_resubscribes_after_local_peer_module_swap() {
        let home = TempDirGuard::new();
        let ops: Arc<Mutex<Vec<(&'static str, String)>>> = Arc::default();
        let server = KernelRuntime::start(
            ride_kernel::KernelConfig::center(&home.0)
                .with_bind("127.0.0.1:0".parse().unwrap())
                .with_initial_config(serde_json::json!({})),
        )
        .await
        .expect("center boots");
        let url = format!("http://127.0.0.1:{}", server.port().unwrap());
        let peer = KernelRuntime::start(
            ride_kernel::KernelConfig::peer(url).with_paths(ride_kernel::RidePaths::new(&home.0)),
        )
        .await
        .expect("peer boots");

        peer.orchestrator()
            .mount_and_start(Arc::new(StreamProducer {
                id: "local/peer-stream".to_string(),
                tag: "v1",
                ops: Arc::clone(&ops),
                start_delay: Duration::ZERO,
            }))
            .await
            .expect("mount local peer v1");

        let caller = ModuleAddress::host();
        let target = ModuleAddress::new("local/peer-stream");
        let channel = "local/peer-stream#stream".to_string();
        let initial_sub = peer
            .subscribe_module_stream(&caller, &target, &channel, None)
            .await
            .expect("initial local subscribe succeeds");
        let handle_id = initial_sub.subscription_id().to_string();

        let state = HostState::default();
        let (stop_tx, stop_rx) = watch::channel(false);
        state.insert_module_stream(handle_id.clone(), stop_tx);
        let streams_map = state.module_streams_handle();

        let task = spawn_resilient_module_stream(
            ResilientStreamTarget {
                client: peer.clone(),
                caller,
                target,
                channel,
                filter: None,
                sub: initial_sub,
                stop_rx,
                streams_map: Arc::clone(&streams_map),
                handle_id: handle_id.clone(),
            },
            |_| Ok(()),
            |_| true,
        );

        peer.orchestrator()
            .swap_module(
                "local/peer-stream",
                Arc::new(StreamProducer {
                    id: "local/peer-stream".to_string(),
                    tag: "v2",
                    ops: Arc::clone(&ops),
                    start_delay: Duration::from_millis(40),
                }),
            )
            .await
            .expect("local peer swap succeeds");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let has_v2_sub = ops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|(tag, op)| *tag == "v2" && op == "subscribe");
            if has_v2_sub {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected automatic resubscribe on local peer v2 after swap; ops = {:?}",
                *ops.lock().unwrap_or_else(|e| e.into_inner())
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        assert!(state.stop_module_stream(&handle_id));
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("stream task exits after stop")
            .expect("task joins cleanly");
        assert!(
            !streams_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&handle_id)
        );
    }
}
