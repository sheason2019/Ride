//! A tool as the agent holds it: its spec, and a call that runs wherever the
//! call says. The place is the call's own — a tool keeps no memory of where
//! the last call went — so where a call runs is written in the call, as one
//! machine URL: `<machine-code>@<random-id>:<machine-path>`.
//!
//! Every dispatch call names a machine, the daemon's own included: the
//! server holds a feed of its own like any other machine, so no call takes a
//! road of its own. A connection that is unknown, or whose machine is not
//! online, fails the call; the frames of one that runs are the tool's events,
//! held to the same budget wherever it went.

use super::{Call, Machines};
use crate::machine::tools::MAX_TIMEOUT;
use crate::workspace::tools::{Caller, Tool, ToolEvent};
use futures::stream::{self, BoxStream, StreamExt};
use schemars::schema::{InstanceType, Metadata, Schema, SchemaObject};
use serde_json::Value;
use std::time::Duration;

/// How long a call may take before the server stops waiting: past the longest
/// budget a tool keeps itself, so the tool cuts itself first.
const BUDGET: Duration = MAX_TIMEOUT.saturating_add(Duration::from_secs(10));

/// The input field that names where a call runs.
pub(crate) const TARGET_FIELD: &str = "machine";

pub(crate) struct Dispatched {
    spec: crate::ai::ToolSpec,
    machines: Machines,
    caller: Caller,
}

impl Dispatched {
    /// `tool`, offered to `caller`, taking the machine URL it runs at beside
    /// its own input.
    pub fn new(tool: &dyn Tool, machines: Machines, caller: Caller) -> Self {
        let mut spec = tool.spec();
        place(&mut spec.input_schema);
        Self {
            spec,
            machines,
            caller,
        }
    }
}

impl Tool for Dispatched {
    fn spec(&self) -> crate::ai::ToolSpec {
        self.spec.clone()
    }

    fn call(&self, mut input: Value) -> BoxStream<'_, ToolEvent> {
        let named = input.as_object_mut().and_then(|o| o.remove(TARGET_FIELD));
        let target = match named {
            Some(Value::String(text)) => text,
            Some(_) => {
                return failed(format!(
                    "`{TARGET_FIELD}` 是一个机器 URL：`<machine-code>@<random-id>:<path>`"
                ));
            }
            None => {
                return failed(format!(
                    "这个工具需要 `{TARGET_FIELD}`：给出机器 URL，形如 `mq7f3a@a1b2:/a/dir`"
                ));
            }
        };
        let (connection, path) = match parse_machine_url(&target) {
            Ok(parsed) => parsed,
            Err(err) => return failed(err),
        };
        let machines = self.machines.clone();
        let caller = self.caller.clone();
        let tool = self.spec.name.to_string();
        Box::pin(
            stream::once(async move {
                let mut caller = caller;
                caller.cwd = Some(path.into());
                let call = Call {
                    caller,
                    tool,
                    input,
                };
                // Where a call goes is one rule for every machine, the
                // daemon's own included: the live feed the URL names.
                // Output arrives as it happens; the answer ends it.
                machines
                    .dispatch(&connection, call, BUDGET)
                    .map(ToolEvent::from)
                    .boxed()
            })
            .flatten(),
        )
    }
}

/// Reads `<machine>@<connect-id>[:<path>]` as the connection to place a call
/// on and the directory it works in.
///
/// The connection is required: a machine's code alone has not said which of
/// its live feeds to use. The path may be empty, and then that feed's own
/// directory serves. Everything after the first `:` is the path, so a drive
/// letter or a colon inside one is not read as a separator.
pub(crate) fn parse_machine_url(text: &str) -> Result<(String, String), String> {
    let text = text.trim();
    let (_, rest) = text
        .split_once('@')
        .ok_or_else(|| format!("`{text}` names no connection: `<machine-code>@<random-id>`"))?;
    let (connection, path) = rest.split_once(':').ok_or_else(|| {
        format!("`{text}` names no directory: `<machine-code>@<random-id>:<path>`")
    })?;
    let connection = connection.trim();
    if connection.is_empty() {
        return Err(format!("`{text}` names no connection after `@`"));
    }
    let path = path.trim();
    if path.is_empty() {
        return Err(format!("`{text}` names no directory after `:`"));
    }
    Ok((connection.to_string(), path.to_string()))
}

