//! Central live stream handler for `novel/stream` (`request_stream`), bridging
//! `agent/events/live/{agentId}` and local `novel_present_turn` commits into
//! `NovelStreamEvent` JSON frames.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use serde::Deserialize;
use tokio::sync::mpsc;

use crate::agent_bridge::status_tuple;
use crate::contract::{AgentEvent, PromptDelta};
use crate::model::{
    NovelChoice, NovelFreeInput, NovelSaveState, NovelStreamEvent, PublicNovelDetailView,
};
use crate::ride::kernel::bus::{self, Delivery};
use crate::rpc::build_save_session;

#[derive(Debug, Default, Deserialize)]
struct StreamRequest {
    #[serde(default)]
    save_id: Option<String>,
    #[serde(default)]
    novel_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LiveAgentFrame {
    event: AgentEvent,
}

static PRESENT_LISTENERS: LazyLock<
    Mutex<HashMap<String, Vec<mpsc::UnboundedSender<NovelStreamEvent>>>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn notify_turn_presented(
    save_id: &str,
    state: &NovelSaveState,
    choices: &[NovelChoice],
    free_input: Option<&NovelFreeInput>,
) {
    let ev = NovelStreamEvent::TurnPresented {
        state: state.clone(),
        choices: choices.to_vec(),
        free_input: free_input.cloned(),
    };
    let mut map = PRESENT_LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(list) = map.get_mut(save_id) {
        list.retain(|tx| tx.send(ev.clone()).is_ok());
        if list.is_empty() {
            map.remove(save_id);
        }
    }
}

fn register_present_listener(save_id: &str) -> mpsc::UnboundedReceiver<NovelStreamEvent> {
    let (tx, rx) = mpsc::unbounded_channel();
    PRESENT_LISTENERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(save_id.to_string())
        .or_default()
        .push(tx);
    rx
}

fn live_channel(agent_id: &str) -> String {
    format!("agent/events/live/{agent_id}")
}

fn emit_event(d: &Delivery, ev: &NovelStreamEvent) -> bool {
    let Ok(bytes) = serde_json::to_vec(ev) else {
        return true;
    };
    d.reply_chunk(&bytes).is_ok()
}

pub(crate) async fn serve_stream(d: Delivery) {
    let req: StreamRequest = if d.payload().is_empty() {
        StreamRequest::default()
    } else {
        match serde_json::from_slice(&d.payload()) {
            Ok(r) => r,
            Err(err) => {
                d.fail(&format!("invalid stream request: {err}"));
                return;
            }
        }
    };
    if let Some(save_id) = req
        .save_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        serve_save_stream(d, save_id.to_string()).await;
    } else if let Some(novel_id) = req
        .novel_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        serve_detail_stream(d, novel_id.to_string()).await;
    } else {
        serve_catalog_stream(d).await;
    }
}

async fn serve_catalog_stream(d: Delivery) {
    let mut rev_rx = crate::store::subscribe_revision();
    let _ = *rev_rx.borrow_and_update();
    if !emit_event(
        &d,
        &NovelStreamEvent::Catalog {
            novels: crate::store::list_novels(),
            recent_saves: crate::store::list_saves(None),
        },
    ) {
        return;
    }
    let cancelled = d.wait_cancelled();
    tokio::pin!(cancelled);
    loop {
        tokio::select! {
            () = &mut cancelled => break,
            res = rev_rx.changed() => {
                if res.is_err() {
                    break;
                }
                if !emit_event(
                    &d,
                    &NovelStreamEvent::Catalog {
                        novels: crate::store::list_novels(),
                        recent_saves: crate::store::list_saves(None),
                    },
                ) {
                    break;
                }
            }
        }
    }
}

async fn serve_detail_stream(d: Delivery, novel_id: String) {
    let mut rev_rx = crate::store::subscribe_revision();
    let _ = *rev_rx.borrow_and_update();
    let build_ev = || NovelStreamEvent::NovelDetail {
        novel: crate::store::get_novel(&novel_id)
            .as_ref()
            .map(PublicNovelDetailView::from),
        saves: crate::store::list_saves(Some(&novel_id)),
    };
    if !emit_event(&d, &build_ev()) {
        return;
    }
    let cancelled = d.wait_cancelled();
    tokio::pin!(cancelled);
    loop {
        tokio::select! {
            () = &mut cancelled => break,
            res = rev_rx.changed() => {
                if res.is_err() {
                    break;
                }
                if !emit_event(&d, &build_ev()) {
                    break;
                }
            }
        }
    }
}

