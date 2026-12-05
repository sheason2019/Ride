//! In-memory command queue, turn driver, and teardown detach coordinator.

use crate::bus;
use crate::cancel;
use crate::compact::{self, CompactRequest, Fold};
use crate::ride::std_agent::agent::{
    AgentCommand, AgentCommandReply, CompactCmd, EnqueueCmd, ResumeCmd, RunConfig,
};
use crate::ride::std_agent::events::{
    AgentEvent, CompactedEvent, NoticeAppendedEvent, Status, StatusChangedEvent, UserPromptEvent,
};
use crate::ride::std_provider::types::Prompt;
use crate::runner::{self, RunOutcome, RunRequest};
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use tokio::sync::watch;
use uuid::Uuid;

enum QueuedTask {
    Enqueue(EnqueueCmd),
    Compact(CompactCmd),
    Resume(ResumeCmd),
}

impl QueuedTask {
    fn is_withdraw_target(&self) -> bool {
        matches!(self, Self::Enqueue(cmd) if !cmd.notification)
    }

    fn item_id(&self) -> Option<&str> {
        match self {
            Self::Enqueue(cmd) => Some(&cmd.item_id),
            Self::Compact(_) | Self::Resume(_) => None,
        }
    }

    fn agent_id(&self) -> &str {
        match self {
            Self::Enqueue(cmd) => &cmd.agent_id,
            Self::Compact(cmd) => &cmd.agent_id,
            Self::Resume(cmd) => &cmd.agent_id,
        }
    }
}

struct ActiveRun {
    run_id: String,
    done: watch::Receiver<bool>,
}

#[derive(Default)]
struct AgentSlot {
    queue: VecDeque<QueuedTask>,
    active: Option<ActiveRun>,
}

static AGENTS: LazyLock<Mutex<HashMap<String, AgentSlot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) async fn handle_cmd(frame: &[u8]) -> Result<Vec<u8>, String> {
    let cmd: AgentCommand = serde_json::from_slice(frame).map_err(|err| err.to_string())?;
    let reply = match cmd {
        AgentCommand::Enqueue(c) => {
            enqueue_task(QueuedTask::Enqueue(c));
            AgentCommandReply { withdrawn_id: None }
        }
        AgentCommand::Compact(c) => {
            enqueue_task(QueuedTask::Compact(c));
            AgentCommandReply { withdrawn_id: None }
        }
        AgentCommand::Resume(c) => {
            enqueue_task(QueuedTask::Resume(c));
            AgentCommandReply { withdrawn_id: None }
        }
        AgentCommand::Interrupt(agent_id) => {
            interrupt_agent(&agent_id).await;
            AgentCommandReply { withdrawn_id: None }
        }
        AgentCommand::Withdraw(agent_id) => AgentCommandReply {
            withdrawn_id: withdraw_task(&agent_id),
        },
        AgentCommand::Close(agent_id) => {
            close_agent(&agent_id);
            AgentCommandReply { withdrawn_id: None }
        }
    };
    serde_json::to_vec(&reply).map_err(|err| err.to_string())
}

fn enqueue_task(task: QueuedTask) {
    let agent_id = task.agent_id().to_string();
    let spawn = {
        let mut map = AGENTS.lock().unwrap_or_else(|e| e.into_inner());
        let slot = map.entry(agent_id.clone()).or_default();
        if let Some(id) = task.item_id()
            && slot.queue.iter().any(|queued| queued.item_id() == Some(id))
        {
            return;
        }
        slot.queue.push_back(task);
        if slot.active.is_none() {
            let run_id = Uuid::now_v7().to_string();
            let (done_tx, done_rx) = watch::channel(false);
            slot.active = Some(ActiveRun {
                run_id: run_id.clone(),
                done: done_rx,
            });
            Some((run_id, done_tx))
        } else {
            None
        }
    };
    if let Some((run_id, done_tx)) = spawn {
        drop(wit_bindgen::rt::async_support::spawn_local(async move {
            drive(agent_id, run_id, done_tx).await;
        }));
    }
}

async fn interrupt_agent(agent_id: &str) {
    let active = {
        let mut map = AGENTS.lock().unwrap_or_else(|e| e.into_inner());
        map.get_mut(agent_id).and_then(|slot| {
            slot.queue.clear();
            slot.active
                .as_ref()
                .map(|a| (a.run_id.clone(), a.done.clone()))
        })
    };
    if let Some((run_id, mut done_rx)) = active {
        cancel::cancel(&run_id);
        let _ = done_rx.wait_for(|done| *done).await;
    }
}

