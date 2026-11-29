//! Dispatch: the six machine tools and the road a call takes to one. One wasm
//! is mounted twice — `ride-std-dispatch-server` on the kernel table,
//! `ride-std-dispatch-client` on a client's — and the bundle's `listens` say
//! which channels reach which; here the two halves are two files over one
//! shared body.
//!
//! Shared (`machines`, `wire`, the tools): what a `machine` URL is and the
//! schema field it is placed as, the machines this instance can name, the
//! `dispatch` channel a call travels on, and `run_local` — the one road a
//! call takes on this machine whether it came from the agent here or from a
//! peer.
//!
//! Server (`server`, `listing`): the catalog with the URL placed in each tool,
//! each call routed to the machine it names, the calls out to a machine held
//! until their frames come back, the kernel's `machine::join` / `leave` kept
//! as the listing, and how the listing is shown.
//!
//! Client (`client`): where this machine is, for the prompt a client sends.

mod client;
mod listing;
mod machines;
mod rt;
mod server;
#[path = "tools_mod.rs"]
mod tools;
mod tools_contract;
mod wire;

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_agent::agent::ToolExecuteFrame;
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use crate::ride::std_workspace::ext::ToolOutputEvent;
use crate::tools_contract::ToolEvent;
use futures::StreamExt;
use serde_json::Value;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-dispatch/dispatch-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

pub struct DispatchComponent;

