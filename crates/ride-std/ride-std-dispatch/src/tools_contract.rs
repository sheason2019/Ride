//! The tool contract this bundle owns: a typed tool, its schema validation,
//! and the answer a call produces. Only this bundle needs `jsonschema`, so it
//! lives here rather than in the shared DTO crate.

use crate::ride::std_provider::types::{ContentBlock, ToolDisplayMeta, ToolSpec};
use crate::ride::std_workspace::ext::ToolOutputDelta;
use futures::stream::{self, BoxStream, StreamExt};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::de::DeserializeOwned;
use serde_json::Value;

pub type ToolError = Box<dyn std::error::Error + Send + Sync>;

/// What a call emits while it runs, then answers with.
pub enum ToolEvent {
    OutputDelta(ToolOutputDelta),
    Done(Result<Vec<ContentBlock>, ToolError>),
}

pub type Answer = Result<Vec<ContentBlock>, ToolError>;

pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn call(&self, input: Value) -> BoxStream<'_, ToolEvent>;
}

pub trait TypedTool: Send + Sync {
    const NAME: &'static str;
    const DESCRIPTION: &'static str;
    const DISPLAY: Option<ToolDisplayMeta> = None;
    type Input: DeserializeOwned + JsonSchema;

    fn execute(&self, input: Self::Input) -> BoxStream<'_, ToolEvent>;
}

/// A tool's input schema, as plain JSON: the protocol carries it as a string.
fn input_schema<T: JsonSchema>() -> Value {
    let root = SchemaSettings::draft07()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T>();
    serde_json::to_value(root).unwrap_or_default()
}

impl<T: TypedTool> Tool for T {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: T::NAME.into(),
            description: T::DESCRIPTION.into(),
            input_schema_json: serde_json::to_string(&input_schema::<T::Input>())
                .unwrap_or_else(|_| "{}".into()),
            display: T::DISPLAY,
        }
    }

    fn call(&self, input: Value) -> BoxStream<'_, ToolEvent> {
        let schema = input_schema::<T::Input>();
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
                return stream::iter([ToolEvent::Done(Err(ToolError::from(message)))]).boxed();
            }
        }
        match serde_json::from_value(input) {
            Ok(input) => self.execute(input),
            Err(err) => {
                let message = format!(
                    "参数格式错误，工具 `{}` 没有执行：{err}\n请修正后重新调用。",
                    T::NAME
                );
                stream::iter([ToolEvent::Done(Err(ToolError::from(message)))]).boxed()
            }
        }
    }
}

fn field_error(err: &jsonschema::ValidationError<'_>) -> String {
    let field = err.instance_path().to_string();
    let field = field.trim_start_matches('/').replace('/', ".");
    match err.kind() {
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
                type_of(err.instance())
            )
        }
        _ => format!("field \"{field}\": {err}"),
    }
}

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
