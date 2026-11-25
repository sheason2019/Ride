//! Machine routing on both tables. The kernel side owns the live registry and
//! dispatches calls addressed to a peer; the client side records its identity
//! and enriches prompts. Tools are executed only by `ride-mod-coding`.

mod dispatch;
mod machines;

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_protocol::ext::{
    ExtHttpRequest, ExtHttpResponse, InstructionFrame, InstructionSection, PromptExtraFrame,
    ToolCatalogFrame, ToolExecuteFrame,
};
use crate::ride::std_protocol::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use futures::StreamExt;
use machines::DispatchStream;
use machines::{Call, Machines};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;
use std::time::Duration;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../../ride-std/wit/protocol.wit", "../../ride-std/wit/wasi/clocks.wit", "wit"],
    world: "ride:mod-machines/machines-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct MachinesComponent;

static MACHINES: LazyLock<Machines> = LazyLock::new(Machines::default);
/// The own-link attachment must outlive `init`, otherwise `Attachment::drop`
/// unregisters this Machine before any call can be dispatched to it.
static OWN: LazyLock<std::sync::Mutex<Option<machines::Attachment>>> =
    LazyLock::new(|| std::sync::Mutex::new(None));
/// Feeds of live links, cancelled when their link goes away or at teardown.
static FEEDS: LazyLock<
    std::sync::Mutex<
        std::collections::HashMap<String, wit_bindgen::rt::async_support::JoinHandle<()>>,
    >,
> = LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
const DISPATCH_TIMEOUT: Duration = Duration::from_secs(300);

/// Send one machine-dispatch frame out through `egress`. This crate's only
/// egress shape, so it is spelled once; every call gets a fresh context, never
/// the inbound chain whose frame it must leave alone.
async fn send_dispatch(to: Option<&str>, text: &str) {
    let ctx = Context::new();
    ctx.set_value("channel", b"dispatch".as_slice());
    ctx.set_value("frame", text.as_bytes());
    if let Some(to) = to {
        ctx.set_value("to", to.as_bytes());
    }
    let _ = crate::ride::kernel::ride_network_host::emit("egress".to_string(), &ctx).await;
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MachinesInput {}

impl exports::ride::kernel::ride_network_guest::Guest for MachinesComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            "ride-std::ext::tool-catalog" => catalog(ctx).await,
            "ride-std::ext::tool-execute" => execute(ctx).await,
            "ride-std::ext::instruction" => instruction(ctx).await,
            "ride-std::ext::http" => http(ctx).await,
            "ride-std::ext::prompt-extra" => prompt_extra(ctx).await,
            "dispatch" => dispatch_frame(ctx).await,
            "link-gone" => link_gone(ctx).await,
            other => Err(format!("ride-mod-machines does not listen on `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for MachinesComponent {
    async fn init() -> Result<(), String> {
        let env = crate::ride::kernel::sys::env();
        // Register this instance so `list()` and `dispatch()` have a real link.
        let (attachment, mut rx) = MACHINES.attach(
            &env.connect_id,
            Some(&env.machine_code),
            &env.cwd,
            &env.os,
            &env.arch,
        );
        *OWN.lock().unwrap_or_else(|e| e.into_inner()) = Some(attachment);
        // Drain the own feed: frames addressed to a peer leave on `egress`.
        let guard = wit_bindgen::rt::async_support::spawn_local(async move {
            while let Some(message) = rx.recv().await {
                let text = serde_json::to_string(&message).unwrap_or_default();
                send_dispatch(None, &text).await;
            }
        });
        FEEDS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(env.connect_id.clone(), guard);
        Ok(())
    }
    async fn teardown() -> Result<(), String> {
        for (_, mut guard) in FEEDS.lock().unwrap_or_else(|e| e.into_inner()).drain() {
            guard.cancel();
        }
        OWN.lock().unwrap_or_else(|e| e.into_inner()).take();
        Ok(())
    }
}

export!(MachinesComponent);

fn machines_spec() -> ToolSpec {
    ToolSpec {
        name: "machines".into(),
        description: "列出当前已连接的机器及其目录。".into(),
        input_schema_json: serde_json::to_string(&schemars::schema_for!(MachinesInput))
            .unwrap_or_default(),
        display: Some(ToolDisplayMeta {
            verb: Some("machines".into()),
            style: ToolDisplayStyle::Code,
            tail_preview: false,
            summary_key: None,
            location_key: None,
        }),
    }
}

async fn catalog(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    // Let coding add its tools first, then make each addressable by machine.
    ctx.next().await?;
    let carried = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .unwrap_or_default();
    let mut frame: ToolCatalogFrame =
        serde_json::from_slice(&carried).map_err(|err| err.to_string())?;
    for spec in &mut frame.specs {
        if let Ok(mut schema) = serde_json::from_str::<Value>(&spec.input_schema_json)
            && let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut)
        {
            properties.insert("machine".into(), Value::Bool(true));
            spec.input_schema_json = serde_json::to_string(&schema).unwrap_or_default();
        }
    }
    if !frame.specs.iter().any(|spec| spec.name == "machines") {
        frame.specs.push(machines_spec());
    }
    let encoded = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded.as_slice());
    Ok(())
}