impl exports::ride::kernel::ride_network_guest::Guest for DispatchComponent {
    async fn handle(channel: String, ctx: &Context) -> Result<(), String> {
        let frame = || ctx.get_value("frame").unwrap_or_default();
        let peer = || {
            ctx.get_value("peer")
                .and_then(|value| String::from_utf8(value).ok())
                .unwrap_or_default()
        };
        match channel.as_str() {
            "ride-std::ext::tool-catalog" => server::catalog(ctx).await,
            "ride-std::ext::tool-execute" => server::execute(ctx).await,
            "ride-std::ext::compaction-facts" => server::facts(ctx).await,
            "ride-std::ext::instruction" => listing::instruction(ctx).await,
            "ride-std::ext::http" => listing::http(ctx).await,
            machines::JOIN => {
                machines::joined(&peer(), &frame());
                Ok(())
            }
            machines::LEAVE => {
                machines::left(&peer());
                server::fail_owed(&peer(), "the machine left");
                Ok(())
            }
            "ride-std::ext::prompt-extra" => client::prompt_extra(ctx).await,
            wire::CHANNEL => server::serve(&peer(), ctx).await,
            other => Err(format!("ride-std-dispatch does not listen on `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for DispatchComponent {
    async fn init() -> Result<(), String> {
        machines::init();
        Ok(())
    }
    async fn teardown() -> Result<(), String> {
        server::retire_every_caller();
        Ok(())
    }
}

export!(DispatchComponent);

/// The tools that take a machine URL, by name.
pub const CLAIMED: [&str; 6] = ["bash", "read", "write", "edit", "grep", "glob"];

/// The six tools' specs for a call with this `vision` and `cwd`, as the
/// catalog offers them — before the machine URL is placed in each.
pub fn specs(vision: bool, cwd: Option<std::path::PathBuf>) -> Vec<ToolSpec> {
    tools::tools(vision, cwd)
        .into_iter()
        .map(|tool| tool.spec())
        .collect()
}

/// The six tools' presentation metadata, spelled once. `summary_key` names the
/// argument that makes a one-line card; `location_key` names the path shown
/// beside it; `tail_preview` says a long output is read from its end.
pub fn display_for(name: &str) -> ToolDisplayMeta {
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

/// A frame as its call ended: `answer` as the content, `handled` set.
pub fn answered(
    frame: ToolExecuteFrame,
    answer: Result<Vec<ContentBlock>, String>,
) -> ToolExecuteFrame {
    let (content, is_error) = match answer {
        Ok(blocks) => (blocks, false),
        Err(reason) => (vec![ContentBlock::Text(reason)], true),
    };
    ToolExecuteFrame {
        content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        is_error,
        handled: true,
        ..frame
    }
}

/// Run one of the six tools here, streaming what it prints to the caller's
/// sink when it named one; the frame comes back as it ended.
pub async fn run_local(frame: ToolExecuteFrame) -> ToolExecuteFrame {
    let tool = tools::tools(
        frame.vision,
        frame.cwd.clone().map(std::path::PathBuf::from),
    )
    .into_iter()
    .find(|tool| tool.spec().name == frame.tool_name);
    let Some(tool) = tool else {
        let reason = format!("this machine has no tool `{}`", frame.tool_name);
        return answered(frame, Err(reason));
    };
    let input: Value = serde_json::from_str(&frame.arguments_json).unwrap_or(Value::Null);
    let mut events = tool.call(input);
    let answer = loop {
        match events.next().await {
            Some(ToolEvent::Done(answer)) => {
                break answer.map_err(|err| err.to_string());
            }
            Some(ToolEvent::OutputDelta(delta)) => {
                // Streamed output goes to the caller-named sink when one was
                // given; the terminal content is what the frame carries.
                if let Some(sink) = &frame.output_sink
                    && let Ok(bytes) = serde_json::to_vec(&ToolOutputEvent {
                        agent_id: frame.agent_id.clone(),
                        call_id: frame.call_id.clone(),
                        delta,
                    })
                {
                    // A delta belongs on the caller's stream, not on the frame
                    // this listener is carrying through the onion.
                    let out = Context::new();
                    out.set_value("frame", &bytes);
                    out.set_value("callback", b"1".as_slice());
                    let _ =
                        crate::ride::kernel::ride_network_host::emit(sink.to_string(), &out).await;
                }
            }
            None => break Err("the tool ended without an answer".to_string()),
        }
    };
    answered(frame, answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_agent::agent::ToolExecuteFrame;

    /// A frame of a call to `tool`, as the agent would send one: nothing run,
    /// nothing answered.
    pub(crate) fn frame(tool: &str) -> ToolExecuteFrame {
        ToolExecuteFrame {
            state: Vec::new(),
            agent_id: "agent".into(),
            call_id: "call".into(),
            tool_name: tool.into(),
            arguments_json: "{}".into(),
            content_json: String::new(),
            is_error: false,
            vision: false,
            subagent: false,
            output_sink: None,
            cwd: None,
            handled: false,
            display: None,
        }
    }

    #[test]
    fn a_frame_that_failed_before_a_tool_ran_is_an_error_answer() {
        let failed = answered(frame("bash"), Err("no such machine".to_string()));
        assert!(failed.handled);
        assert!(failed.is_error);
        assert_eq!(failed.tool_name, "bash");
        let content: Vec<ContentBlock> = serde_json::from_str(&failed.content_json).unwrap();
        assert_eq!(content, vec![ContentBlock::Text("no such machine".into())]);
    }

    #[test]
    fn a_tool_is_shown_by_its_own_verb_and_its_own_path() {
        let bash = display_for("bash");
        assert_eq!(bash.verb.as_deref(), Some("run"));
        assert_eq!(bash.summary_key.as_deref(), Some("command"));
        assert!(bash.tail_preview, "a long output is read from its end");
        let read = display_for("read");
        assert_eq!(read.verb.as_deref(), Some("read"));
        assert_eq!(read.location_key.as_deref(), Some("path"));
        assert!(!read.tail_preview);
        let grep = display_for("grep");
        assert_eq!(grep.verb.as_deref(), Some("search"));
        assert_eq!(grep.summary_key.as_deref(), Some("pattern"));
        assert_eq!(grep.location_key.as_deref(), Some("path"));
    }

    #[test]
    fn a_tool_that_is_not_ours_is_shown_by_its_name() {
        let other = display_for("machines");
        assert_eq!(other.verb.as_deref(), Some("machines"));
        assert!(other.summary_key.is_none());
    }
}
