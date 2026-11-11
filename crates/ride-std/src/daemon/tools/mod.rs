//! The tools the daemon registers. The dispatch tools are what every client's
//! connection runs, and what the server runs itself. An agent of the
//! workspace is offered, beside the workspace's own tools, each dispatch tool
//! run where its call says, and `machines`, run in place: where a call can
//! run.

mod attach;
mod dispatch_tool;
mod media;
mod reload;
mod sources;

pub use dispatch_tool::{BashOutcome, ImageOutcome};
pub(crate) use dispatch_tool::{INSTRUCTIONS_TOOL, MAX_TIMEOUT, tools as dispatch_tools};

use crate::agent::Answer;
use crate::daemon::connection::{Dispatched, Machine, Machines};
use crate::kernel_types::ContentBlock;
use crate::runtime::Ride;
use crate::runtime::tools::{Caller, Offered, ToolEvent, TypedTool};
use futures::stream::{self, BoxStream, StreamExt};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Weak};

/// What an agent of `workspace` is offered by the daemon: the dispatch tools,
/// each run wherever its call says, then `machines`, `media`, `attach` and
/// (for an agent that is not a sub-agent) `reload`.
pub(crate) fn offered(ride: Weak<Ride>, machines: Machines) -> Offered {
    Arc::new(move |caller: Caller, updates| {
        let mut tools: Vec<Box<dyn crate::agent::Tool>> = dispatch_tools(&caller)
            .into_iter()
            .filter(|tool| {
                let name = tool.spec().name;
                name != INSTRUCTIONS_TOOL || (!caller.narrator && !caller.subagent)
            })
            .map(|tool| {
                let dispatched = Dispatched::new(tool.as_ref(), machines.clone(), caller.clone());
                crate::runtime::tools::in_place(Box::new(dispatched), updates.clone())
            })
            .collect();
        let listing = MachinesTool {
            machines: machines.clone(),
        };
        tools.push(crate::runtime::tools::in_place(
            Box::new(listing),
            updates.clone(),
        ));
        if !caller.subagent {
            tools.push(crate::runtime::tools::in_place(
                Box::new(reload::Reload::new(ride.clone())),
                updates.clone(),
            ));
        }
        tools.push(crate::runtime::tools::in_place(
            Box::new(sources::Sources::new(ride.clone(), !caller.subagent)),
            updates.clone(),
        ));
        tools.push(crate::runtime::tools::in_place(
            Box::new(media::Media::new(
                ride.clone(),
                caller.agent_id.clone(),
                !caller.subagent,
            )),
            updates.clone(),
        ));
        tools.push(crate::runtime::tools::in_place(
            Box::new(attach::Attach::new(
                ride.clone(),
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
struct MachinesOutcome {
    machines: Vec<Machine>,
}

struct MachinesTool {
    machines: Machines,
}

impl MachinesTool {
    fn answer(&self) -> Answer {
        let outcome = MachinesOutcome {
            machines: self.machines.list(),
        };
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
        哪条就调哪条。运行 daemon 的机器本身也在这张表里，同样用 URL 调用。";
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
        let history = crate::runtime::History::open(dir.path(), "a")
            .await
            .unwrap();
        let caller = Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            narrator: false,
            cwd: None,
        };
        let offered = offered(Weak::new(), Machines::default());
        let mut names: Vec<_> = offered(caller, history)
            .iter()
            .map(|tool| tool.spec().name)
            .collect();
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), count);
    }

    /// What `machines` lists is what a call can write: every URL it answers
    /// with reads back as the connection and path it names.
    #[tokio::test]
    async fn a_listed_machine_is_a_url_a_call_can_write() {
        let machines = Machines::default();
        let _feed =
            crate::daemon::connection::serve_feed(&machines, "a1b2c3d4", Some("mq7f3a"), "/work");
        let answer = MachinesTool {
            machines: machines.clone(),
        }
        .answer()
        .unwrap();
        // The answer is blocks; its text is the JSON the model reads.
        let blocks = serde_json::to_value(&answer).unwrap();
        let text = blocks[0]["text"].as_str().expect("the listing is text");
        let listed: serde_json::Value = serde_json::from_str(text).unwrap();
        let url = listed["machines"][0]["machine"].as_str().expect("a url");
        assert_eq!(url, "mq7f3a@a1b2c3d4:/work");
        assert_eq!(
            crate::daemon::connection::parse_machine_url(url).unwrap(),
            ("a1b2c3d4".to_string(), "/work".to_string()),
            "the listing and the call agree on the url"
        );
    }
}
