//! The kernel table's half of dispatch: the six tools as the catalog offers
//! them, each call routed to the machine its `machine` URL names, and the
//! calls out to a machine — by `call_id`, until their frames come back — which
//! this machine's own end completes and serves.

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_agent::agent::ToolExecuteFrame;
use crate::ride::std_provider::types::ContentBlock;
use crate::ride::std_workspace::ext::{CompactionFactsFrame, ToolCatalogFrame};
use crate::{answered, wire};
use futures::future::Either;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::oneshot::{self, Sender};

/// How long a dispatched call may take before the caller stops waiting.
const TIMEOUT: Duration = Duration::from_secs(300);

type Answer = Result<ToolExecuteFrame, String>;

struct Owed {
    peer: String,
    caller: Sender<Answer>,
}

/// Every call out to a machine, by `call_id`, until its frame comes back.
static OWED: LazyLock<Mutex<HashMap<String, Owed>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock() -> std::sync::MutexGuard<'static, HashMap<String, Owed>> {
    OWED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Offer `frame` to the machine its uid names and wait for the frame it ends
/// as — the machine's answer, or the reason none came.
pub(crate) async fn dispatch(peer: &str, frame: ToolExecuteFrame) -> ToolExecuteFrame {
    let call_id = frame.call_id.clone();
    let (caller, answer) = oneshot::channel();
    lock().insert(
        call_id.clone(),
        Owed {
            peer: peer.to_string(),
            caller,
        },
    );
    if !wire::send(peer, &frame).await {
        lock().remove(&call_id);
        return answered(frame, Err(format!("machine `{peer}` is not online")));
    }
    let waited = {
        let answer = std::pin::pin!(answer);
        let timer = std::pin::pin!(crate::wasi::clocks::monotonic_clock::wait_for(
            u64::try_from(TIMEOUT.as_nanos()).unwrap_or(u64::MAX)
        ));
        match futures::future::select(answer, timer).await {
            Either::Left((answer, _)) => answer.ok(),
            Either::Right(_) => {
                lock().remove(&call_id);
                return answered(
                    frame,
                    Err(format!("dispatch timed out after {}s", TIMEOUT.as_secs())),
                );
            }
        }
    };
    lock().remove(&call_id);
    match waited {
        Some(Ok(answer)) => answer,
        Some(Err(reason)) => answered(frame, Err(reason)),
        None => answered(frame, Err("the connection closed".to_string())),
    }
}

/// The `dispatch` channel, as this machine hears it: an answer to a call
/// owed here completes it; anything else is a call for this machine's tools,
/// run here and sent back to `peer`.
pub(crate) async fn serve(peer: &str, ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let frame: ToolExecuteFrame = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if let Some(owed) = lock().remove(&frame.call_id) {
        let _ = owed.caller.send(Ok(frame));
        return Ok(());
    }
    wire::answer_call(peer, frame).await;
    Ok(())
}

/// A machine leaving: every caller still waiting on `peer` hears why, and
/// nothing is owed to it any more.
pub(crate) fn fail_owed(peer: &str, reason: &str) {
    let mut owed = lock();
    let lost: Vec<String> = owed
        .iter()
        .filter(|(_, owed)| owed.peer == peer)
        .map(|(id, _)| id.clone())
        .collect();
    for id in lost {
        if let Some(owed) = owed.remove(&id) {
            let _ = owed.caller.send(Err(reason.to_string()));
        }
    }
}

/// `teardown`: a retiring instance answers nobody.
pub(crate) fn retire_every_caller() {
    for (_, owed) in lock().drain() {
        let _ = owed.caller.send(Err("the instance retired".to_string()));
    }
}

/// What the chain carries after `next`: the response a listener wrote, or
/// the frame that came in.
async fn carried(ctx: &Context) -> Result<Vec<u8>, String> {
    ctx.next().await?;
    ctx.get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())
}

