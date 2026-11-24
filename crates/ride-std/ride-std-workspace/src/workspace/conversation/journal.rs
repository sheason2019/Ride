//! Where a stateless run's events land: [`RuntimeHost`] folds
//! [`AgentRunEvent`]s arriving on `ride-std::workspace::agent-event` into the
//! Loro document, keeping the live status and usage the run's own frames
//! report. A run id maps to the agent whose history its events fold into.

use super::prompt;
use super::{AgentRuntimeEvent, History};
use crate::workspace::engine::{Body, Entry, State, Status};
use ride_std_core::channel::AgentRunEvent;
use ride_std_core::types::{Prompt, PromptDelta, Role, ToolResult};
use std::sync::Mutex;
use tokio::sync::broadcast;
use uuid::Uuid;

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
    /// Usage of the current in-flight turn, not yet in history.
    pub(crate) writing: super::LiveContext,
    /// call id -> the history record a tool's `ToolStart` opened. A `ToolDone`
    /// rewrites that exact record rather than whatever happens to be last:
    /// several tools can be in flight at once now that a model's calls run
    /// concurrently.
    pub(crate) tool_entries: std::sync::Arc<Mutex<std::collections::HashMap<String, Uuid>>>,
}

impl RuntimeHost {
    /// Fold one streamed run event into the document. A write commits the
    /// document and wakes the background writer; the turn's own ends — its
    /// outcome, a stop — flush the snapshot, so no event on the stream waits
    /// on a whole-conversation write.
    pub(crate) async fn fold_run_event(&self, event: &AgentRunEvent) {
        match event {
            AgentRunEvent::AssistantStart { run_id, at } => {
                let after = self.head_id();
                let mut entry =
                    Entry::new(Body::Provider(Prompt::new(Role::Assistant, Vec::new())));
                // Each round of a multi-round run is its own record. Reusing
                // the run id would make the second round rewrite the first.
                entry.id = Uuid::now_v7();
                set_writing_id(run_id, entry.id);
                entry.at = *at;
                entry.state = State::Writing;
                let _ = self.history.insert(prompt::record(&entry, after)).await;
                // A new round starts a fresh usage count for both the live
                // window display and the not-yet-settled spend.
                *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = None;
                *self.context.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.set_live_status(Status::Answering);
                let _ = self
                    .events
                    .send(AgentRuntimeEvent::Status(Status::Answering));
                let _ = self.changes.send(self.agent_id.clone());
            }
            AgentRunEvent::Delta { delta, .. } => {
                if let PromptDelta::Usage(count) = delta {
                    // Only this round's usage, reset at AssistantStart — never
                    // merged onto the previous round's number.
                    let usage = {
                        let mut u = self
                            .writing
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                            .unwrap_or_default();
                        u.merge(*count);
                        u
                    };
                    *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = Some(usage);
                    *self.context.lock().unwrap_or_else(|e| e.into_inner()) = Some(usage);
                } else {
                    // Thinking marks carry their own timed `Thinking` event;
                    // only the text delta streams into the draft here.
                    let _ = self.history.draft_apply(delta);
                }
                let _ = self.changes.send(self.agent_id.clone());
            }
            AgentRunEvent::Thinking {
                started_at,
                ended_at,
                ..
            } => {
                let _ = self.history.draft_thinking(Some(*started_at), *ended_at);
            }
            AgentRunEvent::AssistantDone {
                run_id,
                content,
                usage,
                thinking_started_at,
                thinking_ended_at,
            } => {
                let Some(id) = writing_id(run_id) else {
                    return;
                };
                let Some(mut head) = self
                    .history
                    .record_by_id(id)
                    .map(|record| prompt::entry(&record))
                else {
                    return;
                };
                if let Body::Provider(prompt) = &mut head.body {
                    prompt.content = content.clone();
                }
                head.state = State::Done;
                head.usage = (!usage.is_empty()).then_some(*usage);
                head.thinking_started_at = *thinking_started_at;
                head.thinking_ended_at = *thinking_ended_at;
                let _ = self.history.rewrite(prompt::record(&head, None)).await;
                let _ = self.history.draft_end();
                *self.context.lock().unwrap_or_else(|e| e.into_inner()) = Some(*usage);
                *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.remember_summary().await;
                let _ = self.changes.send(self.agent_id.clone());
            }
            AgentRunEvent::ToolStart { call, at, .. } => {
                let after = self.head_id();
                let result = ToolResult {
                    tool_use_id: call.id.clone(),
                    name: call.name.clone(),
                    content: Vec::new(),
                    is_error: false,
                    started_at: Some(*at),
                    ended_at: None,
                };
                let mut entry = Entry::new(Body::Provider(Prompt::tool_results(vec![result])));
                entry.state = State::Writing;
                let _ = self.history.insert(prompt::record(&entry, after)).await;
                self.tool_entries
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(call.id.clone(), entry.id);
                let _ = self.changes.send(self.agent_id.clone());
            }
            AgentRunEvent::ToolDone { result, .. } => {
                let id = self
                    .tool_entries
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&result.tool_use_id);
                let Some(id) = id else {
                    return;
                };
                let Some(mut entry) = self
                    .history
                    .record_by_id(id)
                    .map(|record| prompt::entry(&record))
                else {
                    return;
                };
                let mut result = result.clone();
                // An external module can hand back inline image bytes. Write
                // them to the media store and keep only the `asset:` handle:
                // `normalize_content` does the opposite — it decodes handles
                // back into Base64 for the model — and must never run on the
                // way into the shared document, or the snapshot balloons.
                if let Ok(workspace) = crate::server::workspace() {
                    result.content = workspace
                        .externalize_images(&self.agent_id, result.content)
                        .await;
                }
                entry.body = Body::Provider(Prompt::tool_results(vec![result]));
                entry.state = State::Done;
                let _ = self.history.rewrite(prompt::record(&entry, None)).await;
                self.remember_summary().await;
                let _ = self.changes.send(self.agent_id.clone());
            }
        }
    }

    fn head_id(&self) -> Option<Uuid> {
        self.history.last_id()
    }

    /// Refresh the agent row's cached summary when a turn settles. A listing
    /// then reads `agent.json` instead of opening every snapshot to count the
    /// spend and find the last activity.
    async fn remember_summary(&self) {
        let Ok(workspace) = crate::server::workspace() else {
            return;
        };
        let Ok(home) = workspace.agent_home(&self.agent_id).await else {
            return;
        };
        let spent = self.history.spent();
        let last_active_at = self.history.last_created_at().map(|at| at.to_rfc3339());
        let _ = workspace
            .store
            .modify(
                &home.join(crate::workspace::store::AGENT),
                |record: &mut crate::workspace::store::model::agents::Model| {
                    record.cached_spent = spent;
                    record.last_active_at = last_active_at.clone();
                    Ok(())
                },
            )
            .await;
    }

    /// Forget the last counted context: after a compaction the conversation
    /// no longer fills the window, and a stale count would say it still does.
    pub(crate) fn clear_context(&self) {
        *self.context.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn set_live_status(&self, status: Status) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = status;
    }

    /// Record a status the driver settled and refresh the agent's row: the
    /// listing reads its label from this shared status, so a change here has
    /// to reach the `changes` stream the screens watch.
    pub(crate) fn notify_status(&self, status: Status) {
        self.set_live_status(status);
        let _ = self.changes.send(self.agent_id.clone());
    }
}

