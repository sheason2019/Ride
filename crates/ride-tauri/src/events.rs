//! Generic host event stream over a single `tauri::ipc::Channel<Response>`
//! forwarding bundle sync, connection status, installed bundles, and UI modules.

use ride_client::Client;
use ride_kernel::bundle::BundleView;
use serde_json::{Value, json};
use tauri::ipc::{Channel, Response};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, watch};

pub fn bundle_views_json(list: &Option<Vec<BundleView>>) -> Value {
    list.as_ref()
        .map(|bundles| {
            Value::Array(
                bundles
                    .iter()
                    .map(|view| serde_json::to_value(view).unwrap_or(Value::Null))
                    .collect(),
            )
        })
        .unwrap_or(Value::Null)
}

pub fn encode_frame(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec())
}

pub fn spawn_host_event_stream(
    client: Client,
    channel: Channel<Response>,
    mut stopped: watch::Receiver<bool>,
) -> Vec<tauri::async_runtime::JoinHandle<()>> {
    let (frame_tx, mut frame_rx) = mpsc::unbounded_channel::<Value>();
    let mut handles = Vec::new();

    handles.push(spawn_watch_forwarder(
        client.bundles_stream(),
        "bundles",
        frame_tx.clone(),
        stopped.clone(),
        bundle_views_json,
    ));
    handles.push(spawn_watch_forwarder(
        client.sync_state(),
        "bundle_sync",
        frame_tx.clone(),
        stopped.clone(),
        |state| serde_json::to_value(state).unwrap_or(Value::Null),
    ));
    handles.push(spawn_watch_forwarder(
        client.ui_modules(),
        "ui_modules",
        frame_tx.clone(),
        stopped.clone(),
        |modules| {
            let sanitized = crate::commands::bundles::sanitize_ui_modules(modules.clone());
            serde_json::to_value(sanitized).unwrap_or(Value::Null)
        },
    ));
    handles.push(spawn_watch_forwarder(
        client.connection_state(),
        "connection_state",
        frame_tx.clone(),
        stopped.clone(),
        |state| serde_json::to_value(state).unwrap_or(Value::Null),
    ));
    handles.push(spawn_modules_updated_forwarder(
        client.modules_updated(),
        frame_tx.clone(),
        stopped.clone(),
    ));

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
                    if channel.send(Response::new(encode_frame(&frame))).is_err() {
                        return;
                    }
                }
            }
        };
        let end_frame = json!({ "type": "stream_end", "reason": reason });
        let _ = channel.send(Response::new(encode_frame(&end_frame)));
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

fn spawn_modules_updated_forwarder(
    mut rx: tokio::sync::broadcast::Receiver<ride_client::BundleModulesUpdated>,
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
                            let ui_modules = crate::commands::bundles::sanitize_ui_modules(update.ui_modules);
                            let frame = json!({
                                "type": "bundle_modules_updated",
                                "data": {
                                    "generation": update.generation,
                                    "reason": update.reason,
                                    "changed_bundles": update.changed_bundles,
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

    #[test]
    fn encode_frame_serializes_raw_json_bytes_for_channel_response() {
        let bytes = encode_frame(&json!({ "type": "stream_end", "reason": "completed" }));
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["type"], "stream_end");
        assert_eq!(parsed["reason"], "completed");
    }
}
