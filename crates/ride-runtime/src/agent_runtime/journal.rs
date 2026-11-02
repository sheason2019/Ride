//! Where an agent plugs into ride: its [`Journal`] keeps what it records in
//! its [`History`], and its [`Watchers`] hear what it does — writing what the
//! answer streams into its draft as it goes, before anyone is told of it.

use super::live::DelegateTask;
use super::prompt::{self, SenderInfo};
use super::{AgentRuntimeEvent, History};
use crate::error::RideError;
use futures::future::BoxFuture;
use ride_agent::{Change, Event, Observer, Store};
use ride_ai::PromptDelta;
use tokio::sync::broadcast;

/// An agent's history, kept as one conversation: an entry is added after the
/// one before it and becomes its end; a rewrite is written over a record; a
/// reset ends the conversation at the record the agent keeps last.
pub(super) struct Journal {
    pub(super) agent_id: String,
    pub(super) history: History,
}

impl Store<SenderInfo> for Journal {
    fn record<'a>(
        &'a mut self,
        change: Change<'a, SenderInfo>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let kept = match change {
                Change::Appended { entry, after } => {
                    self.history.insert(prompt::record(entry, after)).await
                }
                Change::Rewritten(entry) => self.history.rewrite(prompt::record(entry, None)).await,
                Change::Reset(entries) => {
                    let end = entries.last().map(|entry| entry.id);
                    self.history.truncate(end).await
                }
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
    fn stream(&self, event: &Event<SenderInfo>) -> Result<(), RideError> {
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
            Event::Reset { .. } => {
                self.history.draft_end()?;
            }
            _ => {}
        }
        Ok(())
    }
}

impl Observer<SenderInfo> for Watchers {
    fn observe(&self, event: &Event<SenderInfo>) {
        if let Err(err) = self.stream(event) {
            eprintln!(
                "warning: agent {} could not keep what it is writing: {err}",
                self.agent_id
            );
        }
        let told = match event {
            Event::Queued(ask) => Some(AgentRuntimeEvent::Queued(ask.clone().into())),
            Event::TookIn(id) => {
                // The message the queue took in is a record from here on: it
                // leaves the document's inbox by a write of this watcher's
                // own, the one side that hears every take-in — a daemon's
                // stream would miss the ones that land while no stream is
                // open, and the entry would wait in the inbox forever. The
                // write rides the document to every side, as the take-in
                // itself does.
                self.history.inbox_taken(&id.to_string());
                Some(AgentRuntimeEvent::TookIn(id.to_string()))
            }
            Event::Withdrew(id) => {
                // The take-in that would have removed the entry will never
                // come for a taken-back one: the entry leaves the document's
                // inbox by a write of this watcher's own, the way a take-in's
                // does. Left in, it would wait for good — its take-in was the
                // only write set to remove it.
                self.history.inbox_taken(&id.to_string());
                Some(AgentRuntimeEvent::Withdrew(id.to_string()))
            }
            Event::Delta(delta) => Some(AgentRuntimeEvent::PromptDelta(delta.clone())),
            Event::Thinking {
                id,
                started_at,
                ended_at,
            } => Some(AgentRuntimeEvent::Thinking {
                id: *id,
                started_at: *started_at,
                ended_at: *ended_at,
            }),
            Event::ToolStarted {
                tool_use_id,
                at,
                call,
            } => {
                if call.name == "bash" {
                    let label = call
                        .input
                        .get("command")
                        .and_then(|command| command.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let _ = self
                        .events
                        .send(AgentRuntimeEvent::TaskStarted(DelegateTask {
                            id: tool_use_id.clone(),
                            kind: "bash".into(),
                            label,
                            since: *at,
                            agent: None,
                        }));
                }
                Some(AgentRuntimeEvent::ToolStarted {
                    tool_use_id: tool_use_id.clone(),
                    at: *at,
                })
            }
            Event::Recorded { entry, after } => {
                Some(AgentRuntimeEvent::Recorded(prompt::record(entry, *after)))
            }
            Event::ToolDone(result) => {
                let _ = self.events.send(AgentRuntimeEvent::TaskEnded {
                    id: result.tool_use_id.clone(),
                });
                Some(AgentRuntimeEvent::ToolDone(result.clone()))
            }
            Event::Status(status) => Some(AgentRuntimeEvent::Status(status.clone())),
            // How much context the agent takes is read off its listing.
            Event::Context(_) => None,
            Event::Reset { head } => Some(AgentRuntimeEvent::HeadMoved { head: *head }),
        };
        // The listing reads the context once it has inspected the agent, so
        // it sees the context that changed with what it heard.
        let listed = match event {
            Event::Delta(delta) => matches!(delta, PromptDelta::Usage(_)),
            // The listing carries how much context the agent takes, so a
            // context change is a listing change too.
            Event::Context(_) => true,
            Event::ToolDone(_) => false,
            Event::Thinking { .. } | Event::ToolStarted { .. } => false,
            _ => true,
        };
        if listed {
            let _ = self.changes.send(self.agent_id.clone());
        }
        if let Some(told) = told {
            let _ = self.events.send(told);
        }
    }
}
