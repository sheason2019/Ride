//! Driving a turn through the stateless agent: render, send `agent::run`,
//! fold the outcome, and compact when the window is full. The streamed events
//! themselves are folded into the document by the journal's event listener.

use super::{AgentRuntimeEvent, Configure, Status};
use super::{journal, media, prompt, session};
use crate::workspace::engine::{Ask, Body, Compaction, Entry};
use ride_std_core::channel::AgentConfigData;

use ride_std_core::types::{BusError, ContentBlock, Prompt as CorePrompt, Role};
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
    let ctx = crate::ride::kernel::ride_network_host::Context::new();
    ride_std_core::frame::call_channel(channel, request, &ctx).await
}

/// Keep the host's live status in step with the status the driver settled.
fn notify_status(agent_id: &str, status: Status) {
    if let Some(host) = crate::onion::agent_host_for(agent_id) {
        host.host.notify_status(status);
    }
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
        notify_status(&agent_id, Status::Idle);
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
            settle_failed(&session, &events, &run_id, &agent_id, err.to_string()).await;
            return;
        }
    };
    // A prompt turn writes what the user said into the document before the
    // model sees it: the history is the single source, and a crash mid-answer
    // must find the turn it was answering. A resume or compaction adds nothing
    // — the repaired history already carries the turn.
    let is_compaction = matches!(queued.ask, Ask::Compaction);
    match &queued.ask {
        Ask::Prompt(content, extra) => {
            let hist = session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .history
                .clone();
            let entry =
                crate::workspace::engine::Entry::new(crate::workspace::engine::Body::Provider(
                    CorePrompt::with_extra(Role::User, content.clone(), extra.clone()),
                ));
            let after = hist.last_id();
            let _ = hist.insert(super::prompt::record(&entry, after)).await;
            let _ = hist.set_state(&Status::Answering);
            // The turn is now a record: the inbox entry it came from can go.
            // Both writes land in one snapshot — a snapshot replaces the file
            // atomically, so a crash leaves the record and the removal both
            // there or both gone, never one without the other.
            let _ = hist.inbox_remove(&queued.id.to_string());
            hist.persisted().await;
            let _ = events.send(AgentRuntimeEvent::Status(Status::Answering));
            notify_status(&agent_id, Status::Answering);
        }
        Ask::Compaction | Ask::Resume => {}
    }

    // A compaction reads the history itself and resolves images only for the
    // prompts it sends; preparing a turn here would be thrown away.
    if is_compaction {
        // A person asked for this fold: it is a fresh budget, not a retry of
        // an overflow that may have been cancelled mid-compaction.
        session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_overflow_compactions();
        compact_and_maybe_continue(
            &session, &configure, &events, &agent_id, &run_id, &data, false,
        )
        .await;
        return;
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
        sink_channel: ride_std_core::channels::WORKSPACE_AGENT_EVENT.to_string(),
        vision: !data.places_images,
        tool_output_sink: Some(ride_std_core::channels::WORKSPACE_TOOL_OUTPUT.to_string()),
    };
    let outcome: AgentRunOutcome =
        match call_bare(ride_std_core::channels::AGENT_RUN, &request).await {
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
            let attempt = session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .note_overflow_compaction();
            if attempt > 2 {
                settle_failed(
                    session,
                    events,
                    run_id,
                    agent_id,
                    "context still exceeds the model window after compaction".into(),
                )
                .await;
                return;
            }
            compact_and_maybe_continue(
                session, configure, events, agent_id, run_id, data, answer_due,
            )
            .await;
        }
        ride_std_core::channel::AgentRunOutcome::Cancelled => {
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.reset_overflow_compactions();
                s.set_run(None);
                s.history.clone()
            };
            settle_cancelled(&hist).await;
            let _ = events.send(AgentRuntimeEvent::Status(Status::Interrupted));
            notify_status(agent_id, Status::Interrupted);
        }
        ride_std_core::channel::AgentRunOutcome::Detached => {
            // A teardown leaves the document saying `answering` for a restart.
            session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_run(None);
        }
        ride_std_core::channel::AgentRunOutcome::Failed { error } => {
            settle_failed(session, events, run_id, agent_id, error.message).await;
        }
        ride_std_core::channel::AgentRunOutcome::Completed { .. } => {
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.reset_overflow_compactions();
                s.set_run(None);
                s.history.clone()
            };
            let _ = hist.set_state(&Status::Idle);
            let _ = hist.reset_recovery_attempts();
            hist.persisted().await;
            let _ = events.send(AgentRuntimeEvent::Status(Status::Idle));
            notify_status(agent_id, Status::Idle);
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
        let entry =
            crate::workspace::engine::Entry::new(crate::workspace::engine::Body::Provider(owed));
        let _ = history
            .insert(super::prompt::record(&entry, history.last_id()))
            .await;
    }
    let notice = crate::workspace::engine::Entry::new(crate::workspace::engine::Body::Notice(
        Notice::Interrupted,
    ));
    let after = history.last_id();
    let _ = history.insert(super::prompt::record(&notice, after)).await;
    let _ = history.set_state(&Status::Interrupted);
    history.persisted().await;
}

