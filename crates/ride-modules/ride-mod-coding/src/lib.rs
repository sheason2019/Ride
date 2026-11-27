//! The six local coding tools, copied whole from `ride-std-machine/src/tools/*`
//! and `rt.rs`. One wasm is mounted on both tables: the kernel module exposes
//! the tools, and the client module answers calls delegated to this machine.

mod rt;
#[path = "tools_mod.rs"]
mod tools;
mod tools_contract;

use crate::ride::std_protocol::ext::{
    CompactionFactsFrame, ToolCatalogFrame, ToolExecuteFrame, ToolOutputEvent,
};
use crate::ride::std_protocol::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle};
use crate::tools_contract::ToolEvent;
use futures::StreamExt;
use serde_json::Value;

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../../ride-std/wit/protocol.wit", "../../ride-std/wit/wasi/clocks.wit", "wit"],
    world: "ride:mod-coding/coding-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct CodingComponent;

const CLAIMED: [&str; 6] = ["bash", "read", "write", "edit", "grep", "glob"];

impl exports::ride::kernel::ride_network_guest::Guest for CodingComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            "ride-std::ext::tool-catalog" => catalog(ctx).await,
            "ride-std::ext::tool-execute" => execute(ctx).await,
            "ride-std::ext::compaction-facts" => facts(ctx).await,
            other => Err(format!("ride-mod-coding does not listen on `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for CodingComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }
    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

export!(CodingComponent);

/// The six tools' presentation metadata, spelled once. `summary_key` names the
/// argument that makes a one-line card; `location_key` names the path shown
/// beside it; `tail_preview` says a long output is read from its end.
fn display_for(name: &str) -> ToolDisplayMeta {
    use ToolDisplayStyle::{Code, Path};
    let (verb, style, tail, summary, location): (
        &str,
        ToolDisplayStyle,
        bool,
        Option<&str>,
        Option<&str>,
    ) = match name {
        "bash" => ("run", Code, true, Some("command"), None),
        "read" => ("read", Path, false, Some("path"), Some("path")),
        "write" => ("write", Path, false, Some("path"), Some("path")),
        "edit" => ("edit", Path, false, Some("path"), Some("path")),
        "grep" | "glob" => ("search", Code, false, Some("pattern"), Some("path")),
        _ => (name, Code, false, None, None),
    };
    ToolDisplayMeta {
        verb: Some(verb.into()),
        style,
        tail_preview: tail,
        summary_key: summary.map(str::to_string),
        location_key: location.map(str::to_string),
    }
}

async fn catalog(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    ctx.next().await?;
    let wire = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: ToolCatalogFrame =
        serde_json::from_slice(&wire).map_err(|err| err.to_string())?;
    for mut spec in tools::tools(
        frame.vision,
        frame.cwd.clone().map(std::path::PathBuf::from),
    )
    .into_iter()
    .map(|tool| tool.spec())
    {
        // The tool table carries schemas only; presentation is owned here
        // so no shell has to guess a verb from a tool name.
        spec.display = Some(display_for(&spec.name));
        if !frame.specs.iter().any(|held| held.name == spec.name) {
            frame.specs.push(spec);
        }
    }
    let written = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", written.as_slice());
    Ok(())
}

async fn execute(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let frame: ToolExecuteFrame = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    // Never claim a tool this bundle does not own: the rest of the onion has
    // persona, sub-agent, sources and media tools to run.
    if !CLAIMED.contains(&frame.tool_name.as_str()) {
        return ctx.next().await;
    }

    let tool = tools::tools(
        frame.vision,
        frame.cwd.clone().map(std::path::PathBuf::from),
    )
    .into_iter()
    .find(|tool| tool.spec().name == frame.tool_name)
    .ok_or_else(|| format!("unknown tool `{}`", frame.tool_name))?;
    let input: Value = serde_json::from_str(&frame.arguments_json).unwrap_or(Value::Null);
    let mut content = Vec::new();
    let mut is_error = false;
    let mut stream = tool.call(input);
    while let Some(event) = stream.next().await {
        match event {
            ToolEvent::OutputDelta(delta) => {
                // Streamed output goes to the caller-named sink when one was
                // given; the terminal content is what this frame carries.
                if let Some(sink) = &frame.output_sink
                    && let Ok(bytes) = serde_json::to_vec(&ToolOutputEvent {
                        agent_id: frame.agent_id.clone(),
                        call_id: frame.call_id.clone(),
                        delta,
                    })
                {
                    // A delta belongs on the caller's stream, not on the frame
                    // this listener is carrying through the onion.
                    let out = crate::ride::kernel::ride_network_host::Context::new();
                    out.set_value("frame", &bytes);
                    out.set_value("callback", b"1".as_slice());
                    let _ =
                        crate::ride::kernel::ride_network_host::emit(sink.to_string(), &out).await;
                }
            }
            ToolEvent::Done(answer) => match answer {
                Ok(blocks) => content = blocks,
                Err(err) => {
                    is_error = true;
                    content = vec![ContentBlock::Text(err.to_string())];
                }
            },
        }
    }
    let mut answer = frame;
    answer.content_json = serde_json::to_string(&content).map_err(|err| err.to_string())?;
    answer.is_error = is_error;
    answer.handled = true;
    let bytes = serde_json::to_vec(&answer).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

async fn facts(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    ctx.next().await?;
    let wire = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: CompactionFactsFrame =
        serde_json::from_slice(&wire).map_err(|err| err.to_string())?;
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
    let written = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", written.as_slice());
    Ok(())
}
