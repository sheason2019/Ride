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
