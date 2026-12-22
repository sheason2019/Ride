//! Transient mid-turn in-memory agent tracking inside `ride-std-agent`.
//!
//! Durable conversation state (`is_open`, `status`, `spent`, `last_active_at`,
//! `inbox`) lives strictly in `crate::storage` (`ConversationStore`); this
//! struct keeps only mid-turn ephemeral counters and recovery generation.

use super::agents::Agents;
use super::store::AGENT;
use super::store::AgentRecord;
use crate::ride::std_agent::events::{AgentEvent, Spent};
use crate::ride::std_provider::types::{PromptDelta, Usage};
use crate::storage::types::{event_agent_id, status_is_busy};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct LiveAgent {
    pub context: Option<Usage>,
    pub writing: Option<Usage>,
    pub active_item: Option<String>,
    pub recovery_generation: u64,
}

impl Agents {
    pub(crate) async fn apply_event(self: &Arc<Self>, event: &AgentEvent) {
        if let AgentEvent::TurnDetached(id) = event {
            let agents = self.clone();
            let id = id.clone();
            drop(wit_bindgen::rt::async_support::spawn_local(async move {
                agents.recover_agent(&id).await;
            }));
            return;
        }
        if matches!(
            event,
            AgentEvent::AgentCreated(_) | AgentEvent::AgentDeleted(_) | AgentEvent::ToolOutput(_)
        ) {
            return;
        }
        let remember = self.project_event(event);
        let change_id = event_agent_id(event).to_string();
        if let Some(agent_id) = remember {
            self.remember_summary(&agent_id).await;
        }
        let _ = self.changes.send(change_id);
    }

    fn project_event(&self, event: &AgentEvent) -> Option<String> {
        let mut remember: Option<String> = None;
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        match event {
            AgentEvent::UserPrompt(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.writing = None;
                e.active_item = ev.inbox_id.clone();
            }
            AgentEvent::AssistantStarted(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.writing = None;
            }
            AgentEvent::DraftDelta(ev) => {
                if let PromptDelta::Usage(count) = ev.delta {
                    let e = live.entry(ev.agent_id.clone()).or_default();
                    let current = e.writing.get_or_insert(Usage::ZERO);
                    current.merge(count);
                }
            }
            AgentEvent::AssistantFinished(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.writing = None;
                e.context = ev.usage;
                remember = Some(ev.agent_id.clone());
            }
            AgentEvent::ToolFinished(ev) => {
                remember = Some(ev.agent_id.clone());
            }
            AgentEvent::Compacted(ev) => {
                let e = live.entry(ev.agent_id.clone()).or_default();
                e.context = None;
                remember = Some(ev.agent_id.clone());
            }
            AgentEvent::StatusChanged(ev) => {
                if !status_is_busy(&ev.status)
                    && let Some(e) = live.get_mut(&ev.agent_id)
                {
                    e.active_item = None;
                }
            }
            _ => {}
        }
        remember
    }

    async fn remember_summary(&self, agent_id: &str) {
        let Some((_, spent, last_active_at)) = crate::storage::live_summary(agent_id) else {
            return;
        };
        let Some(home) = self.store.agent_home(agent_id) else {
            return;
        };
        let _ = self
            .store
            .modify(&home.join(AGENT), |row: &mut AgentRecord| {
                row.cached_spent = spent;
                row.last_active_at = last_active_at;
                Ok(())
            })
            .await;
    }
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
