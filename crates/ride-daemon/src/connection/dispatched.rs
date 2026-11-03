//! A tool as the agent holds it: its spec, and a call that runs where its
//! `dispatch_anchor` names. The anchor is the call's own — a tool keeps no
//! memory of where the last call went — so where a call runs is written in
//! the call. An anchor that is unknown, or whose machine is not online,
//! fails the call; the frames of one that runs are the tool's events, held
//! to the same budget wherever it went.
//!
//! Every dispatch call names an anchor, the daemon's own machine included:
//! it serves itself through its client's feed like any other machine, so no
//! call takes a road of its own.

use super::{Call, Connections};
use crate::tools::MAX_TIMEOUT;
use futures::stream::{self, BoxStream, StreamExt};
use ride_runtime::DispatchAnchors;
use ride_runtime::tools::{Caller, Tool, ToolEvent};
use schemars::schema::{InstanceType, Metadata, Schema, SchemaObject};
use serde_json::Value;
use std::time::Duration;

/// How long a call may take before the server stops waiting: past the longest
/// budget a tool keeps itself, so the tool cuts itself first.
const BUDGET: Duration = MAX_TIMEOUT.saturating_add(Duration::from_secs(10));

/// The input field that names where a call runs.
pub(crate) const ANCHOR_FIELD: &str = "dispatch_anchor";

pub(crate) struct Dispatched {
    spec: ride_ai::Tool,
    connections: Connections,
    anchors: Option<DispatchAnchors>,
    caller: Caller,
}

impl Dispatched {
    /// `tool`, offered to `caller`, taking a `dispatch_anchor` beside its own
    /// input.
    pub fn new(
        tool: &dyn Tool,
        connections: Connections,
        anchors: Option<DispatchAnchors>,
        caller: Caller,
    ) -> Self {
        let mut spec = tool.spec();
        place(&mut spec.input_schema);
        Self {
            spec,
            connections,
            anchors,
            caller,
        }
    }
}

impl Tool for Dispatched {
    fn spec(&self) -> ride_ai::Tool {
        self.spec.clone()
    }

    fn call(&self, mut input: Value) -> BoxStream<'_, ToolEvent> {
        let named = match input.as_object_mut().and_then(|o| o.remove(ANCHOR_FIELD)) {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) if !name.trim().is_empty() => Some(name.trim().to_string()),
            Some(_) => {
                let wrong = format!("`{ANCHOR_FIELD}` 是一个锚点名，来自 `dispatch_anchors`");
                return failed(wrong);
            }
        };
        let Some(name) = named else {
            let missing =
                format!("这个工具需要 `{ANCHOR_FIELD}`：给出 `dispatch_anchors` 里列出的锚点名");
            return failed(missing);
        };
        let anchors = self.anchors.clone();
        let connections = self.connections.clone();
        let caller = self.caller.clone();
        let tool = self.spec.name.to_string();
        Box::pin(
            stream::once(async move {
                let Some(anchors) = anchors else {
                    return failed("the anchors are unavailable".to_string());
                };
                let Some(anchor) = anchors.get(&name).await else {
                    let unknown = format!("没有锚点 `{name}`：先用 `dispatch_anchors` 设定");
                    return failed(unknown);
                };
                let mut caller = caller;
                caller.cwd = Some(anchor.cwd.clone().into());
                let call = Call {
                    caller,
                    tool,
                    input,
                };
                // Where a call goes is one rule for every machine, the
                // daemon's own included: the live feed of the machine the
                // anchor names. Output arrives as it happens; the answer
                // ends it.
                connections
                    .dispatch(&anchor.machine, call, BUDGET)
                    .map(ToolEvent::from)
                    .boxed()
            })
            .flatten(),
        )
    }
}

/// A call that failed before it was placed.
fn failed(message: String) -> BoxStream<'static, ToolEvent> {
    stream::iter([ToolEvent::Done(Err(message.into()))]).boxed()
}

