//! Generic host event stream over a single `tauri::ipc::Channel<Value>`
//! forwarding module sync, connection status, installed modules, and live UI modules.

use std::sync::Arc;

use ride_kernel::module::ModuleView;
use ride_kernel::{KernelRuntime, SharedStateStore, SyncReason};
use serde_json::{Value, json};
use tauri::ipc::Channel;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, watch};

use crate::ext_host::gather_tauri_ui_modules;

pub fn module_views_json(list: &Option<Vec<ModuleView>>) -> Value {
    list.as_ref()
        .map(|modules| {
            Value::Array(
                modules
                    .iter()
                    .map(|view| serde_json::to_value(view).unwrap_or(Value::Null))
                    .collect(),
            )
        })
        .unwrap_or(Value::Null)
}

pub fn spawn_host_event_stream(
    peer: KernelRuntime,
    shared_state: Arc<SharedStateStore>,
    channel: Channel<Value>,
    stopped: watch::Receiver<bool>,
) -> Vec<tauri::async_runtime::JoinHandle<()>> {
    spawn_host_event_stream_with_sink(
        peer,
        shared_state,
        move |frame| channel.send(frame).is_ok(),
        stopped,
    )
}

pub fn spawn_host_event_stream_with_sink<F>(
    peer: KernelRuntime,
    shared_state: Arc<SharedStateStore>,
    send_frame: F,
    mut stopped: watch::Receiver<bool>,
) -> Vec<tauri::async_runtime::JoinHandle<()>>
where
    F: Fn(Value) -> bool + Send + 'static,
{
    let (frame_tx, mut frame_rx) = mpsc::unbounded_channel::<Value>();
    let mut handles = vec![
        spawn_watch_forwarder(
            shared_state.watch(),
            "shared_state",
            frame_tx.clone(),
            stopped.clone(),
            |update| serde_json::to_value(update).unwrap_or(Value::Null),
        ),
        spawn_watch_forwarder(
            peer.module_channel().expect("peer").watch(),
            "modules",
            frame_tx.clone(),
            stopped.clone(),
            module_views_json,
        ),
        spawn_watch_forwarder(
            peer.permission_channel().expect("peer").watch_pending(),
            "pending_permissions",
            frame_tx.clone(),
            stopped.clone(),
            |pending| serde_json::to_value(pending).unwrap_or(Value::Null),
        ),
        spawn_permission_guide_forwarder(peer.clone(), frame_tx.clone(), stopped.clone()),
        spawn_watch_forwarder(
            peer.sync_state(),
            "module_sync",
            frame_tx.clone(),
            stopped.clone(),
            |state| serde_json::to_value(state).unwrap_or(Value::Null),
        ),
        spawn_ui_modules_forwarder(peer.clone(), frame_tx.clone(), stopped.clone()),
        spawn_watch_forwarder(
            peer.connection_state(),
            "connection_state",
            frame_tx.clone(),
            stopped.clone(),
            |state| serde_json::to_value(state).unwrap_or(Value::Null),
        ),
        spawn_modules_updated_forwarder(peer, frame_tx.clone(), stopped.clone()),
    ];

    drop(frame_tx);
    let writer = tauri::async_runtime::spawn(async move {
        let reason = loop {
            tokio::select! {
                _ = stopped.changed() => {
                    if *stopped.borrow() {
                        break "replaced";
                    }
                }
                maybe = frame_rx.recv() => {
                    let Some(frame) = maybe else {
                        break "completed";
                    };
                    if !send_frame(frame) {
                        return;
                    }
                }
            }
        };
        let end_frame = json!({ "type": "stream_end", "reason": reason });
        let _ = send_frame(end_frame);
    });
    handles.push(writer);
    handles
}

