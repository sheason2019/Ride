//! Driving a turn: render, run the loop in this module, fold the events it
//! reports in order and settle the outcome. An overflowing window is folded by
//! the loop over its own prompt list, so a run goes on without resting; the
//! only compaction left here is the one a person asks for with `/compact`.

use super::session::cut_writing;
use super::{AgentRuntimeEvent, Configure, Status};
use super::{media, session};
use crate::doc::engine::UNANSWERED;
use crate::engine::CompactRequest;
use crate::engine::{Ask, Body, Compaction, Entry, Fold, Notice, RunOutcome, RunRequest};
use crate::persist::History;
use crate::ride::std_provider::types::{ContentBlock, Prompt as CorePrompt, Role, Usage};
use crate::turn::journal::FoldItem;
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

/// Claim the session for a new run and spawn its driver. Checking `running`
/// outside the lock lets two quick messages start two drivers on the same
/// session; claiming the run id inside the lock closes that window.
pub(crate) fn spawn_drive(
    session: Arc<std::sync::Mutex<session::Session>>,
    configure: Configure,
    events: broadcast::Sender<AgentRuntimeEvent>,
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
        drive(session, configure, events, run_id).await;
    }));
}

fn history_of(session: &Arc<std::sync::Mutex<session::Session>>) -> History {
    session
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .history
        .clone()
}

/// Whether the agent this driver was started for has been let go meanwhile —
/// stopped, deleted, or the instance torn down. Its session is closed by then,
/// and a closed session has no queue left to answer: the run is not started and
/// nothing is registered for a fold.
fn stopped(session: &Arc<std::sync::Mutex<session::Session>>) -> bool {
    let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
    if !s.is_closed() {
        return false;
    }
    s.set_run(None);
    true
}

async fn drive(
    session: Arc<std::sync::Mutex<session::Session>>,
    configure: Configure,
    events: broadcast::Sender<AgentRuntimeEvent>,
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
        let _ = hist.set_state(&Status::Idle).await;
        hist.persisted().await;
        settle_status(&events, configure.host(), Status::Idle);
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
            settle_failed(&session, &configure, &events, err.to_string()).await;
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
            let hist = history_of(&session);
            let entry = Entry::new(Body::Provider(CorePrompt::with_extra(
                Role::User,
                content.clone(),
                extra.clone(),
            )));
            let _ = hist.insert(entry).await;
            let _ = hist.set_state(&Status::Answering).await;
            // The turn is now a record: the inbox entry it came from can go.
            // Both writes land in one snapshot — a snapshot replaces the file
            // atomically, so a crash leaves the record and the removal both
            // there or both gone, never one without the other.
            let _ = hist.inbox_remove(&queued.id.to_string()).await;
            hist.persisted().await;
            settle_status(&events, configure.host(), Status::Answering);
        }
        Ask::Compaction | Ask::Resume => {}
    }

    // A compaction reads the history itself and resolves images only for the
    // prompts it sends; preparing a turn here would be thrown away.
    if is_compaction {
        if stopped(&session) {
            return;
        }
        compact_history(&session, &configure, &events, &run_id, &data).await;
        return;
    }

    let entries = history_of(&session).context().await.unwrap_or_default();
    let ids = rendered_ids(&entries);
    let resolve = configure.image_resolver();
    let place = configure.image_placer_if_blind(data.places_images);
    let messages = media::prepare_prompts(&entries, Some(&resolve), place.as_ref()).await;

    let request = RunRequest {
        run_id: run_id.clone(),
        agent_id: configure.id().to_string(),
        provider: data.provider.clone(),
        model: data.model.clone(),
        messages,
        tools: data.tool_specs.clone(),
        compaction: data.compaction.clone(),
        vision: !data.places_images,
        resolve,
        place,
        subagent: data.subagent,
        tool_output_sink: Some(crate::onion::TOOL_OUTPUT.to_string()),
    };
    // The agent can be stopped, deleted or torn down while this driver was
    // awaiting the config and the images above: `stop` closes the session the
    // moment it runs. A closed session is a runtime that no longer exists here,
    // so nothing is registered for a fold and no stopped agent is sent to the
    // provider again. The document is left saying `answering` — the successor's
    // first open resumes it.
    if stopped(&session) {
        return;
    }
    let host = configure.host().clone();
    let (folds, fold_items) = mpsc::unbounded_channel::<FoldItem>();
    drop(wit_bindgen::rt::async_support::spawn_local(
        super::journal::fold_events((*host).clone(), ids, fold_items),
    ));
    crate::onion::register_fold(host.agent_id.as_str(), folds.clone());
    let outcome = crate::runner::run(request, folds.clone()).await;
    // Everything the loop emitted is in the document before anything is
    // settled on it — including a streamed tool increment that arrived during
    // a call. Late events after this point find no run and are dropped.
    let (done, waited) = tokio::sync::oneshot::channel();
    let _ = folds.send(FoldItem::Barrier(done));
    let _ = waited.await;
    crate::onion::drop_fold(host.agent_id.as_str());
    drop(folds);
    settle_outcome(&session, &configure, &events, outcome).await;
}

