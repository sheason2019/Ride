//! The tools the daemon registers. The dispatch tools are what every client's
//! connection runs, and what the server runs itself. An agent of the
//! workspace is offered, beside the workspace's own tools, each dispatch tool
//! run where its call says, and `connections`, run in place: where a call can
//! run.

mod anchors;
mod attach;
mod dispatch_tool;
mod media;
mod reload;
mod sources;

pub use dispatch_tool::{BashOutcome, ImageOutcome};
pub(crate) use dispatch_tool::{
    INSTRUCTIONS_TOOL, MAX_TIMEOUT, STAT_TOOL, tools as dispatch_tools,
};

use crate::connection::{Connection, Connections, Dispatched};
use futures::stream::{self, BoxStream, StreamExt};
use ride_agent::Answer;
use ride_ai::ContentBlock;
use ride_runtime::Ride;
use ride_runtime::tools::{Caller, Offered, ToolEvent, TypedTool};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Weak};

/// The `connections` tool says where the daemon itself runs, since its own
/// client serves it like any other machine, and a model reading the list
/// should not take it for a stranger.
const SERVER_TIPS: &str = "其中 `role: \"server\"` 的那条就是运行这个 workspace 的服务器本身：\
    它不是外部机器，而是 daemon 自己的 client 所用的连接。屏掉它不会让任何调用更快。";

/// What an agent of `workspace` is offered by the daemon: the dispatch tools,
/// each run where its anchor says, then `connections`, `dispatch_anchors`,
/// `media`, `attach` and (for an agent that is not a sub-agent) `reload`.
pub(crate) fn offered(ride: Weak<Ride>, connections: Connections) -> Offered {
    Arc::new(move |caller: Caller, updates| {
        let upgraded = ride.upgrade();
        let anchors = upgraded.as_ref().map(|ride| ride.anchors());
        let media_ride = upgraded
            .as_ref()
            .map_or_else(|| ride.clone(), |ride| Arc::downgrade(ride));
        let mut tools: Vec<Box<dyn ride_agent::Tool>> = dispatch_tools(&caller)
            .into_iter()
            .filter(|tool| {
                let name = tool.spec().name;
                name != STAT_TOOL
                    && (name != INSTRUCTIONS_TOOL || (!caller.narrator && !caller.subagent))
            })
            .map(|tool| {
                let dispatched = Dispatched::new(
                    tool.as_ref(),
                    connections.clone(),
                    anchors.clone(),
                    caller.clone(),
                );
                ride_runtime::tools::in_place(Box::new(dispatched), updates.clone())
            })
            .collect();
        let listing = ConnectionsTool {
            connections: connections.clone(),
        };
        tools.push(ride_runtime::tools::in_place(
            Box::new(listing),
            updates.clone(),
        ));
        tools.push(ride_runtime::tools::in_place(
            Box::new(anchors::Anchors::new(
                media_ride.clone(),
                connections.clone(),
                caller.clone(),
            )),
            updates.clone(),
        ));
        if !caller.subagent {
            tools.push(ride_runtime::tools::in_place(
                Box::new(reload::Reload::new(media_ride.clone())),
                updates.clone(),
            ));
        }
        tools.push(ride_runtime::tools::in_place(
            Box::new(sources::Sources::new(media_ride.clone(), !caller.subagent)),
            updates.clone(),
        ));
        tools.push(ride_runtime::tools::in_place(
            Box::new(media::Media::new(
                media_ride.clone(),
                caller.agent_id.clone(),
                !caller.subagent,
            )),
            updates.clone(),
        ));
        tools.push(ride_runtime::tools::in_place(
            Box::new(attach::Attach::new(
                media_ride,
                caller.agent_id.clone(),
                caller.cwd.clone(),
            )),
            updates,
        ));
        tools
    })
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct NoInput {}

#[derive(Serialize)]
struct ConnectionsOutcome {
    server: ServerEntry,
    connections: Vec<Connection>,
}

#[derive(Serialize)]
struct ServerEntry {
    tips: &'static str,
    os: &'static str,
    arch: &'static str,
}

struct ConnectionsTool {
    connections: Connections,
}

impl ConnectionsTool {
    fn answer(&self) -> Answer {
        let outcome = ConnectionsOutcome {
            server: ServerEntry {
                tips: SERVER_TIPS,
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
            },
            connections: self.connections.list(),
        };
        let text = serde_json::to_string(&outcome)?;
        Ok(vec![ContentBlock::Text { text }])
    }
}

impl TypedTool for ConnectionsTool {
    const NAME: &'static str = "connections";
    const DESCRIPTION: &'static str = "列出这个 workspace 的机器：`server`（运行 daemon 的那台，\
        `tips` 说明它为什么也在列表里）和活跃的客户端 `connections`，每条给出 `connect_id`、`role`、\
        `machine`、`cwd`、`os` 与 `arch`。`machine` 是机器的稳定标识，客户端重连或重启后不变——\
        `dispatch_anchors` 的 `machine` 要的就是它。按 `os` 选择命令语法；android/ios 连接不能运行\
        文件和 shell 工具。";
    type Input = NoInput;

    fn execute(&self, _: NoInput) -> BoxStream<'_, ToolEvent> {
        let answer = self.answer();
        stream::once(async move { ToolEvent::Done(answer) }).boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast;

    #[test]
    fn an_agent_is_offered_each_daemon_tool_once() {
        let caller = Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            narrator: false,
            cwd: None,
        };
        let offered = offered(Weak::new(), Connections::default());
        let mut names: Vec<_> = offered(caller, broadcast::channel(1).0)
            .iter()
            .map(|tool| tool.spec().name)
            .collect();
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), count);
        for name in [
            "bash",
            "read",
            "write",
            "edit",
            "grep",
            "glob",
            "connections",
            "dispatch_anchors",
            "instructions",
            "media",
            "attach",
            "reload",
            "sources",
        ] {
            assert!(
                names.iter().any(|offered| offered.as_ref() == name),
                "{name} is missing"
            );
        }
    }
}
