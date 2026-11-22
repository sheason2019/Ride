//! Driving a turn through the stateless agent: render, send `agent::run`,
//! fold the outcome, and compact when the window is full. The streamed events
//! themselves are folded into the document by the journal's event listener.

use super::{AgentRuntimeEvent, Configure, Status};
use super::{journal, media, prompt, session};
use crate::workspace::engine::{Ask, Body, Compaction, Entry};
use ride_std_core::channel::AgentConfigData;

use ride_std_core::engine::render_with_sender;
use ride_std_core::types::{BusError, Prompt as CorePrompt, Role};
use std::sync::Arc;
use tokio::sync::broadcast;
use uuid::Uuid;

/// One request/response frame in the shared bare-JSON protocol: the request
/// as JSON under `frame`, the reply under `response`, a `BusError` under
/// `error`. This is the shape every module now speaks.
pub(crate) async fn call_bare<T: serde::de::DeserializeOwned>(
    channel: &str,
    request: &impl serde::Serialize,
) -> Result<T, BusError> {
    let bytes = serde_json::to_vec(request).map_err(|err| BusError::internal(err.to_string()))?;
    let ctx = crate::ride::kernel::ride_network_host::Context::new();
    ctx.set_value("frame", bytes.as_slice());
    crate::ride::kernel::ride_network_host::emit(channel.to_string(), &ctx)
        .await
        .map_err(|err| BusError::new("bus_refused", err))?;
    if let Some(err) = ctx.get_value("error") {
        return Err(serde_json::from_slice(&err).map_err(|e| BusError::internal(e.to_string()))?);
    }
    let raw = ctx
        .get_value("response")
        .ok_or_else(|| BusError::internal(format!("`{channel}` wrote no response")))?;
    serde_json::from_slice(&raw).map_err(|e| BusError::internal(e.to_string()))
}

/// Drive one queued turn through the stateless agent. The session keeps the
/// queue; this function renders the turn, sends `agent::run`, and settles what
/// the run decides. Streamed events are folded into the document by the
/// journal's `agent-event` listener; this function only handles the outcome.
/// Atomically claim the session for a new run and spawn its driver. Checking
/// `running` outside the lock lets two quick messages start two drivers on the
/// same session; claiming the run id inside the lock closes that window.
pub(crate) fn spawn_drive(
    session: Arc<std::sync::Mutex<session::Session>>,
    configure: Configure,
    events: broadcast::Sender<AgentRuntimeEvent>,
    agent_id: String,
) {
    let run_id = Uuid::now_v7().to_string();
    {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        if s.running() {
            return;
        }
        s.set_run(Some(run_id.clone()));
    }
    crate::platform::rt::spawn(async move {
        drive(session, configure, events, agent_id, run_id).await;
    });
}

