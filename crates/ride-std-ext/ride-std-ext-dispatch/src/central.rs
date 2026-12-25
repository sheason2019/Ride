//! Central dispatch handlers: tool catalog, direct streaming RPC dispatch to
//! peer machines via `bus::request_stream`, and compaction facts.

use crate::ride::kernel::bus::{self, Delivery, RequestNode, RequestOptions};
use crate::ride::std_agent::ext::{
    CompactionFactsRequest, CompactionFactsResponse, ToolCatalogRequest, ToolCatalogResponse,
    ToolExecuteRequest, ToolExecuteResponse,
};
use crate::ride::std_provider::types::ContentBlock;
use crate::tool_types::{CLAIMED, answered, display_for};
use crate::wire::{self, RemoteExecuteChunk, RemoteExecuteRequest};
use serde_json::Value;

const DISPATCH_TIMEOUT_MS: u64 = 300_000;
const TOOL_OUTPUT_CHANNEL: &str = "ghcr.io/sheason2019/ride-std-agent#ext/tool-output";

/// Dispatches `request` to `peer` using a single Zenoh multi-reply streaming
/// query (`bus::request_stream`). Live `ToolOutputEvent` chunks arrive in-band
/// and the stream closes on `Done { response }`, error, or peer disconnect.
pub(crate) async fn dispatch(
    peer: &str,
    request: ToolExecuteRequest,
    cwd: Option<String>,
    trace_id: Option<u64>,
) -> ToolExecuteResponse {
    let payload = match serde_json::to_vec(&RemoteExecuteRequest { request, cwd }) {
        Ok(bytes) => bytes,
        Err(err) => return answered(Err(err.to_string())),
    };
    let mut stream = match bus::request_stream(
        wire::EXECUTE_CHANNEL.to_string(),
        payload,
        RequestOptions {
            node: RequestNode::Peer(peer.to_string()),
            allow_draining: false,
            target: None,
            timeout_ms: Some(DISPATCH_TIMEOUT_MS),
            trace_id,
        },
    )
    .await
    {
        Ok(stream) => stream,
        Err(err) => return answered(Err(err)),
    };
    while let Some(item) = stream.next().await {
        let bytes = match item {
            Ok(bytes) => bytes,
            Err(err) => return answered(Err(err)),
        };
        match serde_json::from_slice::<RemoteExecuteChunk>(&bytes) {
            Ok(RemoteExecuteChunk::Output { event }) => {
                crate::tool_types::emit_tool_output(TOOL_OUTPUT_CHANNEL, &event).await;
            }
            Ok(RemoteExecuteChunk::Done { response }) => return response,
            Err(err) => {
                return answered(Err(format!("invalid remote execute chunk: {err}")));
            }
        }
    }
    answered(Err("the machine closed the execution stream".to_string()))
}

fn encode(value: impl serde::Serialize) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&value).map_err(|err| err.to_string())
}

pub(crate) async fn catalog(d: &Delivery) -> Result<Vec<u8>, String> {
    let _: ToolCatalogRequest =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let mut specs = Vec::new();
    for mut spec in crate::tools::specs() {
        spec.display = Some(display_for(&spec.name));
        specs.push(spec);
    }
    crate::machines::offered(&mut specs);
    if !specs.iter().any(|spec| spec.name == "machines") {
        specs.push(crate::machines::machines_spec());
    }
    encode(&ToolCatalogResponse { specs })
}

fn is_trusted_agent_caller(caller: &str) -> bool {
    caller == "ghcr.io/sheason2019/ride-std-agent" || caller.starts_with("host/")
}

fn exec_permission_detail(tool_name: &str, input: &Value, machine: Option<&str>) -> String {
    let summary = match tool_name {
        "bash" => input
            .get("command")
            .and_then(Value::as_str)
            .map(|c| c.chars().take(160).collect::<String>())
            .unwrap_or_default(),
        "write" | "edit" => input
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    };
    match (machine, summary.is_empty()) {
        (Some(m), false) => format!("{tool_name} ({m}): {summary}"),
        (Some(m), true) => format!("{tool_name} ({m})"),
        (None, false) => format!("{tool_name}: {summary}"),
        (None, true) => tool_name.to_string(),
    }
}

