//! A tool as the agent holds it: its spec, and a call that runs where its
//! `connect_id` says — a machine or a connection by that name, or the
//! server itself when it names none. Either way the call is the same
//! frames, held to the same budget, and they come back as the tool's
//! events.

use super::{Call, Connections, Frame, run};
use crate::tools::MAX_TIMEOUT;
use futures::stream::{self, BoxStream, StreamExt};
use ride_ai::ContentBlock;
use ride_runtime::tools::{Caller, Tool, ToolEvent};
use ride_runtime::{AgentContexts, ToolContext};
use schemars::schema::{InstanceType, Metadata, Schema, SchemaObject};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

/// How long a call may take before the server stops waiting: past the longest
/// budget a tool keeps itself, so the tool cuts itself first.
const BUDGET: Duration = MAX_TIMEOUT.saturating_add(Duration::from_secs(10));

pub(crate) struct Dispatched {
    spec: ride_ai::Tool,
    connections: Connections,
    caller: Caller,
    contexts: Option<AgentContexts>,
    server_root: PathBuf,
}

impl Dispatched {
    /// `tool`, offered to `caller`. It takes an optional `connect_id` beside
    /// its own input; absent, the agent's tool context decides where it runs.
    pub fn new(
        tool: &dyn Tool,
        connections: Connections,
        contexts: Option<AgentContexts>,
        server_root: PathBuf,
        caller: Caller,
    ) -> Self {
        let mut spec = tool.spec();
        place(&mut spec.input_schema);
        Self {
            spec,
            connections,
            caller,
            contexts,
            server_root,
        }
    }
}

impl Tool for Dispatched {
    fn spec(&self) -> ride_ai::Tool {
        self.spec.clone()
    }

    fn call(&self, mut input: Value) -> BoxStream<'_, ToolEvent> {
        let explicit = match input.as_object_mut().and_then(|o| o.remove("connect_id")) {
            None | Some(Value::Null) => None,
            Some(Value::String(id)) => Some(id),
            Some(_) => {
                let wrong = "`connect_id` is a string: a machine or connection listed by `connections`, or `server`";
                return stream::iter([ToolEvent::Done(Err(wrong.into()))]).boxed();
            }
        };
        let contexts = self.contexts.clone();
        let connections = self.connections.clone();
        let server_root = self.server_root.clone();
        let caller = self.caller.clone();
        let tool = self.spec.name.to_string();
        stream::once(async move {
            let seed = caller
                .cwd
                .as_ref()
                .map(|cwd| cwd.display().to_string())
                .unwrap_or_else(|| server_root.display().to_string());
            let context = match &contexts {
                Some(contexts) => contexts.get(&caller.agent_id, &seed).await,
                None => ToolContext {
                    machine: None,
                    cwd: seed,
                },
            };
            // A context an older store named by connection is upgraded in
            // place: once that connection is live and says what machine it
            // serves, the context takes the machine's name, which outlives
            // the process. Idempotent — a context that already names a
            // machine resolves to that machine and stays.
            if let Some(contexts) = &contexts
                && let Some(name) = context.machine.as_deref()
                && let Some(resolved) = connections.resolve(name)
                && resolved.machine != name
            {
                let _ = contexts
                    .set(
                        &caller.agent_id,
                        ToolContext {
                            machine: Some(resolved.machine),
                            cwd: context.cwd.clone(),
                        },
                    )
                    .await;
            }
            let target = match explicit.as_deref() {
                None => context.machine.clone(),
                Some("server") => None,
                Some(name) => Some(name.to_string()),
            };
            let cwd = if target == context.machine {
                context.cwd.clone()
            } else {
                match &target {
                    None => server_root.display().to_string(),
                    Some(name) => match connections.resolve(name) {
                        Some(resolved) if !resolved.default_cwd.is_empty() => {
                            resolved.default_cwd
                        }
                        Some(_) => {
                            let error = format!(
                                "machine `{name}` declared no default directory; move there with a path"
                            );
                            return stream::iter([Frame::Error(error)]).boxed();
                        }
                        // Not online: the call itself says so, in dispatch's
                        // words.
                        None => context.cwd.clone(),
                    },
                }
            };
            let mut caller = caller.clone();
            caller.cwd = Some(PathBuf::from(cwd));
            let call = Call {
                caller,
                tool,
                input,
            };
            // The call names where it ran, in its answer: the agent reads
            // the machine its tools touched, so a path that "does not
            // exist" on one machine says why, and a wrong-machine call is
            // caught at a glance.
            let ran_at = target.clone().unwrap_or_else(|| "server".into());
            let note = ContentBlock::Text {
                text: format!("[ran on {ran_at}]\n"),
            };
            let frames = match target {
                Some(name) => connections.dispatch(&name, call, BUDGET),
                None => run(call, BUDGET),
            };
            frames
                .map(move |frame| match frame {
                    Frame::Done(mut blocks) => {
                        blocks.insert(0, note.clone());
                        Frame::Done(blocks)
                    }
                    other => other,
                })
                .boxed()
        })
        .flatten()
        .map(ToolEvent::from)
        .boxed()
    }
}