/// Run a stateless compaction over the current history and record the summary.
/// The summary is appended as a `Compaction` record naming the tail it keeps;
/// the history library reads from that summary on, so the rows it replaced
/// stay on disk but are no longer sent to a model.
async fn compact_and_maybe_continue(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    agent_id: &str,
    run_id: &str,
    data: &AgentConfigData,
    answer_due: bool,
) {
    use ride_std_core::channel::AgentCompactOutcome;
    let hist = session
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .history
        .clone();

    // Re-read the history: this run has already written its answer and tool
    // results since the entries the run started with were captured.
    let entries = match hist.context().await {
        Ok(context) => prompt::entries(&context),
        Err(_) => Vec::new(),
    };
    // Nothing new to fold (a summary already ended the conversation): skip
    // the request instead of paying for a summary of a summary. Say nothing
    // about compacting — a state write here would only re-ask for a fold.
    if !ride_std_core::engine::any_read(&entries) {
        journal::untrack_run(run_id);
        settle_nothing_to_compact(session, configure, events, agent_id).await;
        return;
    }
    // Only now that a fold is really needed: the document and the live state
    // say compacting, so the crash story and the screen both read it.
    session
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_compacting(true);
    let _ = hist.set_state(&Status::Compacting);
    hist.persisted().await;
    let _ = events.send(AgentRuntimeEvent::Status(Status::Compacting));
    notify_status(agent_id, Status::Compacting);

    let force_whole = session
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .overflow_needs_whole_fold();
    let split = if force_whole {
        // The tail itself overflowed: fold the whole context, keeping none of it.
        super::compaction::TailSplit {
            kept_from: None,
            prefix_message_count: None,
            kept_entry_count: 0,
        }
    } else {
        super::compaction::split_tail(&entries, data.compaction.context_window, answer_due)
    };
    let request = compact_request(configure, agent_id, run_id, data, &entries, &split).await;
    let outcome: AgentCompactOutcome =
        match call_bare(ride_std_core::channels::AGENT_COMPACT, &request).await {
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
            settle_compacted(
                session, configure, events, agent_id, answer_due, &entries, &split, summary, usage,
            )
            .await;
        }
        AgentCompactOutcome::Cancelled => {
            // A person stopped the compaction: settle the interruption.
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.reset_overflow_compactions();
                s.set_run(None);
                s.history.clone()
            };
            settle_cancelled(&hist).await;
            let _ = events.send(AgentRuntimeEvent::Status(Status::Interrupted));
            notify_status(agent_id, Status::Interrupted);
        }
        AgentCompactOutcome::Detached => {
            // A teardown leaves the document saying `compacting` for a restart.
            session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_run(None);
        }
        AgentCompactOutcome::Failed { error } => {
            settle_failed(session, events, run_id, agent_id, error.message).await;
        }
    }
}

/// A compaction asked of a conversation that already holds nothing but its
/// last summary: there is nothing to fold, so it goes back to rest and lets a
/// queued turn run.
async fn settle_nothing_to_compact(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    agent_id: &str,
) {
    // The run flag stays set until the document says the compaction is over:
    // releasing it first would let a new turn start over a dying run.
    let hist = {
        session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .history
            .clone()
    };
    let _ = hist.set_state(&Status::Idle);
    hist.persisted().await;
    let _ = events.send(AgentRuntimeEvent::Status(Status::Idle));
    notify_status(agent_id, Status::Idle);
    let more = {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        s.set_run(None);
        s.has_queued()
    };
    if more {
        spawn_drive(
            session.clone(),
            configure.clone(),
            events.clone(),
            agent_id.to_string(),
        );
    }
}