fn spawn_watch_forwarder<T, F>(
    mut rx: watch::Receiver<T>,
    name: &'static str,
    tx: mpsc::UnboundedSender<Value>,
    mut stopped: watch::Receiver<bool>,
    map: F,
) -> tauri::async_runtime::JoinHandle<()>
where
    T: Send + Sync + 'static,
    F: Fn(&T) -> Value + Send + 'static,
{
    tauri::async_runtime::spawn(async move {
        loop {
            if *stopped.borrow() {
                break;
            }
            let payload = {
                let current = rx.borrow_and_update();
                map(&current)
            };
            if tx.send(json!({ "type": name, "data": payload })).is_err() {
                break;
            }
            tokio::select! {
                _ = stopped.changed() => break,
                changed = rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
            }
        }
    })
}

fn spawn_ui_modules_forwarder(
    peer: KernelRuntime,
    tx: mpsc::UnboundedSender<Value>,
    stopped: watch::Receiver<bool>,
) -> tauri::async_runtime::JoinHandle<()> {
    let mods_rx = peer.modules();
    tauri::async_runtime::spawn(async move {
        if *stopped.borrow() {
            return;
        }
        let synced = mods_rx.borrow().clone();
        let dtos = gather_tauri_ui_modules(&peer, &synced).await;
        let payload = serde_json::to_value(&dtos).unwrap_or(Value::Null);
        let _ = tx.send(json!({ "type": "ui_modules", "data": payload }));
    })
}

