//! Live in-memory agent tracking and `ride-std::agent::event` projection in workspace.

use crate::agent_cmd;
use crate::agents::Agents;
use crate::persist_api;
use crate::ride::std_agent::events::{AgentEvent, InboxEntry, Spent, Status};
use crate::ride::std_provider::types::{PromptDelta, Usage};
use crate::store::{AGENT, AgentRecord, status_is_busy};
use std::sync::Arc;

const FINISHED_CAP: usize = 64;

#[derive(Default)]
pub(super) struct LiveAgent {
    pub status: Option<Status>,
    pub is_open: bool,
    pub context: Option<Usage>,
    pub writing: Option<Usage>,
    pub spent: Spent,
    pub last_active_at: Option<String>,
    pub pending_inbox: Vec<InboxEntry>,
    pub active_item: Option<String>,
    pub recovery_generation: u64,
}

impl LiveAgent {
    pub(super) fn spent_with_writing(&self) -> Spent {
        let mut total = self.spent;
        if let Some(writing) = self.writing {
            add_usage(&mut total, writing);
        }
        total
    }
}

pub(super) struct FinishWatch {
    pub agent_id: String,
    pub item_id: String,
    pub sink: String,
    pub taken: bool,
}

impl Agents {
    pub(super) fn live_status(&self, id: &str) -> Option<Status> {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .and_then(|l| l.status.clone())
    }

    pub(crate) async fn apply_event(self: &Arc<Self>, event: AgentEvent) {
        if let AgentEvent::TurnDetached(id) = event {
            let agents = self.clone();
            drop(wit_bindgen::rt::async_support::spawn_local(async move {
                agents.recover_agent(&id).await;
            }));
            return;
        }
        let (remember, finished_agent) = self.project_event(&event);
        let change_id = event_agent_id(&event).map(str::to_string);
        if let Some(agent_id) = remember {
            self.remember_summary(&agent_id).await;
        }
        if let Some((agent_id, status)) = finished_agent {
            self.notify_ready_watchers(&agent_id, &status).await;
        }
        if let Some(id) = change_id {
            let _ = self.changes.send(id);
        }
    }

    fn project_event(&self, event: &AgentEvent) -> (Option<String>, Option<(String, Status)>) {
        let mut remember: Option<String> = None;
        let mut finished_agent: Option<(String, Status)> = None;
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        match event {
            AgentEvent::UserPrompt(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.is_open = true;
                e.status = Some(Status::Answering);
                e.last_active_at = Some(ev.created_at.clone());
                e.writing = None;
                e.active_item = ev.inbox_id.clone();
                if let Some(inbox_id) = &ev.inbox_id {
                    e.pending_inbox.retain(|item| item.id != *inbox_id);
                    let mut w = self.watchers.lock().unwrap_or_else(|e| e.into_inner());
                    for watch in w.iter_mut() {
                        if watch.agent_id == ev.agent_id && watch.item_id == *inbox_id {
                            watch.taken = true;
                        }
                    }
                }
            }
            AgentEvent::AssistantStarted(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.is_open = true;
                e.writing = None;
                e.last_active_at = Some(ev.created_at.clone());
            }
            AgentEvent::DraftDelta(ev) => {
                if let PromptDelta::Usage(count) = ev.delta {
                    let e = live.entry(ev.agent_id.clone()).or_default();
                    let current = e.writing.get_or_insert(Usage {
                        input_tokens: None,
                        output_tokens: None,
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                    });
                    merge_usage(current, count);
                }
            }
            AgentEvent::AssistantFinished(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.is_open = true;
                e.writing = None;
                e.context = ev.usage;
                if let Some(usage) = ev.usage {
                    add_usage(&mut e.spent, usage);
                }
                remember = Some(ev.agent_id.clone());
            }
            AgentEvent::ToolStarted(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.is_open = true;
                e.last_active_at = Some(ev.created_at.clone());
            }
            AgentEvent::ToolFinished(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.is_open = true;
                e.last_active_at = Some(ev.ended_at.clone());
                remember = Some(ev.agent_id.clone());
            }
            AgentEvent::Compacted(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.is_open = true;
                e.context = None;
                e.last_active_at = Some(ev.created_at.clone());
                if let Some(usage) = ev.usage {
                    add_usage(&mut e.spent, usage);
                }
                remember = Some(ev.agent_id.clone());
            }
            AgentEvent::StatusChanged(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.is_open = true;
                e.status = Some(ev.status.clone());
                if !status_is_busy(&ev.status) {
                    if let Some(item) = e.active_item.take() {
                        let mut fin = self.finished.lock().unwrap_or_else(|e| e.into_inner());
                        if fin.len() >= FINISHED_CAP {
                            fin.pop_front();
                        }
                        fin.push_back((item, ev.status.clone()));
                    }
                    finished_agent = Some((ev.agent_id.clone(), ev.status.clone()));
                }
            }
            AgentEvent::InboxQueued(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                if !e.pending_inbox.iter().any(|item| item.id == ev.entry.id) {
                    e.pending_inbox.push(ev.entry.clone());
                }
            }
            AgentEvent::InboxRemoved(ev) => {
                if let Some(e) = live.get_mut(&ev.agent_id) {
                    e.pending_inbox.retain(|item| item.id != ev.id);
                }
            }
            _ => {}
        }
        (remember, finished_agent)
    }