/// The compaction request: the context exactly as the turn sends it, the model
/// at the effort this one accepts, and the tail it should keep.
async fn compact_request(
    configure: &Configure,
    agent_id: &str,
    run_id: &str,
    data: &AgentConfigData,
    entries: &[Entry],
    split: &super::compaction::TailSplit,
) -> ride_std_core::channel::AgentCompactRequest {
    let resolve = configure.image_resolver();
    let place = data.places_images.then(|| configure.image_placer());
    let prompts = media::prepare_prompts(
        entries,
        data.system_prompt.as_deref(),
        Some(&resolve),
        place.as_ref(),
    )
    .await;
    let mut model = data.model.clone();
    model.effort = data.compaction.effort;
    ride_std_core::channel::AgentCompactRequest {
        run_id: run_id.to_string(),
        session_id: agent_id.to_string(),
        provider: data.provider.clone(),
        model,
        prompts,
        prefix_message_count: split.prefix_message_count,
        tools: data.tool_specs.clone(),
        instructions: super::compaction::compaction_instructions(
            &data.compaction.instructions,
            split.kept_entry_count,
        ),
        context_window: data.compaction.context_window,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the settled summary writes several distinct document transitions, each needing what the compaction read"
)]
async fn settle_compacted(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    agent_id: &str,
    answer_due: bool,
    entries: &[Entry],
    split: &super::compaction::TailSplit,
    mut summary: Vec<ContentBlock>,
    usage: ride_std_core::types::Usage,
) {
    // The facts the model should not have to infer, appended where they read
    // as part of the hand-off.
    if let Some(facts) = super::compaction::extract_facts_appendix(entries) {
        match summary.last_mut() {
            Some(ContentBlock::Text { text }) => {
                text.push_str("\n\n");
                text.push_str(&facts);
            }
            _ => summary.push(ContentBlock::Text { text: facts }),
        }
    }
    // Optional bundles that own tools or sub-agents contribute their own facts
    // through the extension hook; with none mounted, this is a no-op.
    let contributed =
        crate::ext_host::compaction_facts(&ride_std_core::types::CompactionFactsFrame {
            agent_id: agent_id.to_string(),
            entries: entries
                .iter()
                .filter_map(ride_std_core::engine::render)
                .collect(),
            facts: Vec::new(),
        })
        .await;
    if !contributed.is_empty() {
        let text = contributed.join("\n");
        match summary.last_mut() {
            Some(ContentBlock::Text { text: tail }) => {
                tail.push_str("\n\n");
                tail.push_str(&text);
            }
            _ => summary.push(ContentBlock::Text { text }),
        }
    }
    // The run flag stays set until the summary is on disk: releasing it first
    // would let a new turn write a message ahead of the summary and lose it
    // to the compaction that follows.
    let hist = {
        session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .history
            .clone()
    };
    let mut entry = Entry::new(Body::Compaction(Compaction {
        content: summary,
        kept_from: split.kept_from,
    }));
    entry.usage = (!usage.is_empty()).then_some(usage);
    // Append, never rewrite: the summary is a new head.
    let _ = hist.insert(prompt::record(&entry, hist.last_id())).await;
    let _ = hist.persisted().await;
    let _ = hist.set_state(&Status::Idle);
    let _ = hist.reset_recovery_attempts();
    // The window is no longer full: a count from before the fold would say it
    // still is until the next round starts.
    if let Some(host) = crate::onion::agent_host_for(agent_id) {
        host.host.clear_context();
    }
    let _ = events.send(AgentRuntimeEvent::Status(Status::Idle));
    notify_status(agent_id, Status::Idle);
    // A full window that still owes a reply queues a resume turn; a turn that
    // arrived while folding is already in the queue.
    if answer_due {
        let _ = session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .enqueue(Ask::Resume, None, false);
    }
    let more = {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        s.set_run(None);
        answer_due || s.has_queued()
    };
    if more {
        spawn_drive(
            session.clone(),
            configure.clone(),
            events.clone(),
            agent_id.to_string(),
        );
    }
}

async fn settle_failed(
    session: &Arc<std::sync::Mutex<session::Session>>,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    run_id: &str,
    agent_id: &str,
    message: String,
) {
    journal::untrack_run(run_id);
    let hist = {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        s.reset_overflow_compactions();
        s.set_run(None);
        s.history.clone()
    };
    let after = hist.last_id();
    let notice = crate::workspace::engine::Entry::new(crate::workspace::engine::Body::Notice(
        crate::workspace::engine::Notice::Failed {
            message: message.clone(),
        },
    ));
    let _ = hist.insert(super::prompt::record(&notice, after)).await;
    let _ = hist.set_state(&Status::Failed(message.clone()));
    hist.persisted().await;
    let _ = events.send(AgentRuntimeEvent::Status(Status::Failed(message.clone())));
    notify_status(agent_id, Status::Failed(message));
}