fn spawn_permission_guide_forwarder(
    peer: KernelRuntime,
    tx: mpsc::UnboundedSender<Value>,
    mut stopped: watch::Receiver<bool>,
) -> tauri::async_runtime::JoinHandle<()> {
    let mut rx = peer.permission_channel().expect("peer").subscribe_guides();
    tauri::async_runtime::spawn(async move {
        loop {
            if *stopped.borrow() {
                break;
            }
            tokio::select! {
                _ = stopped.changed() => break,
                msg = rx.recv() => {
                    match msg {
                        Ok(notice) => {
                            let frame = json!({
                                "type": "permission_guide",
                                "data": notice,
                            });
                            if tx.send(frame).is_err() {
                                break;
                            }
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
            }
        }
    })
}

fn modules_updated_frame(
    generation: u64,
    reason: SyncReason,
    changed_modules: Vec<String>,
    ui_modules: Vec<crate::ext_host::TauriUiModuleDto>,
    warning: Option<String>,
) -> Value {
    json!({
        "type": "modules_updated",
        "data": {
            "generation": generation,
            "reason": reason,
            "changed_modules": changed_modules,
            "ui_modules": ui_modules,
            "warning": warning,
        }
    })
}

fn spawn_modules_updated_forwarder(
    peer: KernelRuntime,
    tx: mpsc::UnboundedSender<Value>,
    stopped: watch::Receiver<bool>,
) -> tauri::async_runtime::JoinHandle<()> {
    let rx = peer.modules_updated();
    let retained_warning = rx.is_empty().then(|| peer.last_sync_warning()).flatten();
    spawn_modules_updated_forwarder_from(peer, rx, retained_warning, tx, stopped)
}

fn spawn_modules_updated_forwarder_from(
    peer: KernelRuntime,
    mut rx: tokio::sync::broadcast::Receiver<ride_kernel::ModulesUpdated>,
    retained_warning: Option<String>,
    tx: mpsc::UnboundedSender<Value>,
    mut stopped: watch::Receiver<bool>,
) -> tauri::async_runtime::JoinHandle<()> {
    tauri::async_runtime::spawn(async move {
        if let Some(warning) = retained_warning {
            if *stopped.borrow() {
                return;
            }
            let synced = peer.current_modules();
            let ui_modules = gather_tauri_ui_modules(&peer, &synced).await;
            let frame = modules_updated_frame(
                peer.applied_generation(),
                SyncReason::InitialConnect,
                Vec::new(),
                ui_modules,
                Some(warning),
            );
            if tx.send(frame).is_err() {
                return;
            }
        }
        loop {
            if *stopped.borrow() {
                break;
            }
            tokio::select! {
                _ = stopped.changed() => break,
                msg = rx.recv() => {
                    match msg {
                        Ok(update) => {
                            let ui_modules = gather_tauri_ui_modules(&peer, &update.modules).await;
                            let frame = modules_updated_frame(
                                update.generation,
                                update.reason,
                                update.changed_modules,
                                ui_modules,
                                update.warning,
                            );
                            if tx.send(frame).is_err() {
                                break;
                            }
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tauri::ipc::InvokeResponseBody;

    #[test]
    fn json_channel_emits_structured_json_for_large_module_frames() {
        let seen = Arc::new(Mutex::new(Vec::<InvokeResponseBody>::new()));
        let seen_cb = Arc::clone(&seen);
        let channel: Channel<Value> = Channel::new(move |body| {
            seen_cb.lock().unwrap().push(body);
            Ok(())
        });
        let large_modules: Vec<Value> = (0..16)
            .map(|i| {
                json!({
                    "id": format!("ghcr.io/sheason2019/ride-std-mod-{i}"),
                    "version": "0.1.2-dev.4",
                    "description": "x".repeat(128),
                    "enabled": true,
                })
            })
            .collect();
        let frame = json!({ "type": "modules", "data": large_modules });
        channel.send(frame.clone()).unwrap();

        let captured = seen.lock().unwrap();
        assert_eq!(captured.len(), 1);
        match &captured[0] {
            InvokeResponseBody::Json(raw) => {
                assert!(raw.len() > 1024, "payload should exceed raw threshold");
                let parsed: Value = serde_json::from_str(raw).unwrap();
                assert_eq!(parsed, frame);
            }
            InvokeResponseBody::Raw(_) => {
                panic!("host event channel must send Json rather than Raw bytes")
            }
        }
    }

    #[tokio::test]
    async fn multiple_event_sinks_receive_frames_independently() {
        let (tx, rx) = watch::channel(0u32);
        let (stop1_tx, stop1_rx) = watch::channel(false);
        let (_stop2_tx, stop2_rx) = watch::channel(false);
        let (out1_tx, mut out1_rx) = mpsc::unbounded_channel::<Value>();
        let (out2_tx, mut out2_rx) = mpsc::unbounded_channel::<Value>();

        let h1 = spawn_watch_forwarder(rx.clone(), "tick", out1_tx, stop1_rx, |v| json!(v));
        let h2 = spawn_watch_forwarder(rx, "tick", out2_tx, stop2_rx, |v| json!(v));

        assert_eq!(
            out1_rx.recv().await.unwrap(),
            json!({ "type": "tick", "data": 0 })
        );
        assert_eq!(
            out2_rx.recv().await.unwrap(),
            json!({ "type": "tick", "data": 0 })
        );

        let _ = stop1_tx.send(true);
        let _ = h1.await;

        tx.send(1).unwrap();
        assert_eq!(
            out2_rx.recv().await.unwrap(),
            json!({ "type": "tick", "data": 1 })
        );
        assert!(out1_rx.try_recv().is_err());

        h2.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn modules_updated_forwarder_emits_retained_warning_once_for_late_subscriber() {
        let dir = std::env::temp_dir().join(format!(
            "ride-tauri-events-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let peer = KernelRuntime::start(
            ride_kernel::KernelConfig::peer("http://127.0.0.1:1")
                .with_paths(ride_kernel::RidePaths::new(dir.clone())),
        )
        .await
        .expect("start peer");
        let (stop_tx, stop_rx) = watch::channel(false);
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
        let rx = peer.modules_updated();
        let handle = spawn_modules_updated_forwarder_from(
            peer.clone(),
            rx,
            Some("module `local/demo` declares shell `tauri` `^0.2.0`".into()),
            out_tx,
            stop_rx,
        );

        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), out_rx.recv())
            .await
            .expect("retained frame arrives")
            .expect("frame present");
        assert_eq!(frame["type"], json!("modules_updated"));
        assert_eq!(frame["data"]["reason"], json!("initial_connect"));
        assert_eq!(
            frame["data"]["warning"],
            json!("module `local/demo` declares shell `tauri` `^0.2.0`")
        );
        assert!(out_rx.try_recv().is_err(), "retained warning emits once");

        let _ = stop_tx.send(true);
        let _ = handle.await;
        peer.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
