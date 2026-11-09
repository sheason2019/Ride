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

use crate::connection::{Connections, Dispatched};
use futures::stream::{self, BoxStream, StreamExt};
use ride_agent::Answer;
use ride_ai::ContentBlock;
use ride_runtime::Ride;
use ride_runtime::tools::{Caller, Offered, ToolEvent, TypedTool};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Weak};

/// What an agent of `workspace` is offered by the daemon: the dispatch tools,
/// each run where its anchor says, then `connections`, `dispatch_anchors`,
/// `media`, `attach` and (for an agent that is not a sub-agent) `reload`.
pub(crate) fn offered(ride: Weak<Ride>, connections: Connections) -> Offered {
    Arc::new(move |caller: Caller, updates| {
        let upgraded = ride.upgrade();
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
                let dispatched =
                    Dispatched::new(tool.as_ref(), connections.clone(), caller.clone());
                ride_runtime::tools::in_place(Box::new(dispatched), updates.clone())
            })
            .collect();
        let listing = MachinesTool {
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

/// One place a call may run, as an agent names it: the URL itself, and what
/// it reaches.
#[derive(Serialize)]
struct MachineEntry {
    /// The URL to write in a dispatch call: `mq7f3a@a1b2:/a/dir`.
    machine: String,
    os: String,
    arch: String,
    /// The directory a call with no path of its own runs in.
    cwd: String,
    /// Whether this is the server's own machine, which needs no client.
    server: bool,
}

#[derive(Serialize)]
struct MachinesOutcome {
    machines: Vec<MachineEntry>,
}

struct MachinesTool {
    connections: Connections,
}

impl MachinesTool {
    fn answer(&self) -> Answer {
        let server = self.connections.server_machine();
        let mut machines: Vec<MachineEntry> = self
            .connections
            .list()
            .into_iter()
            .map(|live| MachineEntry {
                machine: format!("{}@{}:{}", live.machine, live.connect_id, live.cwd),
                os: live.os,
                arch: live.arch,
                cwd: live.cwd,
                server: server.as_deref() == Some(live.connect_id.as_str()),
            })
            .collect();
        machines.sort_by(|one, other| one.machine.cmp(&other.machine));
        let outcome = MachinesOutcome { machines };
        let text = serde_json::to_string(&outcome)?;
        Ok(vec![ContentBlock::Text { text }])
    }
}

impl TypedTool for MachinesTool {
    const NAME: &'static str = "machines";
    const DESCRIPTION: &'static str = "列出这次调用可以 dispatch 到的地方。每个 dispatch 工具\
        （`bash`/`read`/`write`/`edit`/`grep`/`glob`/`instructions`）都要一个 `machine` 参数，\
        写成机器 URL：`<machine-code>@<random-id>:<machine-path>`。这里每条的 `machine` 字段就是\
        可以直接写进调用的完整 URL。同一台机器开了多个连接时，每一条是一个 `random-id`，\u{7528}\
        哪条就调哪条。`server` 为 true 的那条是运行 daemon 的机器本身，同样通过 URL 调用。";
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
            "machines",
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