/// Send a status to the runtime's watchers and put it in the live status the
/// listener and the listing read. The watchers hear it first: a parent agent
/// waiting for this run accepts its ending the moment the event lands.
fn settle_status(
    events: &broadcast::Sender<AgentRuntimeEvent>,
    host: &super::RuntimeHost,
    status: Status,
) {
    let _ = events.send(AgentRuntimeEvent::Status(status.clone()));
    host.notify_status(status);
}

async fn settle_outcome(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    outcome: RunOutcome,
) {
    match outcome {
        RunOutcome::Cancelled => {
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.set_run(None);
                s.history.clone()
            };
            settle_cancelled(&hist).await;
            settle_status(events, configure.host(), Status::Interrupted);
        }
        RunOutcome::Detached => {
            settle_detached(session, configure).await;
        }
        RunOutcome::Failed(error) => {
            settle_failed(session, configure, events, error).await;
        }
        RunOutcome::Completed(_) => {
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.set_run(None);
                s.history.clone()
            };
            let _ = hist.set_state(&Status::Idle).await;
            let _ = hist.reset_recovery_attempts().await;
            hist.persisted().await;
            settle_status(events, configure.host(), Status::Idle);
            // Another turn may have queued behind this one while it ran.
            let more = session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .has_queued();
            if more {
                spawn_drive(session.clone(), configure.clone(), events.clone());
            }
        }
    }
}

/// A turn the module left `Detached`: this instance was swapped or unmounted
/// while the turn ran. Unless this instance is retiring itself — its own swap,
/// or the whole engine's, where the successor's first open resumes the turn —
/// the turn is repaired and resumed here the way a boot resumes one, under the
/// same breaker.
async fn settle_detached(session: &Arc<std::sync::Mutex<session::Session>>, configure: &Configure) {
    session
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_run(None);
    if crate::lifecycle::is_retiring() {
        return;
    }
    let Some(agents) = configure.agents.upgrade() else {
        return;
    };
    let agent_id = configure.id();
    // Never `Agents::agent`: it opens a runtime that is gone, which runs a
    // boot's recovery a second time — or wakes an agent that was deleted.
    let Some(agent) = agents.opened_agent(agent_id).await else {
        return;
    };
    agent.resume_detached().await;
}

