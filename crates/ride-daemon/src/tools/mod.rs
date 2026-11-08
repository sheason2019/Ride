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

/// Where the daemon itself runs, in the `connections` output: its own client
/// holds a feed here like any other machine, so the list of connections does
/// not single it out, and this does.
const SERVER_TIPS: &str = "运行这个 workspace 的服务器本身也是一台机器：daemon 自己的 client 为它\
    持有一条连接，`machine` 就是这里给出的那个。要对服务器执行，用 `dispatch_anchors` 给它设一个\
    锚点——它与别的机器完全同构。";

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
    /// The machine key the daemon's own tools run under: what an anchor for
    /// the server names.
    machine: Option<String>,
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
                machine: self.connections.server_machine(),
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
        `machine` 就是给服务器设锚点时要给的值，`tips` 说清它为什么也在列表里）和活跃的客户端 \
        `connections`，每条给出 `connect_id`、`machine`、`cwd`、`os` 与 `arch`。`machine` 是机器的\
        稳定标识，客户端重连或重启后不变——`dispatch_anchors` 的 `machine` 要的就是它。按 `os` \
        选择命令语法；android/ios 连接不能运行文件和 shell 工具。";
    type Input = NoInput;

    fn execute(&self, _: NoInput) -> BoxStream<'_, ToolEvent> {
        let answer = self.answer();
        stream::once(async move { ToolEvent::Done(answer) }).boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_agent_is_offered_each_daemon_tool_once() {
        let dir = tempfile::tempdir().unwrap();
        let history = ride_runtime::History::open(dir.path(), "a").await.unwrap();
        let caller = Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            narrator: false,
            cwd: None,
        };
        let offered = offered(Weak::new(), Connections::default());
        let mut names: Vec<_> = offered(caller, history)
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
