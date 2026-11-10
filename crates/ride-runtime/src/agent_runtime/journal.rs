//! Where an agent plugs into ride: its [`Journal`] loads its history on boot
//! and keeps what it records in its [`History`], and its [`Watchers`] hear
//! what it does — writing what the answer streams into its draft as it goes,
//! before anyone is told of it.

use super::prompt::{self, SenderInfo};
use super::{AgentRuntimeEvent, History};
use crate::error::RideError;
use futures::future::BoxFuture;
use ride_kernel::{Change, Entry, Event, Module, PromptDelta, Status};
use tokio::sync::broadcast;

/// An agent's history, kept as one conversation: loaded on boot from the last
/// compaction on, each entry added after the one before it, and a rewrite
/// written over the record of its id.
pub(super) struct Journal {
    pub(super) agent_id: String,
    pub(super) history: History,
}

impl Module<SenderInfo> for Journal {
    fn on_boot<'a>(
        &'a mut self,
        seed: &'a mut Vec<Entry<SenderInfo>>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let context = self
                .history
                .context()
                .await
                .map_err(|err| err.to_string())?;
            *seed = prompt::entries(&context);
            Ok(())
        })
    }

    fn on_change<'a>(
        &'a mut self,
        change: Change<'a, SenderInfo>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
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
        })
    }
}

/// Who watches an agent: what it does is told to them as it happens, and all
/// but an increment of what is written changes how it is listed, on
/// `changes`: what a request is counted does, whatever it writes.
pub(super) struct Watchers {
    pub(super) agent_id: String,
    pub(super) history: History,
    pub(super) events: broadcast::Sender<AgentRuntimeEvent>,
    pub(super) changes: broadcast::Sender<String>,
}

impl Watchers {
    /// Writes what this event leaves in the document: the answer being
    /// written streams into the record the agent appended for it, before
    /// anyone is told of it, so a watcher that reads the document for it
    /// finds it there. A record joining or ending is the journal's: all an
    /// increment does here is extend it.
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

impl Module<SenderInfo> for Watchers {
    fn on_event(&mut self, event: &Event) {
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
                // Compacting is a wish `wanted` consumes by writing
                // Answering itself; every other status the run takes is
                // the document's to say, so no stale word of a stopped run
                // outlives the next one that starts.
                // Written here, in the order the run reported it: no task
                // of its own, so no two words of a run can land reversed.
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
}
