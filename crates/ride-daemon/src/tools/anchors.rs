//! `dispatch_anchors`: the places dispatch calls may name. An anchor is a
//! machine and a directory on it, written down under a name; the dispatch
//! tools take that name and run there. The anchors belong to the workspace,
//! so one agent's anchor is there for the next.
//!
//! Setting one is checked where it is set: the machine must be online now,
//! and the directory must exist on it. An anchor whose machine later goes
//! offline stays listed, and unusable, until the machine comes back.

use super::dispatch_tool::STAT_TOOL;
use crate::connection::{Call, Connections, Frame, FrameStream};
use futures::stream::{self, BoxStream, StreamExt};
use ride_agent::Answer;
use ride_ai::ContentBlock;
use ride_runtime::Ride;
use ride_runtime::tools::{Caller, ToolEvent, TypedTool};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Weak;
use std::time::Duration;

/// How long setting an anchor may spend on one probe.
const PROBE_BUDGET: Duration = Duration::from_secs(5);

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnchorsAction {
    /// List the anchors and whether each is usable now.
    List,
    /// Set an anchor, or move an existing one.
    Set,
    /// Delete an anchor.
    Delete,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnchorsInput {
    pub action: AnchorsAction,
    /// The anchor's name (for set and delete).
    #[serde(default)]
    pub name: Option<String>,
    /// The machine to work on (for set): `connections` lists each one's
    /// `machine` key. The daemon itself is one of them.
    #[serde(default)]
    pub machine: Option<String>,
    /// The directory on that machine (for set). Defaults to `~/.ride` there.
    #[serde(default)]
    pub path: Option<String>,
}

pub(in crate::tools) struct Anchors {
    ride: Weak<Ride>,
    connections: Connections,
    caller: Caller,
}

impl Anchors {
    pub(in crate::tools) fn new(
        ride: Weak<Ride>,
        connections: Connections,
        caller: Caller,
    ) -> Self {
        Self {
            ride,
            connections,
            caller,
        }
    }
}

impl TypedTool for Anchors {
    const NAME: &'static str = "dispatch_anchors";
    const DESCRIPTION: &'static str = "查看、设定或删除 dispatch 锚点。锚点 = 一台机器 + 它上面的一个目录，\
        用一个名字记下来；dispatch 工具（`bash`/`read`/`write`/`edit`/`grep`/`glob`/`instructions`）用这个 \
        名字决定在哪里执行。锚点属于整个 workspace，所有 agent 共享。`action=list` 列出锚点以及现在是否可用；\
        `action=set` 设定或移动一个锚点，`machine` 取 `connections` 列出的 `machine` 键（daemon 自己也在其中），\
        `path` 缺省为该机器的 `~/.ride`；设定时就地校验：机器必须在线，目录必须存在。`action=delete` 按名字删除。\
        锚点绑定的机器断线后，锚点仍在列表里但不可用，直到那台机器重新上线。";
    type Input = AnchorsInput;

    fn execute(&self, input: AnchorsInput) -> BoxStream<'_, ToolEvent> {
        let ride = self.ride.clone();
        let connections = self.connections.clone();
        let caller = self.caller.clone();
        stream::once(async move { ToolEvent::Done(run(ride, connections, caller, input).await) })
            .boxed()
    }
}

/// One anchor as `list` reports it.
#[derive(Serialize)]
struct Listed {
    name: String,
    machine: String,
    cwd: String,
    /// Whether the machine is online now, so a call naming this anchor runs.
    usable: bool,
}

async fn run(
    ride: Weak<Ride>,
    connections: Connections,
    caller: Caller,
    input: AnchorsInput,
) -> Answer {
    let Some(ride) = ride.upgrade() else {
        return Err("the workspace is unavailable".into());
    };
    let anchors = ride.anchors();
    match input.action {
        AnchorsAction::List => {
            let listed = anchors.list().await;
            let entries: Vec<Listed> = listed
                .into_iter()
                .map(|(name, anchor)| Listed {
                    name,
                    usable: connections.resolve(&anchor.machine).is_some(),
                    machine: anchor.machine,
                    cwd: anchor.cwd,
                })
                .collect();
            answer_json(&serde_json::json!({ "anchors": entries }))
        }
        AnchorsAction::Set => {
            let Some(name) = input
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
            else {
                return Err("`set` needs a `name`".into());
            };
            let Some(machine) = input
                .machine
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
            else {
                return Err("`set` needs a `machine`: one from `connections`".into());
            };
            let Some(resolved) = connections.resolve(machine) else {
                return Err(format!("machine `{machine}` is not online").into());
            };
            let (path, base) = match input.path.as_deref().map(str::trim) {
                Some(path) if !path.is_empty() => (path.to_string(), None),
                _ => {
                    if resolved.default_cwd.is_empty() {
                        return Err(format!(
                            "machine `{machine}` declared no default directory; pass a `path`"
                        )
                        .into());
                    }
                    (resolved.default_cwd.clone(), None)
                }
            };
            // Checked where it is set: the anchor is a promise that a call
            // there will find a directory.
            let probe: Probe =
                match probe_path(&connections, &caller, &resolved.connect_id, &path, base).await {
                    Ok(probe) => probe,
                    Err(err) => return Err(err),
                };
            if !probe.exists {
                return Err(format!("path `{}` does not exist", probe.path).into());
            }
            if !probe.is_dir {
                return Err(format!("`{}` is not a directory", probe.path).into());
            }
            let anchor = ride_runtime::Anchor {
                machine: resolved.machine.clone(),
                cwd: probe.path.clone(),
            };
            anchors.set(name, anchor).await?;
            answer_json(&serde_json::json!({
                "name": name,
                "machine": resolved.machine,
                "cwd": probe.path,
                "usable": true,
            }))
        }
        AnchorsAction::Delete => {
            let Some(name) = input
                .name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
            else {
                return Err("`delete` needs a `name`".into());
            };
            let was = anchors.get(name).await;
            anchors.remove(name).await?;
            answer_json(&serde_json::json!({ "deleted": name, "existed": was.is_some() }))
        }
    }
}

#[derive(Debug, Deserialize)]
struct Probe {
    path: String,
    exists: bool,
    is_dir: bool,
}

/// Asks `connect_id`'s machine about `path`, relative to `base` when it is
/// not absolute.
async fn probe_path(
    connections: &Connections,
    caller: &Caller,
    connect_id: &str,
    path: &str,
    base: Option<String>,
) -> Result<Probe, Box<dyn std::error::Error + Send + Sync>> {
    let call = Call {
        caller: caller.clone(),
        tool: STAT_TOOL.into(),
        input: serde_json::json!({ "path": path, "base": base }),
    };
    let mut frames: FrameStream = connections.dispatch(connect_id, call, PROBE_BUDGET);
    while let Some(frame) = frames.next().await {
        match frame {
            Frame::Done(blocks) => {
                let ContentBlock::Text { text } = &blocks[0] else {
                    return Err("the machine did not answer with a path".into());
                };
                return Ok(serde_json::from_str(text)?);
            }
            Frame::Error(err) => return Err(err.into()),
            Frame::OutputDelta(_) => {}
        }
    }
    Err("the machine ended without answering".into())
}

fn answer_json(value: &Value) -> Answer {
    Ok(vec![ContentBlock::Text {
        text: serde_json::to_string(value)?,
    }])
}