async fn execute(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let frame: ToolExecuteFrame = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let input: Value = serde_json::from_str(&frame.arguments_json).unwrap_or(Value::Null);
    if frame.tool_name == "machines" {
        let mut answer = frame;
        answer.content_json = serde_json::to_string(&vec![ContentBlock::Text(
            serde_json::to_string_pretty(&MACHINES.list()).unwrap_or_default(),
        )])
        .map_err(|err| err.to_string())?;
        answer.handled = true;
        let bytes = serde_json::to_vec(&answer).map_err(|err| err.to_string())?;
        ctx.set_value("response", bytes.as_slice());
        return Ok(());
    }
    let Some(address) = input
        .get("machine")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        // No machine named: the call belongs to a local tool.
        return ctx.next().await;
    };
    let (connection, cwd) = machines::parse_machine_url(&address)?;
    let mut call_input = input;
    if let Some(map) = call_input.as_object_mut() {
        map.remove("machine");
    }
    let call = Call {
        agent_id: frame.agent_id.clone(),
        vision: frame.vision,
        subagent: frame.subagent,
        cwd: Some(cwd),
        tool: frame.tool_name.clone(),
        input: call_input,
    };
    let stream: DispatchStream = MACHINES.dispatch(&connection, call, DISPATCH_TIMEOUT);
    let mut answer = frame;
    collect_dispatch(stream, &mut answer).await;
    answer.handled = true;
    let bytes = serde_json::to_vec(&answer).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn collect_dispatch(mut stream: DispatchStream, frame: &mut ToolExecuteFrame) {
    let mut content = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            machines::DispatchFrame::Done(blocks) => content = blocks,
            machines::DispatchFrame::Error(err) => {
                frame.is_error = true;
                content = vec![ContentBlock::Text(err)];
            }
            machines::DispatchFrame::OutputDelta(_) => {}
        }
    }
    frame.content_json = serde_json::to_string(&content).unwrap_or_else(|_| "[]".into());
}

async fn instruction(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    ctx.next().await?;
    let carried = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: InstructionFrame =
        serde_json::from_slice(&carried).map_err(|err| err.to_string())?;
    frame.sections.push(InstructionSection {
        id: "machines".into(),
        priority: 20,
        content: "多机环境下，用 `machines` 查看可用机器；工具参数中的 `machine` 可指定在哪台机器上执行。".into(),
    });
    let encoded = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded.as_slice());
    Ok(())
}

