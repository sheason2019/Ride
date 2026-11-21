//! The agent module's doors: every channel of this bundle's `listens` runs
//! through here. The conversation's commands (`boot`, `send`, `interrupt`,
//! `close`, `retain-inbox`, `inspect`) drive the serve task each boot
//! spawned; the provider module's deltas feed the open streams.
//!
//! Each conversation's task lives in one table, keyed by the agent id the
//! frames carry. A boot for an id already running answers at once — the run
//! belongs to whoever has been answering it, and a workspace reopening (a
//! lifecycle rebuild, a swap) must not start a second loop beside it.

use ride_std_core::channel::{
    AgentAck, AgentBootReply, AgentBootRequest, AgentCloseRequest, AgentInspect,
    AgentInspectRequest, AgentInterruptReply, AgentInterruptRequest, AgentLastEntryAtReply,
    AgentRetainInboxRequest, AgentSendReply, AgentSendRequest, AgentWritingUsageReply, Envelope,
};
use ride_std_core::engine::{AgentError, RecoveryAction, SenderInfo};

/// The tasks this instance runs: one serve loop per conversation, keyed by
/// the agent id.
static TASKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Agent<SenderInfo>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

use crate::agent::Agent;

/// The one entry point: every channel in this bundle's `listens`.
pub(crate) async fn handle(
    channel: &str,
    ctx: &crate::ride::kernel::ride_network_host::Context,
) -> Result<(), String> {
    crate::rt::ensure_pump_started();
    let request = ctx.get_value("frame").unwrap_or_default();
    let outcome: Result<serde_json::Value, String> = match channel {
        "ride-std::agent::boot" => boot(request).await.map(to_value),
        "ride-std::agent::send" => send(request).await.map(to_value),
        "ride-std::agent::interrupt" => interrupt(request).await.map(to_value),
        "ride-std::agent::close" => close(request).await.map(to_value),
        "ride-std::agent::retain-inbox" => retain_inbox(request).await.map(to_value),
        "ride-std::agent::inspect" => inspect(request).await.map(to_value),
        "ride-std::agent::provider-delta" => {
            crate::ai::provider_delta(request.as_slice()).await;
            return Ok(());
        }
        other => {
            return Err(format!("no agent slice channel `{other}`"));
        }
    };
    match outcome {
        Ok(reply) => {
            let envelope = Envelope::carrying(&reply).map_err(|err| err.message)?;
            let bytes = envelope
                .encode()
                .map_err(|err| format!("the reply did not encode: {err}"))?;
            ctx.set_value("response", bytes.as_slice());
            Ok(())
        }
        Err(err) => {
            let refused = ride_std_core::types::BusError::new("agent_refused", err);
            let bytes = serde_json::to_vec(&refused).map_err(|e| e.to_string())?;
            ctx.set_value("error", bytes.as_slice());
            Ok(())
        }
    }
}

/// A reply, as it travels: the envelope's payload is JSON, whatever named
/// type answered.
fn to_value(reply: impl serde::Serialize) -> serde_json::Value {
    serde_json::to_value(reply).unwrap_or(serde_json::Value::Null)
}

/// Errors, as the loop's own: what a refused frame reads as.
fn refused(error: AgentError) -> String {
    error.to_string()
}

async fn boot(request: Vec<u8>) -> Result<AgentBootReply, String> {
    let boot: AgentBootRequest = decode(&request)?;
    {
        let tasks = TASKS.lock().unwrap_or_else(|e| e.into_inner());
        if tasks.contains_key(&boot.agent_id) {
            // The conversation's loop is already running here: the workspace
            // that opened it is a reader or a rebuild, and the run belongs
            // to whoever has been answering it.
            return Ok(AgentBootReply {
                recovery: RecoveryAction::None,
            });
        }
    }
    let mut task = crate::task::Task::new(
        boot.seed,
        Box::new(crate::module::config_module(boot.agent_id.clone())),
        Box::new(crate::module::WireModule::new(boot.agent_id.clone())),
    );
    let recovery = task
        .recover_on_boot(boot.boot_mode)
        .await
        .map_err(refused)?;
    let (status, _) = tokio::sync::watch::channel(ride_std_core::engine::Status::Idle);
    task.attach(status);
    let (commands, asked) = tokio::sync::mpsc::unbounded_channel();
    crate::rt::spawn(task.serve(asked));
    let handle = Agent::new(commands);
    TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(boot.agent_id, handle);
    Ok(AgentBootReply { recovery })
}

