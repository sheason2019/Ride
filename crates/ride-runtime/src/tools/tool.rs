//! A tool as it runs, wherever that is, and what a call streams back.

use super::Answer;
use futures::stream::{self, BoxStream, StreamExt};
use schemars::JsonSchema;
use schemars::r#gen::SchemaSettings;
use schemars::schema::Schema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Who a call runs for: the agent that made it, and what its model takes in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caller {
    pub agent_id: String,
    /// Whether the agent's model takes image input.
    pub vision: bool,
    /// Whether the agent is a sub-agent. A sub-agent gets no `ask_user`: its
    /// run would wait on a person its caller cannot show.
    #[serde(default)]
    pub subagent: bool,
    /// Whether the agent is a Story's Narrator: the same runtime and tools,
    /// with the Story's extra tools and prompt.
    #[serde(default)]
    pub narrator: bool,
    /// The directory this call runs in on its machine. A worker starts in the
    /// Story's media directory; a dispatcher replaces it with the agent's
    /// current tool context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<std::path::PathBuf>,
}

pub trait Tool: Send + Sync {
    /// The tool as the model sees it.
    fn spec(&self) -> ride_ai::Tool;

    /// Runs one call. The stream ends with `ToolEvent::Done`.
    fn call(&self, input: Value) -> BoxStream<'_, ToolEvent>;
}

/// A tool with a typed input. Its spec is drawn from the input's schema, and a
/// call whose input does not parse fails before it reaches the tool.
pub trait TypedTool: Send + Sync {
    const NAME: &'static str;
    const DESCRIPTION: &'static str;
    type Input: DeserializeOwned + JsonSchema;

    fn execute(&self, input: Self::Input) -> BoxStream<'_, ToolEvent>;
}

impl<T: TypedTool> Tool for T {
    fn spec(&self) -> ride_ai::Tool {
        let schema = SchemaSettings::draft07()
            .with(|settings| settings.inline_subschemas = true)
            .into_generator()
            .into_root_schema_for::<T::Input>();
        ride_ai::Tool {
            name: T::NAME.into(),
            description: T::DESCRIPTION.into(),
            input_schema: Schema::Object(schema.schema),
        }
    }

    fn call(&self, input: Value) -> BoxStream<'_, ToolEvent> {
        match serde_json::from_value(input.clone()) {
            Ok(input) => self.execute(input),
            Err(err) => {
                // The arguments did not read as the tool's schema: the call
                // fails before the tool, and the model is told what it sent,
                // what the tool takes, and to call again — a wrong shape is
                // the model's to mend, not the run's to end.
                let message = format!(
                    "参数格式错误，工具 `{}` 没有执行：{}\n收到的是{}。\n`{}` 期望的参数：{}\n请用合法 JSON object 重新调用。",
                    T::NAME,
                    err,
                    received_shape(&input),
                    T::NAME,
                    expected_shape::<T>()
                );
                stream::iter([ToolEvent::Done(Err(Box::<
                    dyn std::error::Error + Send + Sync,
                >::from(message)))])
                .boxed()
            }
        }
    }
}

/// What the call's input was, in the model's own terms: a string a gateway
/// wrapped, a bare value, an object of the wrong shape.
fn received_shape(input: &Value) -> String {
    match input {
        Value::String(text) => format!(
            "一个字符串（{} 字符，可能是整个 JSON 被当成字符串传了）：{}",
            text.chars().count(),
            truncate(text, 120)
        ),
        Value::Null => "null".into(),
        Value::Bool(b) => format!("一个布尔值：{b}"),
        Value::Number(n) => format!("一个数字：{n}"),
        Value::Array(_) => "一个数组".into(),
        Value::Object(_) => "一个对象（但字段不符合工具的 schema）".into(),
    }
}

/// The tool's input as a line the model can read: its object's fields and
/// their types, from the schema the tool already declared.
fn expected_shape<T: TypedTool>() -> String {
    let schema = SchemaSettings::draft07()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T::Input>();
    let Some(object) = schema.schema.object.as_ref() else {
        return "一个 JSON object".into();
    };
    let fields: Vec<String> = object
        .properties
        .iter()
        .map(|(name, schema)| {
            let ty = match schema {
                Schema::Object(o) => match o.instance_type.as_ref() {
                    Some(schemars::schema::SingleOrVec::Single(t)) => format!("{t:?}"),
                    Some(schemars::schema::SingleOrVec::Vec(ts)) => ts
                        .iter()
                        .map(|t| format!("{t:?}"))
                        .collect::<Vec<_>>()
                        .join("|"),
                    None => "any".into(),
                },
                Schema::Bool(_) => "any".into(),
            };
            format!("{name}({ty})")
        })
        .collect();
    if fields.is_empty() {
        "一个 JSON object".into()
    } else {
        format!("一个 JSON object，字段：{}", fields.join(", "))
    }
}

/// The start of `text`, cut at a character boundary near `max`.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.into();
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut}…")
}

/// What a call streams: its output as it runs, then its answer.
pub enum ToolEvent {
    /// An increment of its output, for whoever watches. It never reaches the
    /// model.
    OutputDelta(ToolOutputDelta),
    Done(Answer),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutputDelta {
    Stdout(String),
    Stderr(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Probe;

    #[derive(Deserialize, JsonSchema)]
    struct ProbeInput {
        name: String,
        count: Option<u32>,
    }

    impl TypedTool for Probe {
        const NAME: &'static str = "probe";
        const DESCRIPTION: &'static str = "a probe";
        type Input = ProbeInput;

        fn execute(&self, _: ProbeInput) -> BoxStream<'_, ToolEvent> {
            stream::empty().boxed()
        }
    }

    async fn message_of(input: Value) -> String {
        let mut events = Probe.call(input);
        match events.next().await.unwrap() {
            ToolEvent::Done(Err(err)) => err.to_string(),
            _ => panic!("the call fails"),
        }
    }

    /// A string the model wrapped its arguments in — the shape a gateway
    /// leaves — fails with what it sent, what the tool takes, and the ask
    /// to call again.
    #[tokio::test]
    async fn a_string_input_fails_with_the_shape_the_tool_takes() {
        let message = message_of(Value::String(r#"{"name": 摩卡}"#.into())).await;
        assert!(message.contains("一个字符串"), "{message}");
        assert!(message.contains("probe"), "{message}");
        assert!(message.contains("name"), "{message}");
        assert!(message.contains("重新调用"), "{message}");
    }

    /// An object of the wrong shape fails the same way: the model is told
    /// the object did not fit, not only that parsing failed.
    #[tokio::test]
    async fn an_object_of_the_wrong_shape_fails_with_the_fields_the_tool_takes() {
        let message = message_of(json!({"name": 42})).await;
        assert!(message.contains("对象"), "{message}");
        assert!(message.contains("count"), "{message}");
        assert!(message.contains("重新调用"), "{message}");
    }

    /// A call that reads runs the tool: the message never appears.
    #[tokio::test]
    async fn a_call_that_reads_runs() {
        let mut events = Probe.call(json!({"name": "a"}));
        assert!(events.next().await.is_none());
    }
}