fn write(ctx: &Context, value: impl serde::Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

pub(crate) async fn catalog(ctx: &Context) -> Result<(), String> {
    let mut frame: ToolCatalogFrame =
        serde_json::from_slice(&carried(ctx).await?).map_err(|err| err.to_string())?;
    for mut spec in crate::specs(
        frame.vision,
        frame.cwd.clone().map(std::path::PathBuf::from),
    ) {
        // The tool table carries schemas only; presentation is owned here
        // so no shell has to guess a verb from a tool name.
        spec.display = Some(crate::display_for(&spec.name));
        if !frame.specs.iter().any(|held| held.name == spec.name) {
            frame.specs.push(spec);
        }
    }
    crate::machines::offered(&mut frame.specs);
    if !frame.specs.iter().any(|spec| spec.name == "machines") {
        frame.specs.push(crate::machines::machines_spec());
    }
    write(ctx, &frame)
}

pub(crate) async fn execute(ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let mut frame: ToolExecuteFrame =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if frame.tool_name == "machines" {
        let listed =
            serde_json::to_vec_pretty(&serde_json::json!({ "machines": crate::machines::list() }))
                .unwrap_or_default();
        return write(
            ctx,
            crate::answered(
                frame,
                Ok(vec![ContentBlock::Text(
                    String::from_utf8_lossy(&listed).into_owned(),
                )]),
            ),
        );
    }
    // Never claim a tool this module does not own: the rest of the onion has
    // persona, sub-agent, sources and media tools to run.
    if !crate::CLAIMED.contains(&frame.tool_name.as_str()) {
        return ctx.next().await;
    }
    // The place a call runs is written in the call, as its one machine URL.
    let mut input: Value = serde_json::from_str(&frame.arguments_json).unwrap_or(Value::Null);
    let target = input
        .as_object_mut()
        .and_then(|input| input.remove(crate::machines::TARGET_FIELD));
    let answer = match target {
        Some(Value::String(target)) => match crate::machines::parse_machine_url(&target) {
            Ok((peer, cwd)) => {
                frame.arguments_json = input.to_string();
                frame.cwd = Some(cwd);
                if peer == crate::machines::own().uid {
                    crate::run_local(frame).await
                } else {
                    dispatch(&peer, frame).await
                }
            }
            Err(reason) => crate::answered(frame, Err(reason)),
        },
        Some(_) => crate::answered(
            frame,
            Err(format!(
                "`{}` 是一个机器 URL：`<machine-code>@<connect-id>:<directory>`",
                crate::machines::TARGET_FIELD
            )),
        ),
        None => crate::answered(
            frame,
            Err(format!(
                "这个工具需要 `{}`：给出机器 URL，形如 `mq7f3a@a1b2:/a/dir`",
                crate::machines::TARGET_FIELD
            )),
        ),
    };
    write(ctx, answer)
}

pub(crate) async fn facts(ctx: &Context) -> Result<(), String> {
    let mut frame: CompactionFactsFrame =
        serde_json::from_slice(&carried(ctx).await?).map_err(|err| err.to_string())?;
    let writes = frame
        .entries
        .iter()
        .flat_map(|prompt| &prompt.content)
        .filter_map(|block| match block {
            ContentBlock::ToolCall(call) => Some(call),
            _ => None,
        })
        .filter(|call| matches!(call.name.as_str(), "write" | "edit"))
        .filter_map(|call| {
            let input: Value = serde_json::from_str(&call.input_json).unwrap_or_default();
            input
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect::<Vec<_>>();
    if !writes.is_empty() {
        frame
            .facts
            .push(format!("本次对话修改过文件：{}", writes.join("、")));
    }
    write(ctx, &frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The owed calls are one table for the whole test binary, and `teardown`
    /// drains all of it: a test holds this for as long as it owes anything.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn owe(call_id: &str, peer: &str) -> oneshot::Receiver<Answer> {
        let (caller, answer) = oneshot::channel();
        lock().insert(
            call_id.to_string(),
            Owed {
                peer: peer.to_string(),
                caller,
            },
        );
        answer
    }

    #[test]
    fn a_machine_leaving_fails_the_calls_owed_to_it_and_only_those() {
        let _serial = SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut kept = owe("test-kept", "test-stays@conn");
        let mut lost = owe("test-lost", "test-goes@conn");
        fail_owed("test-goes@conn", "the machine left");
        assert_eq!(
            lost.try_recv(),
            Ok(Err("the machine left".to_string())),
            "the caller waiting on the machine that left hears why"
        );
        assert!(
            kept.try_recv().is_err(),
            "a call to a machine still linked waits on"
        );
        assert!(lock().contains_key("test-kept"));
        assert!(!lock().contains_key("test-lost"));
    }

    #[test]
    fn teardown_answers_every_caller_still_waiting() {
        let _serial = SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let one = owe("test-teardown-1", "a@conn");
        let two = owe("test-teardown-2", "b@conn");
        retire_every_caller();
        for mut answer in [one, two] {
            let reason = answer.try_recv().unwrap().unwrap_err();
            assert_eq!(reason, "the instance retired");
        }
        assert!(lock().is_empty());
    }
}
