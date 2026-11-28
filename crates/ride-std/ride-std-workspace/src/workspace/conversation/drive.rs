//! Driving a turn through the agent module: render, send one `run` frame, fold
//! the events it reports in order and settle the outcome. An overflowing
//! window is folded by the loop over its own prompt list, so a run goes on
//! without resting; the only compaction left here is the one a person asks for
//! with `/compact`. The loop's events arrive on this instance's sink; this
//! module owns the fold task that writes them into the document, and waits for
//! it before settling the run.

use super::{AgentRuntimeEvent, Configure, Status};
use super::{agent_wire, config::AgentConfigData, media, prompt, session};
use crate::ride::std_protocol::agent::{
    AgentCompactOutcome, AgentCompactRequest, AgentFold, AgentRunOutcome, AgentRunRequest,
};
use crate::workspace::engine::{Ask, Body, Compaction, Entry};

use ride_std_conversation::wit::ride::std_protocol::types::{
    ContentBlock, Prompt as CorePrompt, Role,
};
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

/// Keep the host's live status in step with the status the driver settled.
fn notify_status(agent_id: &str, status: Status) {
    if let Some(host) = crate::onion::agent_host_for(agent_id) {
        host.host.notify_status(status);
    }
}

/// Drive one queued turn through the in-process agent loop. The session keeps the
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
    drop(wit_bindgen::rt::async_support::spawn_local(async move {
        drive(session, configure, events, agent_id, run_id).await;
    }));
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
    }

    let data = match configure.config_data().await {
        Ok(data) => data,
        Err(err) => {
            settle_failed(&session, &events, &agent_id, err.to_string()).await;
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
        compact_history(&session, &configure, &events, &agent_id, &run_id, &data).await;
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
    let ids = rendered_ids(&entries);
    let resolve = configure.image_resolver();
    let place = data.places_images.then(|| configure.image_placer());
    let messages = media::prepare_prompts(
        &entries,
        data.system_prompt.as_deref(),
        Some(&resolve),
        place.as_ref(),
    )
    .await;

    let request = AgentRunRequest {
        run_id: run_id.clone(),
        agent_id: agent_id.clone(),
        provider: data.provider.clone(),
        model: data.model.clone(),
        messages,
        tools: data.tool_specs.clone(),
        compaction: crate::ride::std_protocol::agent::AgentCompactionConfig {
            instructions: data.compaction.instructions.clone(),
            context_window: data.compaction.context_window,
            effort: data.compaction.effort,
        },
        vision: !data.places_images,
        subagent: data.subagent,
        sink_channel: "ride-std::workspace::agent-event".to_string(),
        tool_output_sink: Some("ride-std::workspace::tool-output".to_string()),
    };
    // The loop is in another wasm now: its events arrive here by run id, so
    // the run must be tracked before the call can emit its first step.
    crate::onion::track_run(&run_id, &agent_id);
    let Some(host) = crate::onion::agent_host_for(&agent_id).map(|held| held.host) else {
        // No host means this instance was torn down mid-turn. Leave the
        // document saying `answering`: the successor's first open resumes it.
        crate::onion::untrack_run(&run_id);
        session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_run(None);
        return;
    };
    let (folds, folded) = mpsc::unbounded_channel::<super::journal::FoldItem>();
    drop(wit_bindgen::rt::async_support::spawn_local(
        super::journal::fold_events(host, ids, folded),
    ));
    crate::onion::register_fold(&agent_id, folds.clone());
    let outcome = match agent_wire::run(&request).await {
        Ok(outcome) => outcome,
        // The agent module went away without answering — its teardown cancels
        // the call. Leave the document saying it is still answering: this
        // instance resumes the turn itself, under the breaker, unless it is
        // retiring too. A stop is not ours to write.
        Err(_) => AgentRunOutcome::Detached,
    };
    // Everything the loop emitted is in the document before anything is
    // settled on it — including a streamed tool increment that arrived during
    // a call. Late events after this point find no run and are dropped.
    let (done, waited) = tokio::sync::oneshot::channel();
    let _ = folds.send(super::journal::FoldItem::Barrier(done));
    let _ = waited.await;
    crate::onion::untrack_run(&run_id);
    crate::onion::drop_fold(&agent_id);
    drop(folds);
    settle_outcome(&session, &configure, &events, &agent_id, outcome).await;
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
    outcome: AgentRunOutcome,
) {
    match outcome {
        AgentRunOutcome::Cancelled => {
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.set_run(None);
                s.history.clone()
            };
            settle_cancelled(&hist).await;
            let _ = events.send(AgentRuntimeEvent::Status(Status::Interrupted));
            notify_status(agent_id, Status::Interrupted);
        }
        AgentRunOutcome::Detached => {
            settle_detached(session, configure, agent_id).await;
        }
        AgentRunOutcome::Failed(error) => {
            settle_failed(session, events, agent_id, error).await;
        }
        AgentRunOutcome::Completed(_) => {
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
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

/// A turn the agent module left `Detached`: that module alone was swapped or
/// unmounted, and this instance still owns the document. Unless this instance
/// is retiring itself — its own swap, or the whole engine's, where the
/// successor's first open resumes the turn — the turn is repaired and resumed
/// here the way a boot resumes one, under the same breaker.
async fn settle_detached(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    agent_id: &str,
) {
    session
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_run(None);
    if crate::server::is_retiring() {
        return;
    }
    let Some(ride) = configure.ride.upgrade() else {
        return;
    };
    // Never `Ride::agent`: it opens a runtime that is gone, which runs a
    // boot's recovery a second time — or wakes an agent that was deleted.
    let Some(agent) = ride
        .opened()
        .await
        .into_iter()
        .find(|agent| agent.id() == agent_id)
    else {
        return;
    };
    agent.resume_detached().await;
}

/// Settle a stopped run's document: cut what was being written, answer the
/// calls the round never reached, and note the interruption.
async fn settle_cancelled(history: &super::History) {
    use ride_std_conversation::engine::{Notice, State, UNANSWERED};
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
        if matches!(&cut.body, Body::Provider(p) if p.role == ride_std_conversation::wit::ride::std_protocol::types::Role::ToolResult)
        {
            let result = ride_std_conversation::engine::interrupted(&cut);
            cut.body = Body::Provider(
                ride_std_conversation::wit::ride::std_protocol::types::Prompt::tool_results(vec![
                    result,
                ]),
            );
        }
        cut.state = State::Cut;
        let _ = history.rewrite(super::prompt::record(&cut, None)).await;
    }
    let entries = {
        let ctx = history.context().await.unwrap_or_default();
        super::prompt::entries(&ctx)
    };
    if let Some(owed) = ride_std_conversation::engine::owed_after_tool_results(&entries, UNANSWERED)
    {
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
async fn compact_history(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    agent_id: &str,
    run_id: &str,
    data: &AgentConfigData,
) {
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
    if !ride_std_conversation::engine::any_read(&entries) {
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

    let (request, ids) = compact_request(configure, run_id, agent_id, data, &entries, false).await;
    let outcome = match agent_wire::compact(&request).await {
        Ok(outcome) => outcome,
        // A cancelled call is the agent module going away: this instance
        // resumes the compaction, so leave the document saying it is still
        // compacting — unless this instance is retiring too, in which case
        // its successor's first open resumes it.
        Err(_) => AgentCompactOutcome::Detached,
    };
    match outcome {
        AgentCompactOutcome::Compacted(AgentFold {
            summary,
            usage,
            kept_from,
        }) => {
            // The loop names a prompt; the document names the entry that
            // rendered it. These ids are in prompt order, after the system
            // prompt the loop splits off.
            let kept_from = kept_from
                .and_then(|at| usize::try_from(at).ok())
                .and_then(|at| ids.get(at).copied());
            settle_compacted(
                session, configure, events, agent_id, &entries, kept_from, summary, usage,
            )
            .await;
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
            notify_status(agent_id, Status::Interrupted);
        }
        AgentCompactOutcome::Detached => {
            settle_detached(session, configure, agent_id).await;
        }
        AgentCompactOutcome::Failed(error) => {
            settle_failed(session, events, agent_id, error).await;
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

/// The id of every entry that rendered, in the order the run reads its
/// prompts. A tail index the loop chooses is an index into this list.
fn rendered_ids(entries: &[Entry]) -> Vec<Uuid> {
    entries
        .iter()
        .filter(|entry| ride_std_conversation::engine::render(entry).is_some())
        .map(|entry| entry.id)
        .collect()
}

/// The compaction request: the context exactly as the turn sends it, the model
/// at the effort this one accepts, and — in the same order as the prompts after
/// the system prompt — the id of the entry each prompt came from, so a tail
/// index the loop chooses can be written back onto the right record.
async fn compact_request(
    configure: &Configure,
    run_id: &str,
    agent_id: &str,
    data: &AgentConfigData,
    entries: &[Entry],
    whole: bool,
) -> (AgentCompactRequest, Vec<Uuid>) {
    let ids = rendered_ids(entries);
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
    (
        AgentCompactRequest {
            run_id: run_id.to_string(),
            agent_id: agent_id.to_string(),
            provider: data.provider.clone(),
            model,
            prompts,
            whole,
            answer_due: false,
            tools: data.tool_specs.clone(),
            instructions: data.compaction.instructions.clone(),
            context_window: data.compaction.context_window,
        },
        ids,
    )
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
    entries: &[Entry],
    kept_from: Option<Uuid>,
    summary: Vec<ContentBlock>,
    usage: ride_std_conversation::wit::ride::std_protocol::types::Usage,
) {
    let summary = super::compaction::summary_with_facts(agent_id, entries, summary).await;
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
        kept_from,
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
    // A turn that arrived while folding is already in the queue.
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

async fn settle_failed(
    session: &Arc<std::sync::Mutex<session::Session>>,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    agent_id: &str,
    message: String,
) {
    let hist = {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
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
