//! Where a turn's events land: the fold task takes [`FoldItem`]s off its queue
//! and [`RuntimeHost`] writes them into the document in order, stamping the
//! moments as it goes. Streamed tool output joins the same queue, so an
//! increment lands after the events the run queued before it.

use super::AgentRuntimeEvent;
use crate::doc::engine::{Body, Compaction, Entry, State};
use crate::doc::status::Status;
use crate::engine::Event;
use crate::media::Media;
use crate::persist::History;
use crate::ride::std_provider::types::{
    ContentBlock, Prompt, PromptDelta, Role, ToolResult, ToolResultBlock, Usage,
};
use crate::store::{AGENT, Store};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

/// A dispatched call's streamed output, folded into the record it answers.
pub(crate) const TOOL_OUTPUT: &str = "ride-std::workspace::tool-output";

static AGENT_FOLDS: LazyLock<Mutex<HashMap<String, mpsc::UnboundedSender<FoldItem>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn register_fold(agent_id: &str, sender: mpsc::UnboundedSender<FoldItem>) {
    AGENT_FOLDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(agent_id.to_string(), sender);
}

pub(crate) fn drop_fold(agent_id: &str) {
    AGENT_FOLDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(agent_id);
}

pub(crate) async fn tool_output(request: &[u8]) {
    use crate::ride::std_workspace::ext::{ToolOutputDelta, ToolOutputEvent};
    let Ok(event) = serde_json::from_slice::<ToolOutputEvent>(request) else {
        return;
    };
    let fold = AGENT_FOLDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&event.agent_id)
        .cloned();
    if let Some(fold) = fold {
        let chunk = match &event.delta {
            ToolOutputDelta::Stdout(chunk) | ToolOutputDelta::Stderr(chunk) => chunk,
        };
        let _ = fold.send(FoldItem::ToolOutput {
            call_id: event.call_id,
            chunk: chunk.clone(),
        });
    }
}

/// What the driver's fold task consumes, in the order the run queued it.
pub(crate) enum FoldItem {
    Event(Event),
    /// An increment of a running tool's output (`ride-std::workspace::tool-output`).
    ToolOutput {
        call_id: String,
        chunk: String,
    },
    /// Answered when everything queued before it is in the document.
    Barrier(tokio::sync::oneshot::Sender<()>),
}

/// The one thought this round produced, with the moments the fold gave it.
/// A new assistant record starts a new round with no thought.
struct Round {
    thinking: Option<(
        chrono::DateTime<chrono::Utc>,
        Option<chrono::DateTime<chrono::Utc>>,
    )>,
}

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
    /// The assistant record the current round writes. Each round opens a new
    /// one; `AssistantDone` rewrites the record its own `AssistantStart` made.
    pub(crate) writing_id: std::sync::Arc<Mutex<Option<Uuid>>>,
    /// call id -> the history record a tool's `ToolStart` opened. A `ToolDone`
    /// rewrites that exact record rather than whatever happens to be last:
    /// several tools can be in flight at once now that a model's calls run
    /// concurrently.
    pub(crate) tool_entries: std::sync::Arc<Mutex<std::collections::HashMap<String, Uuid>>>,
    /// The agent's media, where a tool result's inline images go before the
    /// record that carries them is written.
    pub(crate) media: Media,
    /// The agent's own directory and row, so a settled turn refreshes the
    /// summary a listing reads without opening the snapshot.
    pub(crate) store: Store,
    pub(crate) home: std::path::PathBuf,
}

