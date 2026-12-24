//! Generic host event stream over a single `tauri::ipc::Channel<Value>`
//! forwarding module sync, connection status, installed modules, and live UI modules.

use std::sync::Arc;

use ride_kernel::module::ModuleView;
use ride_kernel::{KernelRuntime, ModulesUpdated, SharedStateStore, SyncedModule};
use serde_json::{Value, json};
use tauri::ipc::Channel;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, watch};

use crate::ext_host::{TauriWebRegistry, collect_tauri_ui_modules};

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
    registry: Arc<TauriWebRegistry>,
    shared_state: Arc<SharedStateStore>,
    channel: Channel<Value>,
    mut stopped: watch::Receiver<bool>,
) -> Vec<tauri::async_runtime::JoinHandle<()>> {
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
            peer.sync_state(),
            "module_sync",
            frame_tx.clone(),
            stopped.clone(),
            |state| serde_json::to_value(state).unwrap_or(Value::Null),
        ),
        spawn_ui_modules_forwarder(
            peer.modules(),
            Arc::clone(&registry),
            frame_tx.clone(),
            stopped.clone(),
        ),
        spawn_watch_forwarder(
            peer.connection_state(),
            "connection_state",
            frame_tx.clone(),
            stopped.clone(),
            |state| serde_json::to_value(state).unwrap_or(Value::Null),
        ),
        spawn_modules_updated_forwarder(
            peer.modules_updated(),
            registry,
            frame_tx.clone(),
            stopped.clone(),
        ),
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
                    if channel.send(frame).is_err() {
                        return;
                    }
                }
            }
        };
        let end_frame = json!({ "type": "stream_end", "reason": reason });
        let _ = channel.send(end_frame);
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
    mut mods_rx: watch::Receiver<Vec<SyncedModule>>,
    registry: Arc<TauriWebRegistry>,
    tx: mpsc::UnboundedSender<Value>,
    mut stopped: watch::Receiver<bool>,
) -> tauri::async_runtime::JoinHandle<()> {
    let mut reg_rx = registry.watch();
    tauri::async_runtime::spawn(async move {
        loop {
            if *stopped.borrow() {
                break;
            }
            let synced = mods_rx.borrow_and_update().clone();
            let _ = reg_rx.borrow_and_update();
            let dtos = collect_tauri_ui_modules(&registry, &synced);
            let payload = serde_json::to_value(&dtos).unwrap_or(Value::Null);
            if tx
                .send(json!({ "type": "ui_modules", "data": payload }))
                .is_err()
            {
                break;
            }
            tokio::select! {
                _ = stopped.changed() => break,
                res = mods_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
                res = reg_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
            }
        }
    })
}

fn spawn_modules_updated_forwarder(
    mut rx: tokio::sync::broadcast::Receiver<ModulesUpdated>,
    registry: Arc<TauriWebRegistry>,
    tx: mpsc::UnboundedSender<Value>,
    mut stopped: watch::Receiver<bool>,
) -> tauri::async_runtime::JoinHandle<()> {
    tauri::async_runtime::spawn(async move {
        loop {
            if *stopped.borrow() {
                break;
            }
            tokio::select! {
                _ = stopped.changed() => break,
                msg = rx.recv() => {
                    match msg {
                        Ok(update) => {
                            let ui_modules = collect_tauri_ui_modules(&registry, &update.modules);
                            let frame = json!({
                                "type": "modules_updated",
                                "data": {
                                    "generation": update.generation,
                                    "reason": update.reason,
                                    "changed_modules": update.changed_modules,
                                    "ui_modules": ui_modules,
                                    "warning": update.warning,
                                }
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
}