async fn http(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let request: ExtHttpRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if request.module != "machines" {
        return ctx.next().await;
    }
    let response = ExtHttpResponse {
        status: 200,
        handled: true,
        content_type: "application/json".into(),
        body: serde_json::to_vec(&json!({ "machines": MACHINES.list() }))
            .map_err(|err| err.to_string())?,
    };
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn prompt_extra(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    type Extra = std::collections::BTreeMap<String, Value>;
    ctx.next().await?;
    let carried = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: PromptExtraFrame =
        serde_json::from_slice(&carried).map_err(|err| err.to_string())?;
    let mut extra: Extra = frame
        .extra_json
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    extra
        .entry("source".into())
        .or_insert_with(|| Value::String("user".into()));
    let env = crate::ride::kernel::sys::env();
    if !env.machine_code.is_empty() {
        let machine = format!("{}@{}:{}", env.machine_code, env.connect_id, env.cwd);
        extra
            .entry("machine".into())
            .or_insert_with(|| Value::String(machine));
    }
    extra.entry("time".into()).or_insert_with(|| {
        Value::String(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
    });
    frame.extra_json = serde_json::to_string(&extra).ok();
    let encoded = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded.as_slice());
    Ok(())
}

async fn dispatch_frame(
    ctx: &crate::ride::kernel::ride_network_host::Context,
) -> Result<(), String> {
    // A frame on the feed carries a dispatch request or a result. Results are
    // delivered to the call waiting in the registry; requests are answered by
    // this side's coding bundle on its own bus (client half).
    let raw = ctx.get_value("frame").unwrap_or_default();
    let text = String::from_utf8_lossy(&raw).into_owned();
    // A fresh peer opens the feed with a form-encoded identity line, not
    // JSON. Register it and send its dispatch messages out through `egress`
    // addressed to that peer, so a remote machine can actually receive work.
    if text.contains('=') && text.contains('&') && !text.trim_start().starts_with('{') {
        let mut fields = std::collections::HashMap::new();
        for (key, value) in form_urlencoded::parse(raw.as_slice()) {
            fields.insert(key.into_owned(), value.into_owned());
        }
        // The host names the link in `peer`; use the same key `link_gone`
        // removes so a disconnect hits the right feed and registry entry.
        let peer = String::from_utf8(ctx.get_value("peer").unwrap_or_default()).unwrap_or_default();
        let peer = if peer.is_empty() {
            fields.get("connect_id").cloned().unwrap_or_default()
        } else {
            peer
        };
        let (attachment, mut inbox) = MACHINES.attach(
            &peer,
            fields.get("machine").map(String::as_str),
            fields.get("cwd").map(String::as_str).unwrap_or(""),
            fields.get("os").map(String::as_str).unwrap_or(""),
            fields.get("arch").map(String::as_str).unwrap_or(""),
        );
        // Keep the attachment alive with its feed task, then send what the
        // local registry hands us back to exactly this peer.
        let feed_peer = peer.clone();
        let guard = wit_bindgen::rt::async_support::spawn_local(async move {
            let _attachment = attachment;
            let peer = feed_peer;
            while let Some(message) = inbox.recv().await {
                let line = serde_json::to_string(&message).unwrap_or_default();
                send_dispatch(Some(&peer), &line).await;
            }
        });
        FEEDS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(peer.clone(), guard);
        return Ok(());
    }
    let frame: Value = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if frame.get("kind").and_then(Value::as_str) == Some("dispatch") {
        let call: machines::MachineCall =
            serde_json::from_value(frame.get("call").cloned().unwrap_or_default())
                .map_err(|err| err.to_string())?;
        let task_id = frame
            .get("task_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let budget = Duration::from_millis(
            frame
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(300_000),
        );
        let mut results = dispatch::run(call, budget);
        while let Some(outcome) = results.next().await {
            let payload = json!({
                "task_id": task_id,
                "result": serde_json::to_value(&outcome).unwrap_or_default(),
            });
            let text = serde_json::to_string(&payload).map_err(|err| err.to_string())?;
            send_dispatch(None, &text).await;
        }
        return Ok(());
    }
    if let Some(task_id) = frame.get("task_id").and_then(Value::as_str)
        && let Some(result) = frame.get("result")
    {
        let outcome = match result.get("kind").and_then(Value::as_str) {
            Some("done") => machines::DispatchFrame::Done(
                serde_json::from_value(result.get("content").cloned().unwrap_or_default())
                    .unwrap_or_default(),
            ),
            _ => machines::DispatchFrame::Error(
                result
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("failed")
                    .to_string(),
            ),
        };
        let _ = MACHINES.deliver(task_id, outcome);
        return Ok(());
    }
    Ok(())
}

/// A dropped link: stop its feed task and forget its machine and owed calls.
async fn link_gone(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let peer = String::from_utf8(ctx.get_value("peer").unwrap_or_default()).unwrap_or_default();
    if let Some(mut guard) = FEEDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&peer)
    {
        guard.cancel();
    }
    MACHINES.detach(&peer);
    Ok(())
}