/// A call that failed before it was placed.
fn failed(message: String) -> BoxStream<'static, ToolEvent> {
    stream::iter([ToolEvent::Done(Err(message.into()))]).boxed()
}

/// Adds the machine URL to an input schema, as a field a call must name.
fn place(schema: &mut Schema) {
    let Schema::Object(object) = schema else {
        return;
    };
    let target = SchemaObject {
        instance_type: Some(InstanceType::String.into()),
        metadata: Some(Box::new(Metadata {
            description: Some(
                "在哪里执行，写成一个机器 URL：`<machine-code>@<random-id>:<machine-path>`，\
                 例如 `mq7f3a@a1b2:/home/user/work`。`machine-code` 是机器自己的短码，\
                 `random-id` 指定那台机器上的哪个连接，`machine-path` 是执行的目录。三段都\
                 必填，缺一不可。可用的机器与连接由 `machines` 列出。"
                    .into(),
            ),
            ..Default::default()
        })),
        ..Default::default()
    };
    object
        .object()
        .properties
        .insert(TARGET_FIELD.into(), Schema::Object(target));
    object.object().required.insert(TARGET_FIELD.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::dispatch::{Attachment, serve_feed};

    fn caller() -> Caller {
        Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            cwd: None,
        }
    }

    /// A URL is read as the connection to place a call on and the directory
    /// it works in: the code before `@` names the machine, the id after it
    /// names which of its feeds, and the rest is the path.
    #[test]
    fn a_url_names_a_connection_and_a_path() {
        assert_eq!(
            parse_machine_url("mq7f3a@a1b2:/home/user/work").unwrap(),
            ("a1b2".into(), "/home/user/work".into())
        );
        // A URL without its third part names no place at all.
        assert!(parse_machine_url("mq7f3a@a1b2").is_err());
        // Every colon after the connection is the path's: a drive letter is
        // not a separator.
        assert_eq!(
            parse_machine_url("mq7f3a@a1b2:C:\\work").unwrap(),
            ("a1b2".into(), "C:\\work".into())
        );
    }

    /// A call must name a connection: the machine's code alone has not said
    /// which of its feeds to use.
    #[test]
    fn a_url_without_a_connection_names_no_place() {
        for text in ["", "mq7f3a", "mq7f3a:", "mq7f3a@a1b2:", "/home/user/work"] {
            assert!(parse_machine_url(text).is_err(), "`{text}` names no feed");
        }
        assert!(parse_machine_url("mq7f3a@").is_err());
        assert!(parse_machine_url("mq7f3a@:/work").is_err());
    }

    /// The dispatch tool `name`, reaching `machines`.
    fn dispatched(name: &str, machines: Machines) -> Dispatched {
        let tools = crate::machine::tools::dispatch_tools(&caller());
        let tool = tools
            .iter()
            .find(|tool| tool.spec().name == name)
            .expect("the tool is offered");
        Dispatched::new(tool.as_ref(), machines, caller())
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

    /// Every dispatch tool says where it runs, and says it always: a call
    /// that names no machine names no place.
    #[test]
    fn every_dispatch_tool_names_its_machine() {
        let caller = caller();
        for tool in crate::machine::tools::dispatch_tools(&caller) {
            let schema = serde_json::to_value(
                Dispatched::new(tool.as_ref(), Machines::default(), caller.clone())
                    .spec()
                    .input_schema,
            )
            .unwrap();
            assert!(
                keys(&schema, "properties").contains(&TARGET_FIELD.to_string()),
                "{} takes no machine",
                tool.spec().name
            );
            assert!(
                keys(&schema, "required").contains(&TARGET_FIELD.to_string()),
                "{} does not require a machine",
                tool.spec().name
            );
        }
    }

    async fn answer(tool: &Dispatched, input: Value) -> crate::workspace::engine::Answer {
        let mut events = tool.call(input);
        while let Some(event) = events.next().await {
            if let ToolEvent::Done(answer) = event {
                return answer;
            }
        }
        panic!("the call ended without an answer");
    }

    #[tokio::test]
    async fn a_call_naming_no_machine_fails_before_it_is_placed() {
        let tool = dispatched("bash", Machines::default());
        let err = answer(&tool, serde_json::json!({ "command": "echo hi" }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains(TARGET_FIELD), "{err}");
    }

    /// A name of a machine alone is not a place: the connection has to be
    /// said too, so two clients of one machine are told apart.
    #[tokio::test]
    async fn a_call_naming_no_connection_fails_before_it_is_placed() {
        let tool = dispatched("bash", Machines::default());
        let err = answer(
            &tool,
            serde_json::json!({ "command": "echo hi", "machine": "mq7f3a" }),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("connection"), "{err}");
    }

    #[tokio::test]
    async fn a_call_runs_in_the_directory_its_url_names() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let machines = Machines::default();
        let _feed = serve_feed(&machines, "a1b2", Some("mq7f3a"), "/elsewhere");
        let tool = dispatched("bash", machines);
        let url = format!("mq7f3a@a1b2:{}", work.display());
        let answer = answer(
            &tool,
            serde_json::json!({ "command": "pwd", "machine": url }),
        )
        .await
        .unwrap();
        let text = serde_json::to_string(&answer).unwrap();
        // The tool runs on the test host's own shell at the URL's directory:
        // the connection serves the call here. The shell may name the place
        // in its own syntax (a POSIX sh under Windows reports /tmp/… for the
        // same directory), so the directory's own name is what must match.
        let outcome: serde_json::Value = serde_json::from_str(
            &serde_json::from_str::<serde_json::Value>(&text).unwrap()[0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let stdout = outcome["stdout"].as_str().unwrap_or("");
        assert!(
            stdout.trim_end_matches(['/', '\\']).ends_with("work"),
            "{text}"
        );
    }

    /// A URL with no path runs where that connection already works, which is
    /// the directory the call was made from.
    #[tokio::test]
    async fn a_url_without_a_path_names_no_place() {
        let machines = Machines::default();
        let _feed = serve_feed(&machines, "a1b2", Some("mq7f3a"), "/");
        let tool = dispatched("bash", machines);
        let err = answer(
            &tool,
            serde_json::json!({ "command": "echo hi", "machine": "mq7f3a@a1b2" }),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("no directory"), "{err}");
    }

    #[tokio::test]
    async fn a_machine_that_is_offline_fails_the_call() {
        let machines = Machines::default();
        let feed: Attachment = serve_feed(&machines, "a1b2", Some("mq7f3a"), "/work");
        let tool = dispatched("bash", machines.clone());
        drop(feed);
        let err = answer(
            &tool,
            serde_json::json!({ "command": "echo hi", "machine": "mq7f3a@a1b2:/work" }),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("not online"), "{err}");
    }

    /// Two clients of one machine are two feeds of it, and the URL says which
    /// one: a call follows the connection it names, not the machine's newest.
    #[tokio::test]
    async fn a_url_picks_the_connection_it_names() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().to_string_lossy().into_owned();
        let machines = Machines::default();
        let _first = serve_feed(&machines, "a1b2", Some("mq7f3a"), &work);
        let _second = serve_feed(&machines, "c3d4", Some("mq7f3a"), &work);
        let tool = dispatched("bash", machines.clone());
        for connection in ["a1b2", "c3d4"] {
            let url = format!("mq7f3a@{connection}:{work}");
            assert!(
                answer(
                    &tool,
                    serde_json::json!({ "command": "echo hi", "machine": url })
                )
                .await
                .is_ok(),
                "the call follows `{connection}`"
            );
        }
    }
}