pub(crate) async fn drive(
    session: Arc<std::sync::Mutex<session::Session>>,
    configure: Configure,
    events: broadcast::Sender<AgentRuntimeEvent>,
    agent_id: String,
    run_id: String,
) {
    // Take the next turn to answer.
    let queued = {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        s.take_next()
    };
    let Some(queued) = queued else {
        let hist = {
            let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
            s.set_run(None);
            s.history.clone()
        };
        let _ = hist.set_state(&Status::Idle);
        hist.persisted().await;
        let _ = events.send(AgentRuntimeEvent::Status(Status::Idle));
        return;
    };
    // A watcher (notably a parent agent waiting for this sub-agent's report)
    // needs the take-in before it accepts the ending status.
    let _ = events.send(AgentRuntimeEvent::TookIn(queued.id.to_string()));
    {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        s.set_run(Some(run_id.clone()));
        journal::track_run(&run_id, &agent_id);
    }

    let data = match configure.config_data().await {
        Ok(data) => data,
        Err(err) => {
            settle_failed(&session, &events, &run_id, err.to_string()).await;
            return;
        }
    };
    // A prompt turn writes what the user said into the document before the
    // model sees it: the history is the single source, and a crash mid-answer
    // must find the turn it was answering. A resume or compaction adds nothing
    // — the repaired history already carries the turn.
    let mut is_compaction = false;
    match &queued.ask {
        Ask::Prompt(content, sender) => {
            let hist = session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .history
                .clone();
            let entry = crate::workspace::engine::Entry::new(
                crate::workspace::engine::Body::Provider(CorePrompt::new(
                    Role::User,
                    content.clone(),
                )),
                sender.clone(),
            );
            let after = {
                let ctx = hist.context().await.unwrap_or_default();
                ctx.last().map(|m| m.id)
            };
            let _ = hist.insert(super::prompt::record(&entry, after)).await;
            let _ = hist.set_state(&Status::Answering);
            hist.persisted().await;
            // The turn is now a record: the inbox entry it came from can go.
            // Removing it only after the write keeps a crash from losing both.
            let _ = hist.inbox_remove(&queued.id.to_string()).await;
            hist.persisted().await;
            let _ = events.send(AgentRuntimeEvent::Status(Status::Answering));
        }
        Ask::Compaction => is_compaction = true,
        Ask::Resume => {}
    }

    let entries = {
        let hist = session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .history
            .clone();
        match hist.context().await {
            Ok(c) => prompt::entries(&c),
            Err(_) => Vec::new(),
        }
    };
    let resolve = configure.image_resolver();
    let place = data.places_images.then(|| configure.image_placer());
    let messages = media::prepare_prompts(
        &entries,
        data.system_prompt.as_deref(),
        Some(&resolve),
        place.as_ref(),
    )
    .await;

    if is_compaction {
        compact_and_maybe_continue(
            &session, &configure, &events, &agent_id, &run_id, &data, false,
        )
        .await;
        return;
    }

    use ride_std_core::channel::{AgentRunOutcome, AgentRunRequest};
    let request = AgentRunRequest {
        run_id: run_id.clone(),
        session_id: agent_id.clone(),
        provider: data.provider.clone(),
        model: data.model.clone(),
        system_prompt: None, // rendered into messages already
        messages,
        tools: data.tool_specs.clone(),
        context_window: data.compaction.context_window,
        sink_channel: "ride-std::workspace::agent-event".to_string(),
    };
    let outcome: AgentRunOutcome = match call_bare("ride-std::agent::run", &request).await {
        Ok(outcome) => outcome,
        Err(_) => {
            // The agent did not answer — a teardown took it with the process.
            // Leave the document saying `answering` so a restart resumes this
            // turn; a stop is not ours to write.
            journal::untrack_run(&run_id);
            session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_run(None);
            return;
        }
    };
    journal::untrack_run(&run_id);
    settle_outcome(
        &session, &configure, &events, &agent_id, &run_id, &data, outcome,
    )
    .await;
}

#[allow(
    clippy::too_many_arguments,
    reason = "the outcome decides several distinct document transitions, each needing the host it writes to"
)]
async fn settle_outcome(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    agent_id: &str,
    run_id: &str,
    data: &AgentConfigData,
    outcome: ride_std_core::channel::AgentRunOutcome,
) {
    journal::untrack_run(run_id);
    match outcome {
        ride_std_core::channel::AgentRunOutcome::NeedsCompaction { answer_due, .. } => {
            compact_and_maybe_continue(
                session, configure, events, agent_id, run_id, data, answer_due,
            )
            .await;
        }
        ride_std_core::channel::AgentRunOutcome::Cancelled => {
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.set_run(None);
                s.history.clone()
            };
            settle_cancelled(&hist).await;
            let _ = events.send(AgentRuntimeEvent::Status(Status::Interrupted));
        }
        ride_std_core::channel::AgentRunOutcome::Detached => {
            // A teardown leaves the document saying `answering` for a restart.
            session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_run(None);
        }
        ride_std_core::channel::AgentRunOutcome::Failed { error } => {
            settle_failed(session, events, run_id, error.message).await;
        }
        ride_std_core::channel::AgentRunOutcome::Completed { .. } => {
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.set_run(None);
                s.history.clone()
            };
            let _ = hist.set_state(&Status::Idle);
            let _ = hist.reset_recovery_attempts();
            hist.persisted().await;
            let _ = events.send(AgentRuntimeEvent::Status(Status::Idle));
            // Another turn may have queued behind this one while it ran.
            let more = session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .has_queued();
            if more {
                spawn_drive(
                    session.clone(),
                    configure.clone(),
                    events.clone(),
                    agent_id.to_string(),
                );
            }
        }
    }
}