async fn send(request: Vec<u8>) -> Result<AgentSendReply, String> {
    let send: AgentSendRequest = decode(&request)?;
    let agent = agent_of(&send.agent_id)?;
    let id = agent
        .send_as(
            send.ask,
            send.as_id.unwrap_or_else(Uuid::now_v7),
            send.notification,
        )
        .await
        .map_err(refused)?;
    Ok(AgentSendReply { id })
}

async fn interrupt(request: Vec<u8>) -> Result<AgentInterruptReply, String> {
    let interrupt: AgentInterruptRequest = decode(&request)?;
    let agent = agent_of(&interrupt.agent_id)?;
    let running = agent.interrupt().await;
    Ok(AgentInterruptReply { running })
}

async fn close(request: Vec<u8>) -> Result<AgentAck, String> {
    let close: AgentCloseRequest = decode(&request)?;
    let agent = agent_of(&close.agent_id)?;
    agent.close().await;
    TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&close.agent_id);
    Ok(AgentAck {})
}

async fn retain_inbox(request: Vec<u8>) -> Result<AgentAck, String> {
    let retain: AgentRetainInboxRequest = decode(&request)?;
    let agent = agent_of(&retain.agent_id)?;
    agent.retain_inbox(retain.keep.into_iter().collect());
    Ok(AgentAck {})
}

async fn inspect(request: Vec<u8>) -> Result<inspect_reply::Reply, String> {
    let inspect: AgentInspectRequest = decode(&request)?;
    let agent = agent_of(&inspect.agent_id)?;
    match inspect.what {
        AgentInspect::WritingUsage => {
            let usage = agent
                .inspect(|view| view.writing.and_then(|entry| entry.usage))
                .await
                .map_err(refused)?;
            Ok(inspect_reply::Reply::WritingUsage(AgentWritingUsageReply {
                usage,
            }))
        }
        AgentInspect::LastEntryAt => {
            let at = agent
                .inspect(|view| view.history.last().map(|entry| entry.at))
                .await
                .map_err(refused)?;
            Ok(inspect_reply::Reply::LastEntryAt(AgentLastEntryAtReply {
                at,
            }))
        }
    }
}

/// What an inspect answers with, as the wire reads it.
mod inspect_reply {
    use super::*;

    #[derive(serde::Serialize)]
    #[serde(untagged)]
    pub enum Reply {
        WritingUsage(AgentWritingUsageReply),
        LastEntryAt(AgentLastEntryAtReply),
    }
}

/// The task `agent_id` names, or the refusal a frame for a conversation
/// nobody is running here reads as.
fn agent_of(agent_id: &str) -> Result<Agent<SenderInfo>, String> {
    TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(agent_id)
        .cloned()
        .ok_or_else(|| format!("no agent `{agent_id}` is running in this module"))
}

fn decode<T: serde::de::DeserializeOwned>(request: &[u8]) -> Result<T, String> {
    Envelope::decode(request)?
        .into_result::<T>()
        .map_err(|err| err.message)
}

use uuid::Uuid;

/// Ends every serve task this instance spawned: the table goes, and each
/// loop reads its channels closed and stops its run as interrupted. What the
/// runs tell the workspace of their stopping may reach the workspace after
/// this — a workspace being torn down alongside simply drops it.
pub(crate) fn stop_all() {
    TASKS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}
