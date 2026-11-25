//! The tool contract this bundle owns: a typed tool, its schema validation,
//! and the answer a call produces. Only this bundle needs `jsonschema`, so it
//! lives here rather than in the shared DTO crate.

use futures::stream::{self, BoxStream, StreamExt};
use ride_std_core::types::{ContentBlock, ToolDisplayMeta, ToolEvent, ToolSpec};
use schemars::JsonSchema;
use schemars::r#gen::SchemaSettings;
use schemars::schema::Schema;
use serde::de::DeserializeOwned;
use serde_json::Value;

pub type Answer = Result<Vec<ContentBlock>, Box<dyn std::error::Error + Send + Sync>>;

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

impl<T: TypedTool> Tool for T {
    fn spec(&self) -> ToolSpec {
        let schema = SchemaSettings::draft07()
            .with(|settings| settings.inline_subschemas = true)
            .into_generator()
            .into_root_schema_for::<T::Input>();
        ToolSpec {
            name: T::NAME.into(),
            description: T::DESCRIPTION.into(),
            input_schema: Schema::Object(schema.schema),
            display: T::DISPLAY,
        }
    }

    fn call(&self, input: Value) -> BoxStream<'_, ToolEvent> {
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