fn withdraw_task(agent_id: &str) -> Option<String> {
    let mut map = AGENTS.lock().unwrap_or_else(|e| e.into_inner());
    let slot = map.get_mut(agent_id)?;
    let pos = slot
        .queue
        .iter()
        .rposition(QueuedTask::is_withdraw_target)?;
    slot.queue
        .remove(pos)
        .and_then(|t| t.item_id().map(str::to_string))
}

fn close_agent(agent_id: &str) {
    let active_id = {
        let mut map = AGENTS.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(agent_id)
            .and_then(|slot| slot.active.map(|a| a.run_id))
    };
    if let Some(run_id) = active_id {
        cancel::cancel(&run_id);
    }
}

pub(crate) async fn teardown() {
    let mut active = {
        let map = AGENTS.lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter_map(|(id, slot)| slot.active.as_ref().map(|a| (id.clone(), a.done.clone())))
            .collect::<Vec<_>>()
    };
    cancel::detach_all();
    for (_, done_rx) in &mut active {
        let _ = done_rx.wait_for(|done| *done).await;
    }
    for (agent_id, _) in active {
        bus::emit_event(&AgentEvent::TurnDetached(agent_id)).await;
    }
}

async fn emit_status(agent_id: &str, status: Status) {
    bus::emit_event(&AgentEvent::StatusChanged(StatusChangedEvent {
        agent_id: agent_id.to_string(),
        status,
    }))
    .await;
}

fn pop_next(agent_id: &str, run_id: &str) -> Option<QueuedTask> {
    let mut map = AGENTS.lock().unwrap_or_else(|e| e.into_inner());
    let slot = map.get_mut(agent_id)?;
    if slot.active.as_ref().is_none_or(|a| a.run_id != run_id) {
        return None;
    }
    if let Some(task) = slot.queue.pop_front() {
        Some(task)
    } else {
        slot.active = None;
        None
    }
}

fn finish_active(agent_id: &str, run_id: &str, clear_queue: bool) {
    let mut map = AGENTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(slot) = map.get_mut(agent_id) {
        if clear_queue {
            slot.queue.clear();
        }
        if slot.active.as_ref().is_some_and(|a| a.run_id == run_id) {
            slot.active = None;
        }
    }
}

async fn drive(agent_id: String, initial_run_id: String, done_tx: watch::Sender<bool>) {
    let mut current_run_id = initial_run_id;
    loop {
        if crate::is_retiring() {
            finish_active(&agent_id, &current_run_id, false);
            break;
        }
        let Some(task) = pop_next(&agent_id, &current_run_id) else {
            break;
        };
        let outcome = run_one(&current_run_id, task).await;
        match outcome {
            RunOutcome::Completed => {
                emit_status(&agent_id, Status::Idle).await;
                let next_id = Uuid::now_v7().to_string();
                let mut map = AGENTS.lock().unwrap_or_else(|e| e.into_inner());
                let keep_going = map.get_mut(&agent_id).is_some_and(|slot| {
                    if slot.queue.is_empty() {
                        slot.active = None;
                        false
                    } else if let Some(active) = &mut slot.active {
                        active.run_id = next_id.clone();
                        true
                    } else {
                        false
                    }
                });
                if !keep_going {
                    break;
                }
                current_run_id = next_id;
            }
            RunOutcome::Cancelled => {
                finish_active(&agent_id, &current_run_id, true);
                emit_status(&agent_id, Status::Interrupted).await;
                break;
            }
            RunOutcome::Detached => {
                finish_active(&agent_id, &current_run_id, false);
                break;
            }
            RunOutcome::Failed(message) => {
                finish_active(&agent_id, &current_run_id, true);
                bus::emit_event(&AgentEvent::NoticeAppended(NoticeAppendedEvent {
                    agent_id: agent_id.clone(),
                    id: Uuid::now_v7().to_string(),
                    kind: "failed".into(),
                    message: Some(message.clone()),
                    created_at: crate::now_rfc3339(),
                }))
                .await;
                emit_status(&agent_id, Status::Failed(message)).await;
                break;
            }
        }
    }
    let _ = done_tx.send(true);
}