/// Adds the optional `connect_id` to an input schema.
fn place(schema: &mut Schema) {
    let Schema::Object(object) = schema else {
        return;
    };
    let connect_id = SchemaObject {
        instance_type: Some(InstanceType::String.into()),
        metadata: Some(Box::new(Metadata {
            description: Some(
                "可选的目标机器：`connections` 列出的 `machine`（跨重连稳定）或 `connect_id`；`server` 表示服务器。省略时用这个 agent 的当前 context。".into(),
            ),
            ..Default::default()
        })),
        ..Default::default()
    };
    object
        .object()
        .properties
        .insert("connect_id".into(), Schema::Object(connect_id));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash() -> Dispatched {
        let caller = Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            narrator: false,
            cwd: None,
        };
        let tools = crate::tools::dispatch_tools(&caller);
        let bash = tools.iter().find(|t| t.spec().name == "bash").unwrap();
        Dispatched::new(
            bash.as_ref(),
            Connections::default(),
            None,
            std::env::current_dir().unwrap(),
            caller,
        )
    }

    fn keys(schema: &Value, field: &str) -> Vec<String> {
        let mut keys: Vec<String> = match &schema[field] {
            Value::Object(map) => map.keys().cloned().collect(),
            Value::Array(items) => items
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect(),
            _ => Vec::new(),
        };
        keys.sort();
        keys
    }

    #[test]
    fn a_dispatched_tool_may_name_its_connection() {
        let schema = serde_json::to_value(bash().spec().input_schema).unwrap();
        assert_eq!(
            keys(&schema, "properties"),
            ["command", "connect_id", "timeout_ms"]
        );
        assert_eq!(keys(&schema, "required"), ["command"]);
    }

    async fn answer(input: Value) -> ride_agent::Answer {
        let tool = bash();
        let mut events = tool.call(input);
        while let Some(event) = events.next().await {
            if let ToolEvent::Done(answer) = event {
                return answer;
            }
        }
        panic!("the call ended without an answer");
    }

    #[tokio::test]
    async fn a_call_without_a_connect_id_runs_on_the_server() {
        let blocks = answer(serde_json::json!({ "command": "echo hi" }))
            .await
            .unwrap();
        assert!(serde_json::to_string(&blocks).unwrap().contains("hi"));
    }

    #[tokio::test]
    async fn a_call_without_a_connect_id_uses_the_agents_context() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let contexts = AgentContexts::load(temp.path()).await;
        contexts
            .set(
                "a",
                ToolContext {
                    machine: None,
                    cwd: work.display().to_string(),
                },
            )
            .await
            .unwrap();
        let caller = Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            narrator: false,
            cwd: None,
        };
        let tools = crate::tools::dispatch_tools(&caller);
        let bash = tools.iter().find(|t| t.spec().name == "bash").unwrap();
        let tool = Dispatched::new(
            bash.as_ref(),
            Connections::default(),
            Some(contexts),
            temp.path().to_path_buf(),
            caller,
        );
        let mut events = tool.call(serde_json::json!({ "command": "pwd" }));
        while let Some(event) = events.next().await {
            if let ToolEvent::Done(Ok(blocks)) = event {
                assert!(
                    serde_json::to_string(&blocks)
                        .unwrap()
                        .contains(&work.display().to_string())
                );
                return;
            }
        }
        panic!("the call ended without an answer");
    }

    #[tokio::test]
    async fn a_call_to_a_connection_that_is_not_live_fails_by_its_id() {
        let err = answer(serde_json::json!({ "command": "echo hi", "connect_id": "c9" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("c9"), "{err}");
    }

    #[tokio::test]
    async fn a_context_follows_its_machine_to_a_new_connection() {
        // The store names a connection, as older stores do. While that
        // connection is live, the call it serves upgrades the store to the
        // machine's name, which outlives the process. Then the connection
        // is gone, the machine answers on another connection, and the next
        // call rides it under the machine's name — a dead connection's
        // name resolves to nothing, so the machine's name is what the
        // store keeps and follows.
        let temp = tempfile::tempdir().unwrap();
        let connections = Connections::default();
        let first = crate::connection::serve_feed(&connections, "c1", Some("m1"), "/work", "/work");
        let contexts = AgentContexts::load(temp.path()).await;
        contexts
            .set(
                "a",
                ToolContext {
                    machine: Some("c1".into()),
                    cwd: temp.path().display().to_string(),
                },
            )
            .await
            .unwrap();
        let caller = Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            narrator: false,
            cwd: None,
        };
        let tools = crate::tools::dispatch_tools(&caller);
        let bash = tools
            .iter()
            .find(|tool| tool.spec().name == "bash")
            .unwrap();
        let tool = Dispatched::new(
            bash.as_ref(),
            connections.clone(),
            Some(contexts.clone()),
            temp.path().to_path_buf(),
            caller,
        );

        // The live c1 answers the call named by the older store, and the
        // store takes the machine's name from what c1 declares.
        let mut events = tool.call(serde_json::json!({ "command": "echo hi" }));
        while let Some(event) = events.next().await {
            if let ToolEvent::Done(answer) = event {
                assert!(answer.is_ok(), "{answer:?}");
                break;
            }
        }
        assert_eq!(
            contexts.get("a", "ignored").await.machine.as_deref(),
            Some("m1")
        );

        drop(first);
        let _second =
            crate::connection::serve_feed(&connections, "c2", Some("m1"), "/work", "/work");
        // The store now names the machine, and its newest connection
        // answers it; the store keeps the machine's name on its own.
        let mut events = tool.call(serde_json::json!({ "command": "echo hi" }));
        while let Some(event) = events.next().await {
            if let ToolEvent::Done(answer) = event {
                assert!(answer.is_ok(), "{answer:?}");
                break;
            }
        }
        assert_eq!(
            contexts.get("a", "ignored").await.machine.as_deref(),
            Some("m1")
        );
    }
}