/// Settle a stopped run's document: cut what was being written, answer the
/// calls the round never reached, and note the interruption.
async fn settle_cancelled(history: &super::History) {
    use ride_std_core::engine::{Notice, State, UNANSWERED};
    let entries = {
        let ctx = history.context().await.unwrap_or_default();
        super::prompt::entries(&ctx)
    };
    if let Some(mut cut) = entries
        .into_iter()
        .rev()
        .find(|e| e.state == State::Writing)
    {
        if cut.thinking_started_at.is_some() && cut.thinking_ended_at.is_none() {
            cut.thinking_ended_at = Some(chrono::Utc::now());
        }
        // A call the stop caught mid-flight keeps what it printed and is
        // marked errored, so a reader never sees it as a clean, empty answer.
        if matches!(&cut.body, Body::Provider(p) if p.role == ride_std_core::types::Role::ToolResult)
        {
            let result = ride_std_core::engine::interrupted(&cut);
            cut.body = Body::Provider(ride_std_core::types::Prompt::tool_results(vec![result]));
        }
        cut.state = State::Cut;
        let _ = history.rewrite(super::prompt::record(&cut, None)).await;
    }
    let entries = {
        let ctx = history.context().await.unwrap_or_default();
        super::prompt::entries(&ctx)
    };
    if let Some(owed) = ride_std_core::engine::owed_after_tool_results(&entries, UNANSWERED) {
        let after = {
            let ctx = history.context().await.unwrap_or_default();
            ctx.last().map(|m| m.id)
        };
        let entry = crate::workspace::engine::Entry::new(
            crate::workspace::engine::Body::Provider(owed),
            None,
        );
        let _ = history.insert(super::prompt::record(&entry, after)).await;
    }
    let notice = crate::workspace::engine::Entry::new(
        crate::workspace::engine::Body::Notice(Notice::Interrupted),
        None,
    );
    let after = {
        let ctx = history.context().await.unwrap_or_default();
        ctx.last().map(|m| m.id)
    };
    let _ = history.insert(super::prompt::record(&notice, after)).await;
    let _ = history.set_state(&Status::Interrupted);
    history.persisted().await;
}

