//! The six local coding tools, copied whole from `ride-std-machine/src/tools/*`
//! and `rt.rs`. One wasm is mounted on both tables: the kernel module exposes
//! the tools, and the client module answers calls delegated to this machine.

mod rt;
#[path = "tools_mod.rs"]
mod tools;
mod tools_contract;

use futures::StreamExt;
use ride_std_core::channels::{EXT_COMPACTION_FACTS, EXT_TOOL_CATALOG, EXT_TOOL_EXECUTE};
use ride_std_core::frame::unwind_chain;
use ride_std_core::types::{Caller, ToolEvent};
use ride_std_core::types::{
    CompactionFactsFrame, ContentBlock, ToolCatalogFrame, ToolDisplayMeta, ToolDisplayStyle,
};
use serde_json::{Value, json};

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../../ride-std/wit/wasi/clocks.wit", "wit"],
    world: "ride:mod-coding/coding-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub use crate::ride::kernel::types::BusError;
ride_std_core::impl_bus_error!(BusError);
ride_std_core::impl_refusal!(BusError);
ride_std_core::impl_frame_chain!(
    crate::ride::kernel::ride_network_host::Context,
    crate::ride::kernel::ride_network_host::emit
);

pub struct CodingComponent;

const CLAIMED: [&str; 6] = ["bash", "read", "write", "edit", "grep", "glob"];

impl exports::ride::kernel::ride_network_guest::Guest for CodingComponent {
    async fn handle(
        channel: String,
        ctx: &crate::ride::kernel::ride_network_host::Context,
    ) -> Result<(), String> {
        match channel.as_str() {
            EXT_TOOL_CATALOG => catalog(ctx).await,
            EXT_TOOL_EXECUTE => execute(ctx).await,
            EXT_COMPACTION_FACTS => facts(ctx).await,
            other => Err(format!("ride-mod-coding does not listen on `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for CodingComponent {
    async fn init() -> Result<(), String> {
        rt::refresh_host_env().await;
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

fn caller(agent_id: String, vision: bool, subagent: bool, cwd: Option<String>) -> Caller {
    Caller {
        agent_id,
        vision,
        subagent,
        cwd: cwd.map(std::path::PathBuf::from),
    }
}

async fn catalog(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    unwind_chain::<ToolCatalogFrame, _>(ctx, |frame| {
        let who = caller(
            frame.agent_id.clone(),
            frame.vision,
            frame.subagent,
            frame.cwd.clone(),
        );
        for mut spec in tools::tools(&who).into_iter().map(|tool| tool.spec()) {
            // The tool table carries schemas only; presentation is owned here
            // so no shell has to guess a verb from a tool name.
            spec.display = Some(display_for(&spec.name));
            if !frame.specs.iter().any(|held| held.name == spec.name) {
                frame.specs.push(spec);
            }
        }
    })
    .await
}

async fn execute(ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
    use ride_std_core::channel::ToolExecuteFrame;
    let raw = ctx.get_value("frame").unwrap_or_default();
    let frame: ToolExecuteFrame = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    // Never claim a tool this bundle does not own: the rest of the onion has
    // persona, sub-agent, sources and media tools to run.
    if !CLAIMED.contains(&frame.tool_name.as_str()) {
        return ctx.next().await;
    }

    let who = caller(
        frame.agent_id.clone(),
        frame.vision,
        frame.subagent,
        frame.cwd.clone(),
    );
    let tool = tools::tools(&who)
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
                if let Some(sink) = &frame.output_sink {
                    let _ = ride_std_core::frame::emit_event(
                        sink,
                        &json!({ "call_id": frame.call_id, "delta": delta }),
                        ctx,
                    )
                    .await;
                }
            }
            ToolEvent::Done(answer) => match answer {
                Ok(blocks) => content = blocks,
                Err(err) => {
                    is_error = true;
                    content = vec![ContentBlock::Text {
                        text: err.to_string(),
                    }];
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
    unwind_chain::<CompactionFactsFrame, _>(ctx, |frame| {
        let writes = frame
            .entries
            .iter()
            .flat_map(|prompt| prompt.tool_calls())
            .filter(|call| matches!(call.name.as_str(), "write" | "edit"))
            .filter_map(|call| {
                call.input
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
            .collect::<Vec<_>>();
        if !writes.is_empty() {
            frame
                .facts
                .push(format!("本次对话修改过文件：{}", writes.join("、")));
        }
    })
    .await
}