impl RuntimeHost {
    /// Fold one queued event into the document. A write commits the document
    /// and wakes the background writer; the turn's own ends — its outcome, a
    /// stop — flush the snapshot, so no event on the queue waits on a
    /// whole-conversation write.
    async fn fold_event(&self, event: Event, round: &mut Round) {
        match event {
            Event::AssistantStart => {
                let mut entry =
                    Entry::new(Body::Provider(Prompt::new(Role::Assistant, Vec::new())));
                // Each round of a multi-round run is its own record. Reusing
                // the previous one would make the second round rewrite the first.
                entry.id = Uuid::now_v7();
                *self.writing_id.lock().unwrap_or_else(|e| e.into_inner()) = Some(entry.id);
                entry.at = chrono::Utc::now();
                entry.state = State::Writing;
                round.thinking = None;
                let _ = self.history.insert(entry).await;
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
            Event::Delta(delta) => {
                if let PromptDelta::Usage(count) = delta {
                    // Only this round's usage, reset at AssistantStart — never
                    // merged onto the previous round's number.
                    let usage = {
                        let mut u = self
                            .writing
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                            .unwrap_or(Usage::ZERO);
                        u.merge(count);
                        u
                    };
                    *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = Some(usage);
                    *self.context.lock().unwrap_or_else(|e| e.into_inner()) = Some(usage);
                    let _ = self.changes.send(self.agent_id.clone());
                } else {
                    let _ = self.history.draft_apply(&delta).await;
                }
            }
            Event::ThinkingStarted => {
                let started = chrono::Utc::now();
                round.thinking = Some((started, None));
                let _ = self.history.draft_thinking(Some(started), None).await;
            }
            Event::ThinkingEnded => {
                if let Some((started, _)) = round.thinking {
                    let ended = chrono::Utc::now();
                    round.thinking = Some((started, Some(ended)));
                    let _ = self
                        .history
                        .draft_thinking(Some(started), Some(ended))
                        .await;
                }
            }
            Event::AssistantDone(crate::engine::Answer { content, usage }) => {
                let Some(id) = *self.writing_id.lock().unwrap_or_else(|e| e.into_inner()) else {
                    return;
                };
                let Some(mut head) = self.history.entry_by_id(id).await else {
                    return;
                };
                if let Body::Provider(prompt) = &mut head.body {
                    prompt.content = content;
                }
                head.state = State::Done;
                head.usage = usage.counted().then_some(usage);
                let (thinking_started_at, thinking_ended_at) = match round.thinking {
                    Some((started, ended)) => (Some(started), ended),
                    None => (None, None),
                };
                head.thinking_started_at = thinking_started_at;
                head.thinking_ended_at = thinking_ended_at;
                let _ = self.history.rewrite(&head).await;
                let _ = self.history.draft_end().await;
                *self.context.lock().unwrap_or_else(|e| e.into_inner()) = Some(usage);
                *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.remember_summary().await;
                let _ = self.changes.send(self.agent_id.clone());
            }
            Event::ToolStart(call) => {
                let result = ToolResult {
                    tool_use_id: call.id.clone(),
                    name: call.name.clone(),
                    content: Vec::new(),
                    is_error: false,
                    started_at: Some(chrono::Utc::now().to_rfc3339()),
                    ended_at: None,
                };
                let mut entry = Entry::new(Body::Provider(Prompt::tool_results(vec![result])));
                entry.state = State::Writing;
                let entry_id = entry.id;
                let _ = self.history.insert(entry).await;
                self.tool_entries
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(call.id.clone(), entry_id);
                let _ = self.changes.send(self.agent_id.clone());
            }
            Event::ToolDone(result) => self.fold_tool_done(result).await,
            Event::Compacted(_) => unreachable!("FoldState::fold intercepts Event::Compacted"),
        }
    }

    /// Close the record a finished call opened: keep its start, stamp the end,
    /// externalise any images and settle the row.
    async fn fold_tool_done(&self, result: ToolResult) {
        let id = self
            .tool_entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&result.tool_use_id);
        let Some(id) = id else {
            return;
        };
        let Some(mut entry) = self.history.entry_by_id(id).await else {
            return;
        };
        // The call began at the `ToolStart` record's moment, which the loop no
        // longer knows. Keep that stamp and close the clock here.
        let started_at = match &entry.body {
            Body::Provider(prompt) => match prompt.content.first() {
                Some(ContentBlock::ToolResult(kept)) => kept.started_at.clone(),
                _ => None,
            },
            _ => None,
        };
        let mut result = result;
        result.started_at = started_at;
        result.ended_at = Some(chrono::Utc::now().to_rfc3339());
        // An external module can hand back inline image bytes. Write them to
        // the media store and keep only the `asset:` handle: `normalize_content`
        // does the opposite — it decodes handles back into Base64 for the model
        // — and must never run on the way into the shared document, or the
        // snapshot balloons.
        let blocks: Vec<ContentBlock> = result
            .content
            .into_iter()
            .map(|block| match block {
                ToolResultBlock::Text(text) => ContentBlock::Text(text),
                ToolResultBlock::Image(source) => ContentBlock::Image(source),
            })
            .collect();
        result.content = self
            .media
            .externalize(&self.agent_id, blocks)
            .await
            .into_iter()
            .filter_map(|block| match block {
                ContentBlock::Text(text) => Some(ToolResultBlock::Text(text)),
                ContentBlock::Image(source) => Some(ToolResultBlock::Image(source)),
                _ => None,
            })
            .collect();
        entry.body = Body::Provider(Prompt::tool_results(vec![result]));
        entry.state = State::Done;
        let _ = self.history.rewrite(&entry).await;
        self.remember_summary().await;
        let _ = self.changes.send(self.agent_id.clone());
    }

