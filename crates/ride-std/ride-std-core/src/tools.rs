//! A tool as it runs, wherever that is, and what a call streams back: the
//! contract shared by ride-std and the machine module.

//! A tool as it runs, wherever that is, and what a call streams back.

use crate::types::ContentBlock;
use futures::stream::{self, BoxStream, StreamExt};
use schemars::JsonSchema;
use schemars::r#gen::SchemaSettings;
use schemars::schema::Schema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

// The streamed-output shape moved to `ride-std-core` with the rest of the
// pure DTOs; this re-export keeps `tool::ToolOutputDelta` the path it was.
pub use crate::types::ToolOutputDelta;

/// What a call answers with: its content blocks, or the failure. The engine's
/// `Answer`, shared so the tool contract is one type everywhere.
pub type Answer = Result<Vec<ContentBlock>, Box<dyn std::error::Error + Send + Sync>>;

/// Who a call runs for: the agent that made it, and what its model takes in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caller {
    pub agent_id: String,
    /// Whether the agent's model takes image input.
    pub vision: bool,
    /// Whether the agent is a sub-agent: some tools are a person's own.
    #[serde(default)]
    pub subagent: bool,
    /// The directory this call runs in on its machine. A dispatcher replaces
    /// it with the agent's current tool context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<std::path::PathBuf>,
}

pub trait Tool: Send + Sync {
    /// The tool as the model sees it.
    fn spec(&self) -> crate::types::ToolSpec;

    /// Runs one call. The stream ends with `ToolEvent::Done`.
    fn call(&self, input: Value) -> BoxStream<'_, ToolEvent>;
}

/// A tool with a typed input. Its spec is drawn from the input's schema, and a
/// call whose input does not parse fails before it reaches the tool.
pub trait TypedTool: Send + Sync {
    const NAME: &'static str;
    const DESCRIPTION: &'static str;
    /// Presentation hints the shells read; a tool that names none keeps the
    /// plain rendering it always had.
    const DISPLAY: Option<crate::types::ToolDisplayMeta> = None;
    type Input: DeserializeOwned + JsonSchema;

    fn execute(&self, input: Self::Input) -> BoxStream<'_, ToolEvent>;
}

impl<T: TypedTool> Tool for T {
    fn spec(&self) -> crate::types::ToolSpec {
        let schema = SchemaSettings::draft07()
            .with(|settings| settings.inline_subschemas = true)
            .into_generator()
            .into_root_schema_for::<T::Input>();
        crate::types::ToolSpec {
            name: T::NAME.into(),
            description: T::DESCRIPTION.into(),
            input_schema: Schema::Object(schema.schema),
            display: T::DISPLAY,
        }
    }

    fn call(&self, input: Value) -> BoxStream<'_, ToolEvent> {
        // The schema reads the arguments field by field: a wrong shape
        // fails with each field named — what it was expected to be, what
        // came instead — so the model knows exactly what to mend, not
        // merely that the call was refused.
        let schema = SchemaSettings::draft07()
            .with(|settings| settings.inline_subschemas = true)
            .into_generator()
            .into_root_schema_for::<T::Input>();
        let schema = serde_json::to_value(&schema).unwrap_or_default();
        if let Ok(validator) = jsonschema::validator_for(&schema) {
            let errors: Vec<String> = validator
                .iter_errors(&input)
                .map(|err| field_error(&err))
                .collect();
            if !errors.is_empty() {
                let message = format!(
                    "参数格式错误，工具 `{}` 没有执行：\n{}\n请修正后重新调用。",
                    T::NAME,
                    errors.join("\n")
                );
                return stream::iter([ToolEvent::Done(Err(Box::<
                    dyn std::error::Error + Send + Sync,
                >::from(message)))])
                .boxed();
            }
        }
        match serde_json::from_value(input) {
            Ok(input) => self.execute(input),
            Err(err) => {
                let message = format!(
                    "参数格式错误，工具 `{}` 没有执行：{err}\n请修正后重新调用。",
                    T::NAME
                );
                stream::iter([ToolEvent::Done(Err(Box::<
                    dyn std::error::Error + Send + Sync,
                >::from(message)))])
                .boxed()
            }
        }
    }
}

/// One field's failure, in the model's own terms: what the field was
/// expected to be, and what it came as.
fn field_error(err: &jsonschema::ValidationError<'_>) -> String {
    let field = err.instance_path.to_string();
    let field = field.trim_start_matches('/').replace('/', ".");
    match &err.kind {
        jsonschema::error::ValidationErrorKind::Type { kind } => {
            let expected = match kind {
                jsonschema::error::TypeKind::Single(t) => format!("{t}"),
                jsonschema::error::TypeKind::Multiple(ts) => format!("{ts:?}")
                    .trim_start_matches("PrimitiveTypesBitMap(")
                    .trim_end_matches(')')
                    .to_string(),
            };
            format!(
                "field \"{field}\": expect {expected} but got {}",
                type_of(&err.instance)
            )
        }
        _ => format!("field \"{field}\": {err}"),
    }
}

/// The JSON value's kind, in the model's own words.
fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// What a call streams: its output as it runs, then its answer.
pub enum ToolEvent {
    /// An increment of its output, for whoever watches. It never reaches the
    /// model.
    OutputDelta(ToolOutputDelta),
    Done(Answer),
}