pub(crate) async fn execute(d: &Delivery) -> Result<Vec<u8>, String> {
    let caller = d.meta().caller;
    if !is_trusted_agent_caller(&caller) {
        return Err(format!(
            "forbidden: caller `{caller}` cannot invoke dispatch tool-execute"
        ));
    }
    let mut request: ToolExecuteRequest =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    if request.tool_name == "machines" {
        let listed =
            serde_json::to_vec_pretty(&serde_json::json!({ "machines": crate::machines::list() }))
                .unwrap_or_default();
        return encode(answered(Ok(vec![ContentBlock::Text(
            String::from_utf8_lossy(&listed).into_owned(),
        )])));
    }
    if !CLAIMED.contains(&request.tool_name.as_str()) {
        return encode(answered(Err(format!(
            "unknown tool: {}",
            request.tool_name
        ))));
    }
    let mut input: Value = serde_json::from_str(&request.arguments_json).unwrap_or(Value::Null);
    let target = input
        .as_object_mut()
        .and_then(|input| input.remove(crate::machines::TARGET_FIELD));
    if matches!(request.tool_name.as_str(), "bash" | "write" | "edit") {
        let machine_label = target.as_ref().and_then(Value::as_str);
        let detail = exec_permission_detail(&request.tool_name, &input, machine_label);
        if let Err(err) = d
            .require_permission("tools/exec".to_string(), Some(detail))
            .await
        {
            return encode(answered(Err(err)));
        }
    }
    let response = match target {
        Some(Value::String(target)) => match crate::machines::parse_machine_url(&target) {
            Ok((machine_code, cwd)) => match crate::machines::resolve(&machine_code, &cwd) {
                Ok(crate::machines::Route::Local) => {
                    request.arguments_json = input.to_string();
                    crate::tools::run_local(request, Some(cwd)).await
                }
                Ok(crate::machines::Route::Remote(peer)) => {
                    request.arguments_json = input.to_string();
                    dispatch(&peer, request, Some(cwd), Some(d.trace_id())).await
                }
                Err(reason) => answered(Err(reason)),
            },
            Err(reason) => answered(Err(reason)),
        },
        Some(_) => answered(Err(format!(
            "`{}` 是一个机器 URL：`<machine-code>:<directory>`",
            crate::machines::TARGET_FIELD
        ))),
        None => answered(Err(format!(
            "这个工具需要 `{}`：给出机器 URL，形如 `mq7f3a:/a/dir`",
            crate::machines::TARGET_FIELD
        ))),
    };
    encode(response)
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

pub(crate) async fn facts(d: &Delivery) -> Result<Vec<u8>, String> {
    let request: CompactionFactsRequest =
        serde_json::from_slice(&d.payload()).map_err(|err| err.to_string())?;
    let mut facts = Vec::new();
    let (machines, writes) = collect_dispatch_facts(&request.entries);
    if !machines.is_empty() {
        let quoted: Vec<String> = machines.iter().map(|m| format!("`{m}`")).collect();
        facts.push(format!(
            "- **最近使用的 machine URL**：{}",
            quoted.join("、")
        ));
    }
    if !writes.is_empty() {
        facts.push(format!("本次对话修改过文件：{}", writes.join("、")));
    }
    if facts.is_empty() {
        return Ok(Vec::new());
    }
    encode(&CompactionFactsResponse { facts })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_and_write_facts_are_extracted_and_deduplicated() {
        use crate::ride::std_provider::types::{Prompt, Role, ToolCall};
        let entries = vec![
            Prompt {
                role: Role::User,
                content: vec![
                    ContentBlock::Info("[machine: m1:/a]".into()),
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
                        input_json: serde_json::json!({ "machine": "m2:/b" }).to_string(),
                        display: None,
                    }),
                    ContentBlock::ToolCall(ToolCall {
                        id: "c3".into(),
                        name: "bash".into(),
                        input_json: serde_json::json!({ "machine": "m1:/a" }).to_string(),
                        display: None,
                    }),
                ],
                extra_json: None,
            },
        ];
        let (machines, writes) = collect_dispatch_facts(&entries);
        assert_eq!(machines, vec!["m2:/b", "m1:/a"]);
        assert_eq!(writes, vec!["/tmp/a.rs"]);
    }
}