    /// Fold one streamed increment of a running tool into its open record.
    pub(crate) async fn fold_output(&self, call_id: &str, chunk: &str) {
        let _ = self.history.draft_output(call_id, chunk).await;
    }

    /// Refresh the agent row's cached summary when a turn settles. A listing
    /// then reads `agent.json` instead of opening every snapshot to count the
    /// spend and find the last activity.
    async fn remember_summary(&self) {
        let spent = self.history.spent().await;
        let last_active_at = self
            .history
            .last_created_at()
            .await
            .map(|at| at.to_rfc3339());
        let _ = self
            .store
            .modify(
                &self.home.join(AGENT),
                |record: &mut crate::doc::AgentRecord| {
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

/// Write everything the run queued, in order, until every sender is gone. A
/// barrier answers once the items ahead of it are in the document.
pub(crate) async fn fold_events(
    host: RuntimeHost,
    history_ids: Vec<Uuid>,
    mut items: mpsc::UnboundedReceiver<FoldItem>,
) {
    let mut state = FoldState {
        host,
        history_ids,
        run_ids: Vec::new(),
        tool_done: false,
        round: Round { thinking: None },
    };
    while let Some(item) = items.recv().await {
        match item {
            FoldItem::Event(event) => state.fold(event).await,
            FoldItem::ToolOutput { call_id, chunk } => {
                state.host.fold_output(&call_id, &chunk).await
            }
            FoldItem::Barrier(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// What a run last said its status was: what a reader falls back to when
/// the document says nothing yet. Shared between the runtime and the host
/// its frames arrive at.
pub(crate) type LiveStatus = std::sync::Arc<Mutex<Status>>;

/// What a run last counted of the history: what `context` reads.
pub(crate) type LiveContext =
    std::sync::Arc<Mutex<Option<crate::ride::std_provider::types::Usage>>>;

/// The fold task's own state. A tail index from the loop is an index into the
/// non-system messages the run read: first the entries the driver rendered,
/// then the messages the run itself wrote. Each of those has a record id here,
/// so a fold can name where the kept tail starts in the document.
struct FoldState {
    host: RuntimeHost,
    history_ids: Vec<Uuid>,
    run_ids: Vec<Uuid>,
    /// The previous event was a `ToolDone`: the first call of a round opens
    /// the one record holding all of that round's results.
    tool_done: bool,
    round: Round,
}

impl FoldState {
    fn record_of(&self, at: usize) -> Option<Uuid> {
        self.history_ids.get(at).copied().or_else(|| {
            at.checked_sub(self.history_ids.len())
                .and_then(|at| self.run_ids.get(at))
                .copied()
        })
    }

    async fn fold(&mut self, event: Event) {
        match event {
            Event::Compacted(crate::engine::Fold {
                summary,
                usage,
                kept_from,
            }) => self.fold_compacted(summary, usage, kept_from).await,
            other => {
                // Remember the record before the host rewrites/removes it.
                let (assistant, id) = match &other {
                    Event::AssistantDone(..) => (
                        true,
                        *self
                            .host
                            .writing_id
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()),
                    ),
                    Event::ToolDone(result) => (
                        false,
                        self.host
                            .tool_entries
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&result.tool_use_id)
                            .copied(),
                    ),
                    _ => (false, None),
                };
                self.host.fold_event(other, &mut self.round).await;
                if let Some(id) = id {
                    if assistant {
                        self.run_ids.push(id);
                        self.tool_done = false;
                    } else {
                        if !self.tool_done {
                            self.run_ids.push(id);
                        }
                        self.tool_done = true;
                    }
                }
            }
        }
    }

    /// The fold the loop made of its own list: append the summary as a
    /// `Compaction` record, naming where the kept tail starts. The run's end
    /// flushes, so a snapshot can never hold a later record without it.
    async fn fold_compacted(
        &mut self,
        summary: Vec<ContentBlock>,
        usage: Usage,
        kept_from: Option<usize>,
    ) {
        let entries = self.host.history.context().await.unwrap_or_default();
        let content =
            super::compaction::summary_with_facts(&self.host.agent_id, &entries, summary).await;
        let kept_from = kept_from.and_then(|at| self.record_of(at));
        let mut entry = Entry::new(Body::Compaction(Compaction { content, kept_from }));
        entry.usage = usage.counted().then_some(usage);
        let _ = self.host.history.insert(entry).await;
        self.host.clear_context();
        let _ = self.host.changes.send(self.host.agent_id.clone());
    }
}