/// What a run last said its status was: what a reader falls back to when
/// the document says nothing yet. Shared between the runtime and the host
/// its frames arrive at.
pub(crate) type LiveStatus = std::sync::Arc<Mutex<crate::workspace::engine::Status>>;

/// What a run last counted of the history: what `context` reads.
pub(crate) type LiveContext = std::sync::Arc<Mutex<Option<ride_std_core::types::Usage>>>;

/// Where a streamed event goes: the agent that owns the run. Registered when
/// a run is sent, removed when its outcome lands.
struct RunFold {
    agent_id: String,
    /// The id of the assistant record this run is currently writing, so each
    /// round's `AssistantDone` rewrites its own record and not a previous one.
    writing_id: Option<Uuid>,
}

static ACTIVE_RUNS: Mutex<Option<std::collections::HashMap<String, RunFold>>> = Mutex::new(None);

/// Bind a run id to the agent whose history its events fold into.
pub(crate) fn track_run(run_id: &str, agent_id: &str) {
    ACTIVE_RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(
            run_id.to_string(),
            RunFold {
                agent_id: agent_id.to_string(),
                writing_id: None,
            },
        );
}

/// Read the agent a run's events fold into.
fn run_agent(run_id: &str) -> Option<String> {
    ACTIVE_RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|map| map.get(run_id).map(|fold| fold.agent_id.clone()))
}

/// Set the assistant record this run is writing this round.
fn set_writing_id(run_id: &str, id: Uuid) {
    if let Some(fold) = ACTIVE_RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .and_then(|map| map.get_mut(run_id))
    {
        fold.writing_id = Some(id);
    }
}

/// The assistant record this run is writing this round.
fn writing_id(run_id: &str) -> Option<Uuid> {
    ACTIVE_RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|map| map.get(run_id).and_then(|fold| fold.writing_id))
}

/// Stop tracking a run once its outcome has landed.
pub(crate) fn untrack_run(run_id: &str) {
    if let Some(map) = ACTIVE_RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        map.remove(run_id);
    }
}

/// The listener behind `ride-std::workspace::agent-event`: fold one streamed
/// run event into the history of the agent whose run id it carries.
pub(crate) async fn fold_agent_event(frame: &[u8]) {
    let event: AgentRunEvent = match serde_json::from_slice(frame) {
        Ok(event) => event,
        Err(_) => return,
    };
    let run_id = match &event {
        AgentRunEvent::AssistantStart { run_id, .. }
        | AgentRunEvent::Delta { run_id, .. }
        | AgentRunEvent::Thinking { run_id, .. }
        | AgentRunEvent::AssistantDone { run_id, .. }
        | AgentRunEvent::ToolStart { run_id, .. }
        | AgentRunEvent::ToolDone { run_id, .. } => run_id.clone(),
    };
    let Some(agent_id) = run_agent(&run_id) else {
        return;
    };
    let host = crate::onion::agent_host_for(&agent_id);
    if let Some(host) = host {
        host.host.fold_run_event(&event).await;
    }
}
