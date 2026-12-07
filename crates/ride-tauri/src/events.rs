//! High-throughput host event stream over a single `tauri::ipc::Channel<Response>`
//! with a 20ms (16–32ms) micro-batching window that coalesces streaming token
//! deltas and preserves explicit lifecycle (`stream_end` / `error`) frames.

use std::collections::BTreeSet;
use std::time::Duration;

use ride_client::view::{AgentView, MessageDraft, ModelView, SlashCommand};
use ride_client::{Client, ConversationMove, ConversationSnapshot};
use ride_kernel::bundle::BundleView;
use serde_json::{Value, json};
use tauri::ipc::{Channel, Response};
use tokio::sync::{mpsc, watch};

use crate::error::Failure;

/// Micro-batching window in the 16–32ms band (~50fps frame pacing).
pub const MICRO_BATCH_WINDOW: Duration = Duration::from_millis(20);

/// Folds multiple `ConversationMove` notifications arriving within one
/// micro-batch window into the minimal lossless move for the WebView.
#[derive(Debug, Default)]
pub struct MoveBatcher {
    pending: Option<ConversationMove>,
}

impl MoveBatcher {
    pub fn push(&mut self, incoming: ConversationMove) {
        self.pending = Some(match (self.pending.take(), incoming) {
            (None, next) => next,
            (Some(ConversationMove::Whole), _) | (_, ConversationMove::Whole) => {
                ConversationMove::Whole
            }
            (Some(ConversationMove::Rows(prev)), ConversationMove::Rows(next)) => {
                let mut merged: BTreeSet<u64> = prev.changed.into_iter().collect();
                merged.extend(next.changed);
                ConversationMove::Rows(ride_client::bindings::RowsMove {
                    listing: next.listing.or(prev.listing),
                    changed: merged.into_iter().collect(),
                })
            }
            (Some(ConversationMove::Rows(prev)), ConversationMove::Live) => {
                ConversationMove::Rows(prev)
            }
            (Some(ConversationMove::Live), next) => next,
        });
    }

    pub fn take(&mut self) -> Option<ConversationMove> {
        self.pending.take()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_none()
    }
}

pub fn live_state_json(snapshot: Option<&ConversationSnapshot>) -> Value {
    match snapshot {
        Some(snapshot) => json!({
            "inbox": inbox_json(&snapshot.inbox),
            "busy": snapshot.is_busy,
            "state_label": snapshot.state_label,
            "started": snapshot.row_count > 0,
            "row_count": snapshot.row_count,
        }),
        None => json!({
            "inbox": [],
            "busy": false,
            "state_label": Value::Null,
            "started": false,
            "row_count": 0,
        }),
    }
}

pub fn inbox_json(inbox: &[MessageDraft]) -> Value {
    Value::Array(
        inbox
            .iter()
            .map(|draft| json!({ "text": draft.draft_text(), "media": draft.media.clone() }))
            .collect(),
    )
}

pub fn agent_json(agent: &AgentView) -> Value {
    json!({
        "id": agent.id,
        "name": agent.name,
        "model": agent.model,
        "effort": agent.effort,
        "description": agent.description,
        "avatar": agent.avatar,
        "parent_id": agent.parent_id,
        "state": agent.state,
        "seen_at": agent.seen_at,
        "usage": agent.usage,
        "busy": agent.is_busy(),
        "interrupted": agent.interrupted(),
        "failed": agent.failed(),
        "state_label": agent.state_label(),
        "time_label": agent.time_label(),
        "status_label": agent.status_label(),
        "usage_parts": agent.usage_parts(),
        "context_label": agent.context_label(),
    })
}

pub fn model_json(model: &ModelView) -> Value {
    json!({
        "name": model.name,
        "provider": model.provider,
        "id": model.id,
        "default": model.default_model,
        "context_length": model.context_length,
        "max_output_tokens": model.max_output_tokens,
        "input": model.input_modalities,
        "effort": model.efforts,
    })
}

pub fn command_json(command: &SlashCommand) -> Value {
    json!({
        "name": command.name,
        "usage": command.usage,
        "description": command.description,
        "scope": command.scope,
        "action": command.action,
    })
}

pub fn move_json(moved: &ConversationMove) -> Value {
    match moved {
        ConversationMove::Whole => json!({ "kind": "whole" }),
        ConversationMove::Rows(rows) => json!({
            "kind": "moved",
            "data": { "listing": rows.listing, "changed": rows.changed },
        }),
        ConversationMove::Live => json!({ "kind": "live" }),
    }
}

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
        client.agent_list(),
        "agents",
        frame_tx.clone(),
        stopped.clone(),
        |list| {
            list.as_ref()
                .map(|agents| Value::Array(agents.iter().map(agent_json).collect()))
                .unwrap_or(Value::Null)
        },
    ));
    handles.push(spawn_watch_forwarder(
        client.models(),
        "models",
        frame_tx.clone(),
        stopped.clone(),
        |list| {
            list.as_ref()
                .map(|models| Value::Array(models.iter().map(model_json).collect()))
                .unwrap_or(Value::Null)
        },
    ));
    handles.push(spawn_watch_forwarder(
        client.commands(),
        "commands",
        frame_tx.clone(),
        stopped.clone(),
        |list| Value::Array(list.iter().map(command_json).collect()),
    ));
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
        client.engine_ready_stream(),
        "engine_ready",
        frame_tx.clone(),
        stopped.clone(),
        |ready| Value::Bool(*ready),
    ));
    handles.push(spawn_error_forwarder(
        client.errors(),
        frame_tx.clone(),
        stopped.clone(),
    ));

    if let Some(moves) = client.take_moves() {
        handles.push(spawn_move_batcher(
            moves,
            client.conversation(),
            frame_tx.clone(),
            stopped.clone(),
        ));
    }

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

