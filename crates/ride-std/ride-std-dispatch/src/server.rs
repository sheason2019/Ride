//! The kernel table's half of dispatch: the six tools as the catalog offers
//! them, each call routed to the machine its `machine` URL names, and the
//! calls out to a machine — by `call_id`, until their responses come back —
//! which this machine's own end completes and serves.

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_provider::types::ContentBlock;
use crate::ride::std_workspace::ext::{
    CompactionFactsRequest, CompactionFactsResponse, ToolCatalogRequest, ToolCatalogResponse,
    ToolExecuteRequest, ToolExecuteResponse,
};
use crate::wire::DispatchMessage;
use crate::{answered, wire};
use futures::channel::oneshot::{self, Sender};
use futures::future::Either;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// How long a dispatched call may take before the caller stops waiting.
const TIMEOUT: Duration = Duration::from_secs(300);

type Answer = Result<ToolExecuteResponse, String>;

struct Owed {
    peer: String,
    caller: Sender<Answer>,
}

/// Every call out to a machine, by `call_id`, until its response comes back.
static OWED: LazyLock<Mutex<HashMap<String, Owed>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock() -> std::sync::MutexGuard<'static, HashMap<String, Owed>> {
    OWED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Offer `request` to the machine its uid names and wait for the response it
/// ends as — the machine's answer, or the reason none came.
pub(crate) async fn dispatch(
    peer: &str,
    request: ToolExecuteRequest,
    cwd: Option<String>,
) -> ToolExecuteResponse {
    let call_id = request.call_id.clone();
    let (caller, answer) = oneshot::channel();
    lock().insert(
        call_id.clone(),
        Owed {
            peer: peer.to_string(),
            caller,
        },
    );
    if !wire::send(peer, &DispatchMessage::Request { request, cwd }).await {
        lock().remove(&call_id);
        return answered(Err(format!("machine `{peer}` is not online")));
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
                return answered(Err(format!(
                    "dispatch timed out after {}s",
                    TIMEOUT.as_secs()
                )));
            }
        }
    };
    lock().remove(&call_id);
    match waited {
        Some(Ok(answer)) => answer,
        Some(Err(reason)) => answered(Err(reason)),
        None => answered(Err("the connection closed".to_string())),
    }
}

/// The `dispatch` channel, as this machine hears it: a response to a call owed
/// here completes it; a request is a call for this machine's tools, run here
/// and sent back to `peer`.
pub(crate) async fn serve(peer: &str, ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let message: DispatchMessage = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    match message {
        DispatchMessage::Output { event } => {
            wire::emit_tool_output("ride-std::ext::tool-output", &event).await;
        }
        DispatchMessage::Response { call_id, response } => {
            if let Some(owed) = lock().remove(&call_id) {
                let _ = owed.caller.send(Ok(response));
            }
        }
        DispatchMessage::Request { request, cwd } => {
            let peer = peer.to_string();
            drop(wit_bindgen::rt::async_support::spawn_local(async move {
                wire::answer_call(&peer, request, cwd).await;
            }));
        }
    }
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

fn write(ctx: &Context, value: impl serde::Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

pub(crate) async fn catalog(ctx: &Context) -> Result<(), String> {
    let _: ToolCatalogRequest =
        serde_json::from_slice(&ctx.get_value("request").unwrap_or_default())
            .map_err(|err| err.to_string())?;
    ctx.next().await?;
    let mut response: ToolCatalogResponse = match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|err| err.to_string())?,
        None => ToolCatalogResponse { specs: Vec::new() },
    };
    for mut spec in crate::specs() {
        // The tool table carries schemas only; presentation is owned here
        // so no shell has to guess a verb from a tool name.
        spec.display = Some(crate::display_for(&spec.name));
        if !response.specs.iter().any(|held| held.name == spec.name) {
            response.specs.push(spec);
        }
    }
    crate::machines::offered(&mut response.specs);
    if !response.specs.iter().any(|spec| spec.name == "machines") {
        response.specs.push(crate::machines::machines_spec());
    }
    write(ctx, &response)
}

pub(crate) async fn execute(ctx: &Context) -> Result<(), String> {
    let mut request: ToolExecuteRequest =
        serde_json::from_slice(&ctx.get_value("request").unwrap_or_default())
            .map_err(|err| err.to_string())?;
    if request.tool_name == "machines" {
        let listed =
            serde_json::to_vec_pretty(&serde_json::json!({ "machines": crate::machines::list() }))
                .unwrap_or_default();
        return write(
            ctx,
            answered(Ok(vec![ContentBlock::Text(
                String::from_utf8_lossy(&listed).into_owned(),
            )])),
        );
    }
    // Never claim a tool this module does not own: the rest of the onion has
    // persona, sub-agent and sources tools to run.
    if !crate::CLAIMED.contains(&request.tool_name.as_str()) {
        return ctx.next().await;
    }
    // The place a call runs is written in the call, as its one machine URL.
    let mut input: Value = serde_json::from_str(&request.arguments_json).unwrap_or(Value::Null);
    let target = input
        .as_object_mut()
        .and_then(|input| input.remove(crate::machines::TARGET_FIELD));
    let response = match target {
        Some(Value::String(target)) => match crate::machines::parse_machine_url(&target) {
            Ok((peer, cwd)) => {
                request.arguments_json = input.to_string();
                if peer == crate::machines::own().uid {
                    crate::run_local(request, Some(cwd), None).await
                } else {
                    dispatch(&peer, request, Some(cwd)).await
                }
            }
            Err(reason) => answered(Err(reason)),
        },
        Some(_) => answered(Err(format!(
            "`{}` 是一个机器 URL：`<machine-code>@<connect-id>:<directory>`",
            crate::machines::TARGET_FIELD
        ))),
        None => answered(Err(format!(
            "这个工具需要 `{}`：给出机器 URL，形如 `mq7f3a@a1b2:/a/dir`",
            crate::machines::TARGET_FIELD
        ))),
    };
    write(ctx, response)
}