/// Adds `dispatch_anchor` to an input schema, as a field a call must name.
fn place(schema: &mut Schema) {
    let Schema::Object(object) = schema else {
        return;
    };
    let anchor = SchemaObject {
        instance_type: Some(InstanceType::String.into()),
        metadata: Some(Box::new(Metadata {
            description: Some(
                "用哪个锚点执行：`dispatch_anchors` 设过的名字。锚点自带机器与目录。\
                 锚点绑定的机器断线时它就不可用，直到那台机器重新上线。"
                    .into(),
            ),
            ..Default::default()
        })),
        ..Default::default()
    };
    object
        .object()
        .properties
        .insert(ANCHOR_FIELD.into(), Schema::Object(anchor));
    object.object().required.insert(ANCHOR_FIELD.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{Attachment, serve_feed};
    use ride_runtime::Anchor;

    fn caller() -> Caller {
        Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            narrator: false,
            cwd: None,
        }
    }

    /// The dispatch tool `name`, over `anchors`, reaching `connections`.
    async fn dispatched(
        name: &str,
        connections: Connections,
        anchors: &DispatchAnchors,
    ) -> Dispatched {
        let tools = crate::tools::dispatch_tools(&caller());
        let tool = tools
            .iter()
            .find(|tool| tool.spec().name == name)
            .expect("the tool is offered");
        Dispatched::new(tool.as_ref(), connections, Some(anchors.clone()), caller())
    }

    fn keys(schema: &Value, field: &str) -> Vec<String> {
        let mut keys: Vec<String> = match &schema[field] {
            Value::Object(map) => map.keys().cloned().collect(),
            Value::Array(items) => items
                .iter()
                .filter_map(|value| value.as_str().map(String::from))
                .collect(),
            _ => Vec::new(),
        };
        keys.sort();
        keys
    }

    #[test]
    fn every_dispatch_tool_names_its_anchor() {
        let caller = caller();
        for tool in crate::tools::dispatch_tools(&caller) {
            let schema = serde_json::to_value(
                Dispatched::new(tool.as_ref(), Connections::default(), None, caller.clone())
                    .spec()
                    .input_schema,
            )
            .unwrap();
            assert!(
                keys(&schema, "properties").contains(&ANCHOR_FIELD.to_string()),
                "{} takes no anchor",
                tool.spec().name
            );
            assert!(
                keys(&schema, "required").contains(&ANCHOR_FIELD.to_string()),
                "{} does not require an anchor",
                tool.spec().name
            );
        }
    }

    async fn answer(tool: &Dispatched, input: Value) -> ride_agent::Answer {
        let mut events = tool.call(input);
        while let Some(event) = events.next().await {
            if let ToolEvent::Done(answer) = event {
                return answer;
            }
        }
        panic!("the call ended without an answer");
    }

    #[tokio::test]
    async fn a_call_naming_no_anchor_fails_before_it_is_placed() {
        let temp = tempfile::tempdir().unwrap();
        let anchors = DispatchAnchors::load(temp.path()).await;
        let tool = dispatched("bash", Connections::default(), &anchors).await;
        let err = answer(&tool, serde_json::json!({ "command": "echo hi" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains(ANCHOR_FIELD), "{err}");
    }

    #[tokio::test]
    async fn a_call_naming_an_unknown_anchor_fails_by_its_name() {
        let temp = tempfile::tempdir().unwrap();
        let anchors = DispatchAnchors::load(temp.path()).await;
        let tool = dispatched("bash", Connections::default(), &anchors).await;
        let err = answer(
            &tool,
            serde_json::json!({ "command": "echo hi", "dispatch_anchor": "nowhere" }),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("nowhere"), "{err}");
    }

    #[tokio::test]
    async fn a_call_runs_in_the_directory_its_anchor_names() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let connections = Connections::default();
        let _feed = serve_feed(&connections, "c1", Some("m1"), "/elsewhere", "/home");
        let anchors = DispatchAnchors::load(temp.path()).await;
        anchors
            .set(
                "work",
                Anchor {
                    machine: "m1".into(),
                    cwd: work.display().to_string(),
                },
            )
            .await
            .unwrap();
        let tool = dispatched("bash", connections, &anchors).await;
        let blocks = answer(
            &tool,
            serde_json::json!({ "command": "pwd", "dispatch_anchor": "work" }),
        )
        .await
        .unwrap();
        let text = serde_json::to_string(&blocks).unwrap();
        // The tool runs on the test host's own shell at the anchor's
        // directory: the connection serves the call here.
        assert!(text.contains(&work.display().to_string()), "{text}");
    }

    #[tokio::test]
    async fn an_anchor_whose_machine_is_offline_fails_the_call() {
        let temp = tempfile::tempdir().unwrap();
        let connections = Connections::default();
        let feed: Attachment = serve_feed(&connections, "c1", Some("m1"), "/work", "/home");
        let anchors = DispatchAnchors::load(temp.path()).await;
        anchors
            .set(
                "work",
                Anchor {
                    machine: "m1".into(),
                    cwd: "/work".into(),
                },
            )
            .await
            .unwrap();
        let tool = dispatched("bash", connections.clone(), &anchors).await;
        drop(feed);
        let err = answer(
            &tool,
            serde_json::json!({ "command": "echo hi", "dispatch_anchor": "work" }),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("not online"), "{err}");
    }

    #[tokio::test]
    async fn an_anchor_follows_its_machine_to_a_new_connection() {
        // The anchor names a machine, not a connection: a client that
        // restarted draws a new connect id, declares the same machine, and
        // the anchor's calls follow it without anyone setting it again.
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let connections = Connections::default();
        let first = serve_feed(&connections, "c1", Some("m1"), "/elsewhere", "/home");
        let anchors = DispatchAnchors::load(temp.path()).await;
        anchors
            .set(
                "work",
                Anchor {
                    machine: "m1".into(),
                    cwd: work.display().to_string(),
                },
            )
            .await
            .unwrap();
        let tool = dispatched("bash", connections.clone(), &anchors).await;
        assert!(
            answer(
                &tool,
                serde_json::json!({ "command": "echo hi", "dispatch_anchor": "work" }),
            )
            .await
            .is_ok()
        );

        drop(first);
        let _second = serve_feed(&connections, "c2", Some("m1"), "/elsewhere", "/home");
        assert!(
            answer(
                &tool,
                serde_json::json!({ "command": "echo hi", "dispatch_anchor": "work" }),
            )
            .await
            .is_ok()
        );
    }
}