fn spawn_error_forwarder(
    mut rx: watch::Receiver<Option<ride_client::ClientError>>,
    tx: mpsc::UnboundedSender<Value>,
    mut stopped: watch::Receiver<bool>,
) -> tauri::async_runtime::JoinHandle<()> {
    tauri::async_runtime::spawn(async move {
        loop {
            if *stopped.borrow() {
                break;
            }
            let failure = {
                let held = rx.borrow_and_update();
                held.clone().map(Failure::from)
            };
            if let Some(err) = failure
                && tx.send(json!({ "type": "error", "error": err })).is_err()
            {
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

fn spawn_move_batcher(
    mut moves: mpsc::UnboundedReceiver<ConversationMove>,
    conversation: watch::Receiver<Option<ConversationSnapshot>>,
    tx: mpsc::UnboundedSender<Value>,
    mut stopped: watch::Receiver<bool>,
) -> tauri::async_runtime::JoinHandle<()> {
    tauri::async_runtime::spawn(async move {
        let mut batcher = MoveBatcher::default();
        let mut flush_timer = Box::pin(tokio::time::sleep(MICRO_BATCH_WINDOW));
        let mut timer_active = false;

        loop {
            tokio::select! {
                _ = stopped.changed() => {
                    if *stopped.borrow() {
                        flush_batch(&mut batcher, &conversation, &tx);
                        break;
                    }
                }
                maybe_move = moves.recv() => {
                    let Some(moved) = maybe_move else {
                        flush_batch(&mut batcher, &conversation, &tx);
                        break;
                    };
                    let was_empty = batcher.is_empty();
                    batcher.push(moved);
                    if was_empty {
                        flush_timer.as_mut().reset(tokio::time::Instant::now() + MICRO_BATCH_WINDOW);
                        timer_active = true;
                    }
                }
                _ = &mut flush_timer, if timer_active => {
                    timer_active = false;
                    if !flush_batch(&mut batcher, &conversation, &tx) {
                        break;
                    }
                }
            }
        }
    })
}

fn flush_batch(
    batcher: &mut MoveBatcher,
    conversation: &watch::Receiver<Option<ConversationSnapshot>>,
    tx: &mpsc::UnboundedSender<Value>,
) -> bool {
    let Some(moved) = batcher.take() else {
        return true;
    };
    let live = {
        let held = conversation.borrow();
        live_state_json(held.as_ref())
    };
    tx.send(json!({
        "type": "conversation_step",
        "step": move_json(&moved),
        "live": live,
    }))
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_client::bindings::RowsMove;

    #[test]
    fn move_batcher_coalesces_live_deltas_and_preserves_rows_and_whole() {
        let mut batcher = MoveBatcher::default();
        batcher.push(ConversationMove::Live);
        batcher.push(ConversationMove::Live);
        batcher.push(ConversationMove::Live);
        assert_eq!(batcher.take(), Some(ConversationMove::Live));

        batcher.push(ConversationMove::Rows(RowsMove {
            listing: Some(5),
            changed: vec![3, 4],
        }));
        batcher.push(ConversationMove::Live);
        batcher.push(ConversationMove::Rows(RowsMove {
            listing: Some(6),
            changed: vec![4, 5],
        }));
        assert_eq!(
            batcher.take(),
            Some(ConversationMove::Rows(RowsMove {
                listing: Some(6),
                changed: vec![3, 4, 5],
            }))
        );

        batcher.push(ConversationMove::Rows(RowsMove {
            listing: Some(6),
            changed: vec![5],
        }));
        batcher.push(ConversationMove::Whole);
        batcher.push(ConversationMove::Live);
        assert_eq!(batcher.take(), Some(ConversationMove::Whole));
    }

    #[tokio::test]
    async fn micro_batcher_coalesces_burst_within_window_and_flushes_once() {
        let (moves_tx, moves_rx) = mpsc::unbounded_channel();
        let (_conv_tx, conv_rx) = watch::channel(Some(ConversationSnapshot {
            agent_id: "agent-1".into(),
            doc_id: 1,
            row_count: 2,
            inbox: Vec::new(),
            is_busy: true,
            state_label: Some("Answering".into()),
        }));
        let (frame_tx, mut frame_rx) = mpsc::unbounded_channel();
        let (_stop_tx, stop_rx) = watch::channel(false);

        let guard = spawn_move_batcher(moves_rx, conv_rx, frame_tx, stop_rx);

        for idx in 0..25 {
            moves_tx
                .send(if idx == 0 {
                    ConversationMove::Rows(RowsMove {
                        listing: Some(2),
                        changed: vec![1],
                    })
                } else {
                    ConversationMove::Live
                })
                .unwrap();
        }

        let first = tokio::time::timeout(Duration::from_millis(200), frame_rx.recv())
            .await
            .expect("batch flushes promptly")
            .expect("frame emitted");
        assert_eq!(first["type"], "conversation_step");
        assert_eq!(first["step"]["kind"], "moved");
        assert_eq!(first["step"]["data"]["changed"], json!([1]));
        assert_eq!(first["live"]["busy"], true);
        assert_eq!(first["live"]["row_count"], 2);

        // No extra uncoalesced frames should remain in the queue for the single burst.
        assert!(frame_rx.try_recv().is_err());

        drop(moves_tx);
        guard.abort();
    }

    #[test]
    fn encode_frame_serializes_raw_json_bytes_for_channel_response() {
        let bytes = encode_frame(&json!({ "type": "stream_end", "reason": "completed" }));
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["type"], "stream_end");
        assert_eq!(parsed["reason"], "completed");
    }
}