    async fn notify_ready_watchers(&self, agent_id: &str, status: &Status) {
        let ready: Vec<FinishWatch> = {
            let mut watchers = self.watchers.lock().unwrap_or_else(|e| e.into_inner());
            let mut due = Vec::new();
            watchers.retain(|w| {
                if w.agent_id == agent_id && w.taken {
                    due.push(FinishWatch {
                        agent_id: w.agent_id.clone(),
                        item_id: w.item_id.clone(),
                        sink: w.sink.clone(),
                        taken: true,
                    });
                    false
                } else {
                    true
                }
            });
            due
        };
        if ready.is_empty() {
            return;
        }
        let answer = if matches!(status, Status::Idle) {
            persist_api::last_answer(agent_id).await
        } else {
            None
        };
        for watch in ready {
            agent_cmd::notify_task_finish(
                &watch.sink,
                &watch.agent_id,
                &watch.item_id,
                status,
                answer.clone(),
            )
            .await;
        }
    }

    async fn remember_summary(&self, agent_id: &str) {
        let Some(summary) = persist_api::summary(agent_id).await else {
            return;
        };
        let Some(home) = self.store.agent_home(agent_id) else {
            return;
        };
        let _ = self
            .store
            .modify(&home.join(AGENT), |row: &mut AgentRecord| {
                row.cached_spent = summary.spent;
                row.last_active_at = summary.last_active_at.clone();
                Ok(())
            })
            .await;
    }
}

fn event_agent_id(event: &AgentEvent) -> Option<&str> {
    Some(match event {
        AgentEvent::UserPrompt(e) => &e.agent_id,
        AgentEvent::AssistantStarted(e) => &e.agent_id,
        AgentEvent::DraftDelta(e) => &e.agent_id,
        AgentEvent::ThinkingMarked(e) => &e.agent_id,
        AgentEvent::AssistantFinished(e) => &e.agent_id,
        AgentEvent::ToolStarted(e) => &e.agent_id,
        AgentEvent::ToolOutput(e) => &e.agent_id,
        AgentEvent::ToolFinished(e) => &e.agent_id,
        AgentEvent::Compacted(e) => &e.agent_id,
        AgentEvent::NoticeAppended(e) => &e.agent_id,
        AgentEvent::RecordCut(e) => &e.agent_id,
        AgentEvent::OwedToolResults(e) => &e.agent_id,
        AgentEvent::RecoveryPrompted(e) => &e.agent_id,
        AgentEvent::StatusChanged(e) => &e.agent_id,
        AgentEvent::ConfigChanged(e) => &e.agent_id,
        AgentEvent::InboxQueued(e) => &e.agent_id,
        AgentEvent::InboxRemoved(e) => &e.agent_id,
        AgentEvent::AgentDeleted(id) | AgentEvent::TurnDetached(id) => id,
    })
}

pub(super) fn add_usage(spent: &mut Spent, usage: Usage) {
    fn add(total: &mut Option<u64>, count: Option<u32>) {
        if let Some(count) = count {
            *total = Some(total.unwrap_or(0) + u64::from(count));
        }
    }
    add(&mut spent.input_tokens, usage.input_tokens);
    add(&mut spent.output_tokens, usage.output_tokens);
    add(&mut spent.cache_read_tokens, usage.cache_read_tokens);
    add(&mut spent.cache_write_tokens, usage.cache_write_tokens);
}

fn merge_usage(dst: &mut Usage, src: Usage) {
    if src.input_tokens.is_some() {
        dst.input_tokens = src.input_tokens;
    }
    if src.output_tokens.is_some() {
        dst.output_tokens = src.output_tokens;
    }
    if src.cache_read_tokens.is_some() {
        dst.cache_read_tokens = src.cache_read_tokens;
    }
    if src.cache_write_tokens.is_some() {
        dst.cache_write_tokens = src.cache_write_tokens;
    }
}