/// Run a stateless compaction over the current history and record the summary.
/// The summary is appended as a `Compaction` record; the history library reads
/// every turn from the last compaction on, so the older rows stay on disk but
/// are no longer sent to a model.
async fn compact_and_maybe_continue(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    agent_id: &str,
    run_id: &str,
    data: &AgentConfigData,
    answer_due: bool,
) {
    use ride_std_core::channel::{AgentCompactOutcome, AgentCompactRequest, CompactRecord};
    // Say the compaction is underway before the request goes out: a crash
    // mid-fold must be read on boot as a compaction to resume, and the screen
    // must show the spinning state while the model folds.
    {
        let hist = session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .history
            .clone();
        let _ = hist.set_state(&Status::Compacting);
        hist.persisted().await;
        let _ = events.send(AgentRuntimeEvent::Status(Status::Compacting));
    }

    // Re-read the history: this run has already written its answer and tool
    // results since the entries the run started with were captured.
    let entries = {
        let hist = session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .history
            .clone();
        match hist.context().await {
            Ok(c) => prompt::entries(&c),
            Err(_) => Vec::new(),
        }
    };
    let records: Vec<CompactRecord> = entries
        .iter()
        .filter_map(|entry| {
            let prompt = render_with_sender(entry)?;
            Some(CompactRecord {
                id: entry.id.to_string(),
                at: entry.at,
                is_checkpoint: matches!(entry.body, Body::Compaction(_)),
                prompt,
            })
        })
        .collect();
    let request = AgentCompactRequest {
        run_id: run_id.to_string(),
        session_id: agent_id.to_string(),
        provider: data.provider.clone(),
        model: data.model.clone(),
        system_prompt: data.system_prompt.clone(),
        tools: data.tool_specs.clone(),
        instructions: data.compaction.instructions.clone(),
        context_window: data.compaction.context_window,
        records,
    };
    let outcome: AgentCompactOutcome = match call_bare("ride-std::agent::compact", &request).await {
        Ok(outcome) => outcome,
        Err(_) => {
            // A teardown mid-compaction: leave the document for a restart.
            journal::untrack_run(run_id);
            session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_run(None);
            return;
        }
    };
    journal::untrack_run(run_id);
    match outcome {
        AgentCompactOutcome::Compacted { summary, usage } => {
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.set_run(None);
                s.history.clone()
            };
            let mut entry = Entry::new(Body::Compaction(Compaction { content: summary }), None);
            entry.usage = (!usage.is_empty()).then_some(usage);
            let after = {
                let ctx = hist.context().await.unwrap_or_default();
                ctx.last().map(|m| m.id)
            };
            // Append, never rewrite: the summary is a new head.
            let _ = hist.insert(prompt::record(&entry, after)).await;
            let _ = hist.persisted().await;
            let _ = hist.set_state(&Status::Idle);
            let _ = hist.reset_recovery_attempts();
            let _ = events.send(AgentRuntimeEvent::Status(Status::Idle));
            // A full window that still owes a reply queues a resume turn; a
            // turn that arrived while folding is already in the queue.
            if answer_due {
                let _ = session.lock().unwrap_or_else(|e| e.into_inner()).enqueue(
                    Ask::Resume,
                    None,
                    false,
                );
            }
            let more = answer_due
                || session
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .has_queued();
            if more {
                spawn_drive(
                    session.clone(),
                    configure.clone(),
                    events.clone(),
                    agent_id.to_string(),
                );
            }
        }
        AgentCompactOutcome::Cancelled => {
            // A person stopped the compaction: settle the interruption.
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.set_run(None);
                s.history.clone()
            };
            settle_cancelled(&hist).await;
            let _ = events.send(AgentRuntimeEvent::Status(Status::Interrupted));
        }
        AgentCompactOutcome::Detached => {
            // A teardown leaves the document saying `compacting` for a restart.
            session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_run(None);
        }
        AgentCompactOutcome::Failed { error } => {
            settle_failed(session, events, run_id, error.message).await;
        }
    }
}

async fn settle_failed(
    session: &Arc<std::sync::Mutex<session::Session>>,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    run_id: &str,
    message: String,
) {
    journal::untrack_run(run_id);
    let hist = {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        s.set_run(None);
        s.history.clone()
    };
    let after = {
        let ctx = hist.context().await.unwrap_or_default();
        ctx.last().map(|m| m.id)
    };
    let notice = crate::workspace::engine::Entry::new(
        crate::workspace::engine::Body::Notice(crate::workspace::engine::Notice::Failed {
            message: message.clone(),
        }),
        None,
    );
    let _ = hist.insert(super::prompt::record(&notice, after)).await;
    let _ = hist.set_state(&Status::Failed(message.clone()));
    hist.persisted().await;
    let _ = events.send(AgentRuntimeEvent::Status(Status::Failed(message)));
}
