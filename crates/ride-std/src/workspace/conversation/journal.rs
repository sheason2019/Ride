//! Where an agent plugs into ride: its [`RuntimeHost`] implements
//! [`crate::workspace::engine::Module`], loading history on boot, persisting changes to
//! [`History`], and streaming live deltas into the Loro conversation document.

use super::prompt::{self, SenderInfo};
use super::{AgentRuntimeEvent, History};
use crate::ai::PromptDelta;
use crate::workspace::engine::{Change, Entry, Event, Module, Status};
use crate::workspace::error::RideError;
use futures::future::BoxFuture;
use tokio::sync::broadcast;

#[derive(Clone)]
pub(super) struct RuntimeHost {
    pub(super) agent_id: String,
    pub(super) history: History,
    pub(super) events: broadcast::Sender<AgentRuntimeEvent>,
    pub(super) changes: broadcast::Sender<String>,
}

impl RuntimeHost {
    pub(super) async fn boot_entries(&self) -> Result<Vec<Entry<SenderInfo>>, String> {
        let context = self
            .history
            .context()
            .await
            .map_err(|err| err.to_string())?;
        Ok(prompt::entries(&context))
    }

    pub(super) async fn apply_change(&self, change: Change<'_, SenderInfo>) -> Result<(), String> {
        let kept = match change {
            Change::Appended { entry, after } => {
                self.history.insert(prompt::record(entry, after)).await
            }
            Change::Rewritten(entry) => self.history.rewrite(prompt::record(entry, None)).await,
        };
        kept.map_err(|err| {
            let agent_id = &self.agent_id;
            eprintln!("warning: agent {agent_id} could not keep a change: {err}");
            err.to_string()
        })
    }

    pub(super) fn apply_event(&self, event: &Event) {
        if let Err(err) = self.stream(event) {
            eprintln!(
                "warning: agent {} could not keep what it is writing: {err}",
                self.agent_id
            );
        }
        let told = match event {
            Event::TookIn(id) => {
                self.history.inbox_taken(&id.to_string());
                Some(AgentRuntimeEvent::TookIn(id.to_string()))
            }
            Event::Status(status) => {
                if !matches!(status, Status::Compacting) {
                    let _ = self.history.set_state(status);
                }
                Some(AgentRuntimeEvent::Status(status.clone()))
            }
            _ => None,
        };
        let listed = match event {
            Event::Delta(delta) => matches!(delta, PromptDelta::Usage(_)),
            Event::Thinking { .. } => false,
            Event::TookIn(_) | Event::Recorded | Event::Status(_) | Event::Context(_) => true,
        };
        if listed {
            let _ = self.changes.send(self.agent_id.clone());
        }
        if let Some(told) = told {
            let _ = self.events.send(told);
        }
    }

    fn stream(&self, event: &Event) -> Result<(), RideError> {
        match event {
            Event::Delta(delta) => {
                self.history.draft_apply(delta)?;
            }
            Event::Thinking {
                started_at,
                ended_at,
                ..
            } => {
                self.history.draft_thinking(*started_at, *ended_at)?;
            }
            _ => {}
        }
        Ok(())
    }
}

impl Module<SenderInfo> for RuntimeHost {
    fn on_boot<'a>(
        &'a mut self,
        seed: &'a mut Vec<Entry<SenderInfo>>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            *seed = self.boot_entries().await?;
            Ok(())
        })
    }

    fn on_change<'a>(
        &'a mut self,
        change: Change<'a, SenderInfo>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.apply_change(change).await })
    }

    fn on_event(&mut self, event: &Event) {
        self.apply_event(event);
    }
}
