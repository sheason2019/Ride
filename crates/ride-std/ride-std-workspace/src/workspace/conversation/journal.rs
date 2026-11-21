//! Where an agent plugs into ride: its [`RuntimeHost`] stands behind the
//! `ride-std::agent::history` and `ride-std::agent::event` channels,
//! loading history for a boot, persisting changes to [`History`], and
//! streaming live deltas into the Loro conversation document.

use super::prompt::{self, SenderInfo};
use super::{AgentRuntimeEvent, History};
use crate::workspace::engine::{Body, Change, Entry, Event, State, Status};
use crate::workspace::error::RideError;
use ride_std_core::types::PromptDelta;
use ride_std_core::types::{Prompt, Role};
use std::sync::Mutex;
use tokio::sync::broadcast;

#[derive(Clone)]
pub(crate) struct RuntimeHost {
    pub(crate) agent_id: String,
    pub(crate) history: History,
    pub(crate) events: broadcast::Sender<AgentRuntimeEvent>,
    pub(crate) changes: broadcast::Sender<String>,
    /// Where the conversation's own readers look when the document says
    /// nothing yet: the status and the context a run last told of. The
    /// frames a run sends keep them current.
    pub(crate) status: super::LiveStatus,
    pub(crate) context: super::LiveContext,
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

    pub(crate) async fn apply_change(&self, change: Change<'_, SenderInfo>) -> Result<(), String> {
        // A call that starts is the one change a dead process would lose: its
        // record is appended as the call begins, and the loop waits for the
        // call — which may be minutes — before anything else commits. The
        // snapshot's window would leave the record unkept, and the next boot
        // would read a round whose call was never written down.
        let starting = matches!(
            change,
            Change::Appended {
                entry: Entry {
                    state: State::Writing,
                    body: Body::Provider(Prompt {
                        role: Role::ToolResult,
                        ..
                    }),
                    ..
                },
                ..
            }
        );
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
        })?;
        if starting {
            self.history.persisted().await;
        }
        Ok(())
    }

    pub(crate) fn apply_event(&self, event: &Event) {
        if let Err(err) = self.stream(event) {
            eprintln!(
                "warning: agent {} could not keep what it is writing: {err}",
                self.agent_id
            );
        }
        if let Event::Context(context) = event {
            *self.context.lock().unwrap_or_else(|e| e.into_inner()) = *context;
        }
        let told = match event {
            Event::TookIn(id) => {
                self.history.inbox_taken(&id.to_string());
                Some(AgentRuntimeEvent::TookIn(id.to_string()))
            }
            Event::Status(status) => {
                *self.status.lock().unwrap_or_else(|e| e.into_inner()) = status.clone();
                if !matches!(status, Status::Compacting) {
                    let _ = self.history.set_state(status);
                }
                if matches!(status, Status::Idle) {
                    // The run came back to rest: whatever stretch of restarts
                    // it took to get here is over, so the breaker starts
                    // clean for the next one.
                    let _ = self.history.reset_recovery_attempts();
                }
                Some(AgentRuntimeEvent::Status(status.clone()))
            }
            // The agent module tore down with the process: the live run is
            // over, but the document keeps saying `answering` so the next
            // boot can tell an abandoned turn from one a person ended. Only
            // the in-memory status moves, and nothing is broadcast: no record
            // changed, and nothing here is a status a screen should read.
            Event::Detached => {
                *self.status.lock().unwrap_or_else(|e| e.into_inner()) = Status::Idle;
                None
            }
            _ => None,
        };
        let listed = match event {
            Event::Delta(delta) => matches!(delta, PromptDelta::Usage(_)),
            // Neither a thinking mark nor a module that tore down changed a
            // record the listing draws, so neither wakes it.
            Event::Thinking { .. } | Event::Detached => false,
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

/// What a run last said its status was: what a reader falls back to when
/// the document says nothing yet. Shared between the runtime and the host
/// its frames arrive at.
pub(crate) type LiveStatus = std::sync::Arc<Mutex<crate::workspace::engine::Status>>;

/// What a run last counted of the history: what `context` reads.
pub(crate) type LiveContext = std::sync::Arc<Mutex<Option<ride_std_core::types::Usage>>>;