async fn run_one(run_id: &str, task: QueuedTask) -> RunOutcome {
    match task {
        QueuedTask::Enqueue(cmd) => {
            let prompt_id = Uuid::now_v7().to_string();
            bus::emit_event(&AgentEvent::UserPrompt(UserPromptEvent {
                agent_id: cmd.agent_id.clone(),
                id: prompt_id.clone(),
                prompt: cmd.prompt.clone(),
                created_at: cmd.created_at,
                inbox_id: Some(cmd.item_id),
            }))
            .await;
            emit_status(&cmd.agent_id, Status::Answering).await;
            run_turn(
                run_id,
                &cmd.agent_id,
                cmd.config,
                Some((prompt_id, cmd.prompt)),
            )
            .await
        }
        QueuedTask::Resume(cmd) => run_turn(run_id, &cmd.agent_id, cmd.config, None).await,
        QueuedTask::Compact(cmd) => compact_turn(run_id, &cmd.agent_id, cmd.config).await,
    }
}

async fn run_turn(
    run_id: &str,
    agent_id: &str,
    config: RunConfig,
    fallback: Option<(String, Prompt)>,
) -> RunOutcome {
    if crate::is_retiring() {
        return RunOutcome::Detached;
    }
    let (ids, raw_prompts): (Vec<String>, Vec<Prompt>) = match bus::resolve_context(agent_id).await
    {
        Some(ctx) => ctx.into_iter().map(|m| (m.id, m.prompt)).unzip(),
        None => match fallback {
            Some((id, prompt)) => (vec![id], vec![prompt]),
            None => (Vec::new(), Vec::new()),
        },
    };
    let vision = !config.places_images;
    let messages = runner::prepare_prompts(raw_prompts, agent_id, vision).await;
    let tools = bus::extend_catalog(agent_id, vision, config.subagent).await;
    if crate::is_retiring() {
        return RunOutcome::Detached;
    }
    runner::run(RunRequest {
        run_id: run_id.to_string(),
        agent_id: agent_id.to_string(),
        provider: config.provider,
        model: config.model,
        subagent: config.subagent,
        vision,
        context_window: config.context_window,
        compact_effort: config.compact_effort,
        tools,
        ids,
        messages,
    })
    .await
}

async fn compact_turn(run_id: &str, agent_id: &str, config: RunConfig) -> RunOutcome {
    if crate::is_retiring() {
        return RunOutcome::Detached;
    }
    let ctx = bus::resolve_context(agent_id).await.unwrap_or_default();
    let (ids, raw_prompts): (Vec<String>, Vec<Prompt>) =
        ctx.into_iter().map(|m| (m.id, m.prompt)).unzip();
    let substantive = raw_prompts
        .iter()
        .any(|p| !compact::is_summary(p) && !p.content.is_empty());
    if !substantive {
        return RunOutcome::Completed;
    }
    emit_status(agent_id, Status::Compacting).await;
    let vision = !config.places_images;
    let prompts = runner::prepare_prompts(raw_prompts.clone(), agent_id, vision).await;
    let tools = bus::extend_catalog(agent_id, vision, config.subagent).await;
    if crate::is_retiring() {
        return RunOutcome::Detached;
    }
    let mut model = config.model;
    model.effort = config.compact_effort;
    match compact::compact(CompactRequest {
        run_id: run_id.to_string(),
        agent_id: agent_id.to_string(),
        subagent: config.subagent,
        provider: config.provider,
        model,
        prompts,
        whole: false,
        answer_due: false,
        tools,
        instructions: compact::COMPACTION.to_string(),
        context_window: config.context_window,
    })
    .await
    {
        Ok(Fold {
            summary,
            usage,
            kept_from,
        }) => {
            let kept_from = kept_from.and_then(|at| ids.get(at).cloned());
            let content = compact::summary_with_facts(agent_id, &raw_prompts, summary).await;
            bus::emit_event(&AgentEvent::Compacted(CompactedEvent {
                agent_id: agent_id.to_string(),
                id: Uuid::now_v7().to_string(),
                content,
                kept_from,
                usage: usage.counted().then_some(usage),
                created_at: crate::now_rfc3339(),
            }))
            .await;
            RunOutcome::Completed
        }
        Err(compact::Stopped::Cancelled) => RunOutcome::Cancelled,
        Err(compact::Stopped::Detached) => RunOutcome::Detached,
        Err(compact::Stopped::Failed(error)) => RunOutcome::Failed(error),
    }
}
