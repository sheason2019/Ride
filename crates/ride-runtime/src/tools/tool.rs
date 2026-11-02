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
        match serde_json::from_value(input) {
            Ok(input) => self.execute(input),
            Err(err) => stream::iter([ToolEvent::Done(Err(err.into()))]).boxed(),
        }
    }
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