/// Settle a stopped run's document: cut what was being written, answer the
/// calls the round never reached, and note the interruption. A person's stop
/// replaces a running tool's output — what a stop caught is not an answer —
/// where a crash or the breaker keeps it; that is the one difference from a
/// boot's settle, and it is the note passed to [`cut_writing`].
async fn settle_cancelled(history: &History) {
    let mut entries = history.context().await.unwrap_or_default();
    if let Some(cut) = cut_writing(&entries, None) {
        let _ = history.rewrite(&cut).await;
    }
    entries = history.context().await.unwrap_or_default();
    if let Some(owed) = crate::doc::engine::owed_after_tool_results(&entries, UNANSWERED) {
        let _ = history.insert(Entry::new(Body::Provider(owed))).await;
    }
    let notice = Entry::new(Body::Notice(Notice::Interrupted));
    let _ = history.insert(notice).await;
    let _ = history.set_state(&Status::Interrupted).await;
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
    run_id: &str,
    data: &super::AgentConfigData,
) {
    let hist = history_of(session);

    // Re-read the history: this run has already written its answer and tool
    // results since the entries the run started with were captured.
    let entries = hist.context().await.unwrap_or_default();
    // Nothing new to fold (a summary already ended the conversation): skip the
    // request instead of paying for a summary of a summary. Say nothing about
    // compacting — a state write here would only re-ask for a fold.
    if !crate::doc::engine::any_read(&entries) {
        settle_nothing_to_compact(session, configure, events).await;
        return;
    }
    // Only now that a fold is really needed: the document and the live state
    // say compacting, so the crash story and the screen both read it.
    session
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_compacting(true);
    let _ = hist.set_state(&Status::Compacting).await;
    hist.persisted().await;
    settle_status(events, configure.host(), Status::Compacting);

    let (request, ids) = compact_request(configure, run_id, data, &entries, false).await;
    match crate::compact::compact(request).await {
        Ok(Fold {
            summary,
            usage,
            kept_from,
        }) => {
            // The loop names a prompt; the document names the entry that
            // rendered it. These ids are in prompt order, after the system
            // prompt the loop splits off.
            let kept_from = kept_from.and_then(|at| ids.get(at).copied());
            settle_compacted(
                session,
                configure,
                events,
                Compacted {
                    entries: &entries,
                    kept_from,
                    summary,
                    usage,
                },
            )
            .await;
        }
        Err(crate::compact::Stopped::Cancelled) => {
            // A person stopped the compaction: settle the interruption.
            let hist = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.set_run(None);
                s.history.clone()
            };
            settle_cancelled(&hist).await;
            settle_status(events, configure.host(), Status::Interrupted);
        }
        Err(crate::compact::Stopped::Detached) => {
            settle_detached(session, configure).await;
        }
        Err(crate::compact::Stopped::Failed(error)) => {
            settle_failed(session, configure, events, error).await;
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
) {
    // The run flag stays set until the document says the compaction is over:
    // releasing it first would let a new turn start over a dying run.
    let hist = history_of(session);
    let _ = hist.set_state(&Status::Idle).await;
    hist.persisted().await;
    settle_status(events, configure.host(), Status::Idle);
    let more = {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        s.set_run(None);
        s.has_queued()
    };
    if more {
        spawn_drive(session.clone(), configure.clone(), events.clone());
    }
}

/// The id of every entry that rendered, in the order the run reads its
/// prompts. A tail index the loop chooses is an index into this list.
fn rendered_ids(entries: &[Entry]) -> Vec<Uuid> {
    entries
        .iter()
        .filter(|entry| crate::doc::engine::render(entry).is_some())
        .map(|entry| entry.id)
        .collect()
}

/// The compaction request: the history exactly as the turn renders it, the
/// model at the effort this one accepts, and — in the same order as the prompts
/// — the id of the entry each prompt came from, so a tail index the loop
/// chooses can be written back onto the right record.
async fn compact_request(
    configure: &Configure,
    run_id: &str,
    data: &super::AgentConfigData,
    entries: &[Entry],
    whole: bool,
) -> (CompactRequest, Vec<Uuid>) {
    let ids = rendered_ids(entries);
    let resolve = configure.image_resolver();
    let place = configure.image_placer_if_blind(data.places_images);
    let prompts = media::prepare_prompts(entries, Some(&resolve), place.as_ref()).await;
    let mut model = data.model.clone();
    model.effort = data.compaction.effort;
    (
        CompactRequest {
            run_id: run_id.to_string(),
            agent_id: configure.id().to_string(),
            subagent: data.subagent,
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

/// What one compaction settled: the summary the loop produced, the entries it
/// folded, where its kept tail starts, and what it cost.
struct Compacted<'a> {
    entries: &'a [Entry],
    kept_from: Option<Uuid>,
    summary: Vec<ContentBlock>,
    usage: Usage,
}

async fn settle_compacted(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    compacted: Compacted<'_>,
) {
    let Compacted {
        entries,
        kept_from,
        summary,
        usage,
    } = compacted;
    let summary = super::compaction::summary_with_facts(configure.id(), entries, summary).await;
    // The run flag stays set until the summary is on disk: releasing it first
    // would let a new turn write a message ahead of the summary and lose it to
    // the compaction that follows.
    let hist = history_of(session);
    let mut entry = Entry::new(Body::Compaction(Compaction {
        content: summary,
        kept_from,
    }));
    entry.usage = usage.counted().then_some(usage);
    // Append, never rewrite: the summary is a new head.
    let _ = hist.insert(entry).await;
    hist.persisted().await;
    let _ = hist.set_state(&Status::Idle).await;
    let _ = hist.reset_recovery_attempts().await;
    // The window is no longer full: a count from before the fold would say it
    // still is until the next round starts.
    configure.host().clear_context();
    settle_status(events, configure.host(), Status::Idle);
    // A turn that arrived while folding is already in the queue.
    let more = {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        s.set_run(None);
        s.has_queued()
    };
    if more {
        spawn_drive(session.clone(), configure.clone(), events.clone());
    }
}

async fn settle_failed(
    session: &Arc<std::sync::Mutex<session::Session>>,
    configure: &Configure,
    events: &broadcast::Sender<AgentRuntimeEvent>,
    message: String,
) {
    let hist = {
        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
        s.set_run(None);
        s.history.clone()
    };
    let notice = Entry::new(Body::Notice(Notice::Failed {
        message: message.clone(),
    }));
    let _ = hist.insert(notice).await;
    let _ = hist.set_state(&Status::Failed(message.clone())).await;
    hist.persisted().await;
    settle_status(events, configure.host(), Status::Failed(message));
}

/// The answer a settled turn ended on, read backwards from the end of the
/// conversation and stopping at the turn's own prompt or a compaction — so an
/// earlier turn's answer is never relayed again.
pub(crate) async fn last_answer(history: &History) -> Option<String> {
    let mut at = history.row_count().await;
    while at > 0 {
        at -= 1;
        let entry = history.entry_at(at).await?;
        match &entry.body {
            Body::Provider(prompt) if prompt.role == Role::Assistant => {
                if entry.state != crate::doc::State::Done {
                    return None;
                }
                let text = prompt
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                return (!text.trim().is_empty()).then_some(text);
            }
            Body::Provider(prompt) if prompt.role == Role::User => return None,
            Body::Compaction(_) => return None,
            _ => {}
        }
    }
    None
}