const MACHINE_URLS_MAX: usize = 5;

fn push_recent(list: &mut Vec<String>, value: &str, max: usize) {
    if value.is_empty() {
        return;
    }
    list.retain(|held| held != value);
    list.push(value.to_string());
    if list.len() > max {
        list.remove(0);
    }
}

fn collect_dispatch_facts(
    entries: &[crate::ride::std_provider::types::Prompt],
) -> (Vec<String>, Vec<String>) {
    let mut writes = Vec::new();
    let mut machines = Vec::new();
    for prompt in entries {
        let extra: Value = prompt
            .extra_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(Value::Null);
        if extra.get("kind").and_then(Value::as_str) == Some("compaction") {
            continue;
        }
        for block in &prompt.content {
            if let ContentBlock::Info(text) = block
                && let Some(machine) = text
                    .strip_prefix("[machine: ")
                    .and_then(|rest| rest.strip_suffix(']'))
            {
                push_recent(&mut machines, machine, MACHINE_URLS_MAX);
                continue;
            }
            let ContentBlock::ToolCall(call) = block else {
                continue;
            };
            let input: Value = serde_json::from_str(&call.input_json).unwrap_or(Value::Null);
            if let Some(machine) = input.get("machine").and_then(Value::as_str) {
                push_recent(&mut machines, machine, MACHINE_URLS_MAX);
            }
            if matches!(call.name.as_str(), "write" | "edit")
                && let Some(path) = input.get("path").and_then(Value::as_str)
            {
                writes.push(path.to_string());
            }
        }
    }
    (machines, writes)
}

pub(crate) async fn facts(ctx: &Context) -> Result<(), String> {
    let request: CompactionFactsRequest =
        serde_json::from_slice(&ctx.get_value("request").unwrap_or_default())
            .map_err(|err| err.to_string())?;
    ctx.next().await?;
    let mut response: CompactionFactsResponse = match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|err| err.to_string())?,
        None => CompactionFactsResponse { facts: Vec::new() },
    };
    let (machines, writes) = collect_dispatch_facts(&request.entries);
    if !machines.is_empty() {
        let quoted: Vec<String> = machines.iter().map(|m| format!("`{m}`")).collect();
        response.facts.push(format!(
            "- **最近使用的 machine URL**：{}",
            quoted.join("、")
        ));
    }
    if !writes.is_empty() {
        response
            .facts
            .push(format!("本次对话修改过文件：{}", writes.join("、")));
    }
    write(ctx, &response)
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
            Ok(Some(Err("the machine left".to_string()))),
            "the caller waiting on the machine that left hears why"
        );
        assert!(
            matches!(kept.try_recv(), Ok(None)),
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
            let reason = answer.try_recv().unwrap().unwrap().unwrap_err();
            assert_eq!(reason, "the instance retired");
        }
        assert!(lock().is_empty());
    }

    #[test]
    fn machine_and_write_facts_are_extracted_and_deduplicated() {
        use crate::ride::std_provider::types::{Prompt, Role, ToolCall};
        let entries = vec![
            Prompt {
                role: Role::User,
                content: vec![
                    ContentBlock::Info("[machine: m1@x:/a]".into()),
                    ContentBlock::Text("hi".into()),
                ],
                extra_json: None,
            },
            Prompt {
                role: Role::Assistant,
                content: vec![
                    ContentBlock::ToolCall(ToolCall {
                        id: "c1".into(),
                        name: "write".into(),
                        input_json: serde_json::json!({ "path": "/tmp/a.rs" }).to_string(),
                        display: None,
                    }),
                    ContentBlock::ToolCall(ToolCall {
                        id: "c2".into(),
                        name: "bash".into(),
                        input_json: serde_json::json!({ "machine": "m2@y:/b" }).to_string(),
                        display: None,
                    }),
                    ContentBlock::ToolCall(ToolCall {
                        id: "c3".into(),
                        name: "bash".into(),
                        input_json: serde_json::json!({ "machine": "m1@x:/a" }).to_string(),
                        display: None,
                    }),
                ],
                extra_json: None,
            },
        ];
        let (machines, writes) = collect_dispatch_facts(&entries);
        assert_eq!(machines, vec!["m2@y:/b", "m1@x:/a"]);
        assert_eq!(writes, vec!["/tmp/a.rs"]);
    }
}
