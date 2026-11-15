//! Composition of the tools an agent of a workspace is offered.

use crate::ai::ContentBlock;
use crate::machine::dispatch::{Dispatched, Machine, Machines};
use crate::machine::tools::{INSTRUCTIONS_TOOL, dispatch_tools};
use crate::workspace::Ride;
use crate::workspace::engine::Answer;
use crate::workspace::tools::{
    Caller, NoInput, Offered, ToolEvent, TypedTool, attach::Attach, media::Media, reload::Reload,
    sources::Sources,
};
use futures::stream::{self, BoxStream, StreamExt};
use serde::Serialize;
use std::sync::{Arc, Weak};

/// What an agent of `workspace` is offered by the daemon: the dispatch tools,
/// each run wherever its call says, then `machines`, `media`, `attach` and
/// (for an agent that is not a sub-agent) `reload`.
pub(crate) fn offered(ride: Weak<Ride>, machines: Machines) -> Offered {
    Arc::new(move |caller: Caller, updates| {
        let mut tools: Vec<Box<dyn crate::workspace::engine::Tool>> = dispatch_tools(&caller)
            .into_iter()
            .filter(|tool| {
                let name = tool.spec().name;
                name != INSTRUCTIONS_TOOL || !caller.subagent
            })
            .map(|tool| {
                let dispatched = Dispatched::new(tool.as_ref(), machines.clone(), caller.clone());
                crate::workspace::tools::in_place(Box::new(dispatched), updates.clone())
            })
            .collect();
        let listing = MachinesTool {
            machines: machines.clone(),
        };
        tools.push(crate::workspace::tools::in_place(
            Box::new(listing),
            updates.clone(),
        ));
        if !caller.subagent {
            tools.push(crate::workspace::tools::in_place(
                Box::new(Reload::new(ride.clone())),
                updates.clone(),
            ));
        }
        tools.push(crate::workspace::tools::in_place(
            Box::new(Sources::new(ride.clone(), !caller.subagent)),
            updates.clone(),
        ));
        tools.push(crate::workspace::tools::in_place(
            Box::new(Media::new(
                ride.clone(),
                caller.agent_id.clone(),
                !caller.subagent,
            )),
            updates.clone(),
        ));
        tools.push(crate::workspace::tools::in_place(
            Box::new(Attach::new(
                ride.clone(),
                caller.agent_id.clone(),
                caller.cwd.clone(),
            )),
            updates,
        ));
        tools
    })
}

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