async fn serve_save_stream(d: Delivery, save_id: String) {
    let mut present_rx = register_present_listener(&save_id);
    let mut live_sub = match bus::subscribe(live_channel(&save_id)).await {
        Ok(s) => s,
        Err(err) => {
            d.fail(&format!("failed to subscribe to live agent events: {err}"));
            return;
        }
    };

    let session = match build_save_session(&save_id).await {
        Ok(s) => s,
        Err(err) => {
            d.fail(&err);
            return;
        }
    };
    let mut current_turn_id = session
        .scenes
        .iter()
        .rev()
        .find(|s| s.streaming)
        .map(|s| s.id.clone())
        .unwrap_or_default();
    let mut raw_turn_text = String::new();
    let mut emitted_clean_len: usize = 0;
    let mut turn_committed = false;

    if !emit_event(&d, &NovelStreamEvent::Snapshot { session }) {
        return;
    }

    let cancelled = d.wait_cancelled();
    tokio::pin!(cancelled);
    loop {
        tokio::select! {
            () = &mut cancelled => break,
            maybe_present = present_rx.recv() => {
                let Some(ev) = maybe_present else {
                    break;
                };
                turn_committed = true;
                if !emit_event(&d, &ev) {
                    break;
                }
            }
            maybe_live = live_sub.next() => {
                let Some(delivery) = maybe_live else {
                    break;
                };
                let Ok(frame) = serde_json::from_slice::<LiveAgentFrame>(&delivery.payload()) else {
                    continue;
                };
                match frame.event {
                    AgentEvent::AssistantStarted(ev) => {
                        current_turn_id = ev.id;
                        raw_turn_text.clear();
                        emitted_clean_len = 0;
                        if !emit_event(
                            &d,
                            &NovelStreamEvent::Status {
                                busy: true,
                                status: "answering".into(),
                                error: None,
                            },
                        ) {
                            break;
                        }
                    }
                    AgentEvent::DraftDelta(ev) => {
                        if !turn_committed
                            && let PromptDelta::Text(delta) = ev.delta
                            && !delta.is_empty()
                        {
                            raw_turn_text.push_str(&delta);
                            let clean = crate::model::sanitize_streaming_prose(&raw_turn_text);
                            if clean.len() > emitted_clean_len
                                && clean.is_char_boundary(emitted_clean_len)
                            {
                                let slice = clean[emitted_clean_len..].to_string();
                                emitted_clean_len = clean.len();
                                if !emit_event(
                                    &d,
                                    &NovelStreamEvent::ProseDelta {
                                        turn_id: current_turn_id.clone(),
                                        delta: slice,
                                    },
                                ) {
                                    break;
                                }
                            }
                        }
                    }
                    AgentEvent::StatusChanged(ev) => {
                        let (busy, status_name, error) = status_tuple(&ev.status);
                        if !busy {
                            turn_committed = false;
                        }
                        if !emit_event(
                            &d,
                            &NovelStreamEvent::Status {
                                busy,
                                status: status_name,
                                error,
                            },
                        ) {
                            break;
                        }
                        if !busy
                            && let Ok(fresh) = build_save_session(&save_id).await
                            && !emit_event(
                                &d,
                                &NovelStreamEvent::Snapshot { session: fresh },
                            )
                        {
                            break;
                        }
                    }
                    AgentEvent::AgentDeleted(_) => {
                        let _ = emit_event(
                            &d,
                            &NovelStreamEvent::Status {
                                busy: false,
                                status: "deleted".into(),
                                error: None,
                            },
                        );
                        break;
                    }
                    _ => {
                        // Ignore tool-call internals; reader only shows literary prose + committed controls.
                    }
                }
            }
        }
    }
}
