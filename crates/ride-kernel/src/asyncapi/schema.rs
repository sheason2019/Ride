//! Pre-compiled zero-dependency JSON Schema / binary payload validator for
//! AsyncAPI 3.0 message contracts embedded in `module.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Map, Value};

const MAX_VALIDATION_DEPTH: usize = 32;

/// Compiled payload validator attached to an AsyncAPI message or operation side.
#[derive(Debug, Clone, Default)]
pub enum PayloadValidator {
    /// No payload schema specified (accepts any byte slice).
    #[default]
    Any,
    /// Raw binary frame (`contentType: "application/octet-stream"`).
    Binary { max_bytes: Option<usize> },
    /// Strict JSON Schema subset compiled against local `#/components/schemas/*` refs.
    Json {
        root: usize,
        nodes: Arc<Vec<SchemaNode>>,
        names: Arc<BTreeMap<String, usize>>,
        max_bytes: Option<usize>,
    },
}

#[derive(Debug, Clone)]
pub enum AdditionalProps {
    Allow,
    Deny,
    Schema(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntFormat {
    Uint16,
    Uint32,
    Uint64,
    Int32,
    Int64,
}

impl IntFormat {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "uint16" => Some(Self::Uint16),
            "uint32" => Some(Self::Uint32),
            "uint64" => Some(Self::Uint64),
            "int32" => Some(Self::Int32),
            "int64" => Some(Self::Int64),
            _ => None,
        }
    }

    fn check(self, value: &Value, path: &str) -> Result<(), String> {
        let Some(num) = value.as_number() else {
            return Ok(());
        };
        let ok = match self {
            Self::Uint16 => num.as_u64().is_some_and(|v| u16::try_from(v).is_ok()),
            Self::Uint32 => num.as_u64().is_some_and(|v| u32::try_from(v).is_ok()),
            Self::Uint64 => num.as_u64().is_some(),
            Self::Int32 => num.as_i64().is_some_and(|v| i32::try_from(v).is_ok()),
            Self::Int64 => num.as_i64().is_some(),
        };
        if ok {
            Ok(())
        } else {
            Err(format!("integer at `{path}` is out of range for {self:?}"))
        }
    }
}

#[derive(Debug, Clone)]
pub struct SchemaNode {
    pub ref_idx: Option<usize>,
    pub types: Vec<JsonType>,
    pub int_format: Option<IntFormat>,
    pub const_val: Option<Value>,
    pub enum_vals: Option<Vec<Value>>,
    pub properties: BTreeMap<String, usize>,
    pub required: BTreeSet<String>,
    pub additional_props: AdditionalProps,
    pub items: Option<usize>,
    pub min_items: Option<usize>,
    pub max_items: Option<usize>,
    pub min_length: Option<usize>,
    pub max_length: Option<usize>,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub one_of: Vec<usize>,
    pub any_of: Vec<usize>,
    pub all_of: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonType {
    Null,
    Bool,
    Integer,
    Number,
    String,
    Array,
    Object,
}

impl JsonType {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "null" => Ok(Self::Null),
            "boolean" => Ok(Self::Bool),
            "integer" => Ok(Self::Integer),
            "number" => Ok(Self::Number),
            "string" => Ok(Self::String),
            "array" => Ok(Self::Array),
            "object" => Ok(Self::Object),
            other => Err(format!("unsupported JSON Schema type `{other}`")),
        }
    }

    fn matches(self, val: &Value) -> bool {
        match (self, val) {
            (Self::Integer, Value::Number(n)) => n.is_i64() || n.is_u64(),
            (Self::Null, Value::Null)
            | (Self::Bool, Value::Bool(_))
            | (Self::Number, Value::Number(_))
            | (Self::String, Value::String(_))
            | (Self::Array, Value::Array(_))
            | (Self::Object, Value::Object(_)) => true,
            _ => false,
        }
    }
}

pub type CompiledSchemaTable = (Arc<Vec<SchemaNode>>, Arc<BTreeMap<String, usize>>);

/// Compiler state holding all named schemas in one AsyncAPI document.
pub struct SchemaCompiler<'a> {
    raw_schemas: &'a Map<String, Value>,
    nodes: Vec<SchemaNode>,
    names: BTreeMap<String, usize>,
}

impl<'a> SchemaCompiler<'a> {
    pub fn new(raw_schemas: &'a Map<String, Value>) -> Result<Self, String> {
        let mut compiler = Self {
            raw_schemas,
            nodes: Vec::new(),
            names: BTreeMap::new(),
        };
        // Pre-allocate slots for all named schemas so self/mutual `$ref` resolve cleanly.
        for name in raw_schemas.keys() {
            let idx = compiler.nodes.len();
            compiler.nodes.push(empty_node());
            compiler.names.insert(name.clone(), idx);
        }
        for (name, schema) in raw_schemas {
            let idx = compiler.names[name];
            let node = compiler.compile_node(schema, name)?;
            compiler.nodes[idx] = node;
        }
        Ok(compiler)
    }

    pub fn compile_payload(&mut self, payload: &Value, ctx: &str) -> Result<usize, String> {
        if let Some(ref_str) = payload.get("$ref").and_then(Value::as_str) {
            let schema_name = ref_str
                .strip_prefix("#/components/schemas/")
                .ok_or_else(|| {
                    format!("schema `{ctx}` payload `$ref` must reference `#/components/schemas/`")
                })?;
            return self.names.get(schema_name).copied().ok_or_else(|| {
                format!("schema `{ctx}` references unknown schema `{schema_name}`")
            });
        }
        self.compile_inline(payload, ctx)
    }

    pub fn finish(self) -> CompiledSchemaTable {
        (Arc::new(self.nodes), Arc::new(self.names))
    }

    #[cfg(test)]
    pub fn compile_all(raw_schemas: &'a Map<String, Value>) -> Result<CompiledSchemaTable, String> {
        Ok(Self::new(raw_schemas)?.finish())
    }

    fn compile_inline(&mut self, schema: &Value, ctx: &str) -> Result<usize, String> {
        let idx = self.nodes.len();
        self.nodes.push(empty_node());
        let node = self.compile_node(schema, ctx)?;
        self.nodes[idx] = node;
        Ok(idx)
    }

    fn compile_node(&mut self, schema: &Value, ctx: &str) -> Result<SchemaNode, String> {
        let Some(obj) = schema.as_object() else {
            return Err(format!("schema `{ctx}` must be a JSON object"));
        };
        let mut node = empty_node();

        if let Some(ref_str) = obj.get("$ref").and_then(Value::as_str) {
            let target = ref_str
                .strip_prefix("#/components/schemas/")
                .ok_or_else(|| format!("schema `{ctx}` uses unsupported $ref `{ref_str}`"))?;
            let Some(&target_idx) = self.names.get(target) else {
                return Err(format!(
                    "schema `{ctx}` references unknown schema `{target}`"
                ));
            };
            node.ref_idx = Some(target_idx);
            return Ok(node);
        }

        if let Some(ty_val) = obj.get("type") {
            match ty_val {
                Value::String(s) => node.types.push(JsonType::parse(s)?),
                Value::Array(arr) => {
                    for item in arr {
                        let s = item.as_str().ok_or_else(|| {
                            format!("schema `{ctx}` `type` array entries must be strings")
                        })?;
                        node.types.push(JsonType::parse(s)?);
                    }
                }
                _ => {
                    return Err(format!(
                        "schema `{ctx}` `type` must be a string or string array"
                    ));
                }
            }
        }

        node.int_format = obj
            .get("format")
            .and_then(Value::as_str)
            .and_then(IntFormat::parse);
        node.const_val = obj.get("const").cloned();
        if let Some(arr) = obj.get("enum").and_then(Value::as_array) {
            node.enum_vals = Some(arr.clone());
        }

        if let Some(props) = obj.get("properties").and_then(Value::as_object) {
            for (k, v) in props {
                let child = self.compile_inline(v, &format!("{ctx}.{k}"))?;
                node.properties.insert(k.clone(), child);
            }
        }
        if let Some(req) = obj.get("required").and_then(Value::as_array) {
            for item in req {
                let name = item
                    .as_str()
                    .ok_or_else(|| format!("schema `{ctx}` `required` entries must be strings"))?;
                node.required.insert(name.to_string());
            }
        }
        if let Some(addl) = obj.get("additionalProperties") {
            node.additional_props = match addl {
                Value::Bool(true) => AdditionalProps::Allow,
                Value::Bool(false) => AdditionalProps::Deny,
                Value::Object(_) => {
                    let child = self.compile_inline(addl, &format!("{ctx}.*"))?;
                    AdditionalProps::Schema(child)
                }
                _ => {
                    return Err(format!(
                        "schema `{ctx}` `additionalProperties` must be bool or object"
                    ));
                }
            };
        }

        if let Some(items) = obj.get("items") {
            node.items = Some(self.compile_inline(items, &format!("{ctx}[]"))?);
        }
        node.min_items = obj
            .get("minItems")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok());
        node.max_items = obj
            .get("maxItems")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok());
        node.min_length = obj
            .get("minLength")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok());
        node.max_length = obj
            .get("maxLength")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok());
        node.minimum = obj.get("minimum").and_then(Value::as_f64);
        node.maximum = obj.get("maximum").and_then(Value::as_f64);

        for (key, target) in [
            ("oneOf", &mut node.one_of),
            ("anyOf", &mut node.any_of),
            ("allOf", &mut node.all_of),
        ] {
            if let Some(arr) = obj.get(key).and_then(Value::as_array) {
                for (i, branch) in arr.iter().enumerate() {
                    if let Some(raw_ref) = branch.get("$ref").and_then(Value::as_str)
                        && let Some(name) = raw_ref.strip_prefix("#/components/schemas/")
                        && !self.raw_schemas.contains_key(name)
                    {
                        return Err(format!(
                            "schema `{ctx}` {key}[{i}] references unknown schema `{name}`"
                        ));
                    }
                    let b_idx = self.compile_inline(branch, &format!("{ctx}.{key}[{i}]"))?;
                    target.push(b_idx);
                }
            }
        }

        Ok(node)
    }
}

fn empty_node() -> SchemaNode {
    SchemaNode {
        ref_idx: None,
        types: Vec::new(),
        int_format: None,
        const_val: None,
        enum_vals: None,
        properties: BTreeMap::new(),
        required: BTreeSet::new(),
        additional_props: AdditionalProps::Allow,
        items: None,
        min_items: None,
        max_items: None,
        min_length: None,
        max_length: None,
        minimum: None,
        maximum: None,
        one_of: Vec::new(),
        any_of: Vec::new(),
        all_of: Vec::new(),
    }
}

impl PayloadValidator {
    pub fn validate_bytes(&self, bytes: &[u8]) -> Result<(), String> {
        match self {
            Self::Any => Ok(()),
            Self::Binary { max_bytes } => {
                if let Some(limit) = max_bytes
                    && bytes.len() > *limit
                {
                    return Err(format!(
                        "binary payload size {} exceeds limit {limit}",
                        bytes.len()
                    ));
                }
                Ok(())
            }
            Self::Json {
                root,
                nodes,
                max_bytes,
                ..
            } => {
                if let Some(limit) = max_bytes
                    && bytes.len() > *limit
                {
                    return Err(format!(
                        "JSON payload size {} exceeds limit {limit}",
                        bytes.len()
                    ));
                }
                let value: Value = serde_json::from_slice(bytes)
                    .map_err(|err| format!("payload is not valid JSON: {err}"))?;
                validate_node(nodes, *root, &value, "$", 0)
            }
        }
    }
}

fn validate_node(
    nodes: &[SchemaNode],
    idx: usize,
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_VALIDATION_DEPTH {
        return Err(format!(
            "payload validation depth exceeded at `{path}` (max {MAX_VALIDATION_DEPTH})"
        ));
    }
    let Some(node) = nodes.get(idx) else {
        return Ok(());
    };
    if let Some(ref_idx) = node.ref_idx {
        return validate_node(nodes, ref_idx, value, path, depth + 1);
    }
    if !node.types.is_empty() && !node.types.iter().any(|t| t.matches(value)) {
        return Err(format!("type mismatch at `{path}`"));
    }
    if let Some(expected) = &node.const_val
        && value != expected
    {
        return Err(format!("value at `{path}` must equal {expected}"));
    }
    if let Some(allowed) = &node.enum_vals
        && !allowed.contains(value)
    {
        return Err(format!("value at `{path}` is not an allowed enum variant"));
    }
    validate_scalar_bounds(node, value, path)?;
    validate_containers(nodes, node, value, path, depth)?;
    validate_combinators(nodes, node, value, path, depth)
}

fn validate_scalar_bounds(node: &SchemaNode, value: &Value, path: &str) -> Result<(), String> {
    if let Some(s) = value.as_str() {
        let len = s.chars().count();
        if let Some(min) = node.min_length
            && len < min
        {
            return Err(format!("string at `{path}` shorter than minLength {min}"));
        }
        if let Some(max) = node.max_length
            && len > max
        {
            return Err(format!("string at `{path}` longer than maxLength {max}"));
        }
    }
    if let Some(fmt) = node.int_format {
        fmt.check(value, path)?;
    }
    if let Some(num) = value.as_f64() {
        if let Some(min) = node.minimum
            && num < min
        {
            return Err(format!("number at `{path}` below minimum {min}"));
        }
        if let Some(max) = node.maximum
            && num > max
        {
            return Err(format!("number at `{path}` above maximum {max}"));
        }
    }
    Ok(())
}

fn validate_containers(
    nodes: &[SchemaNode],
    node: &SchemaNode,
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<(), String> {
    if let Some(arr) = value.as_array() {
        if let Some(min) = node.min_items
            && arr.len() < min
        {
            return Err(format!("array at `{path}` has fewer than {min} items"));
        }
        if let Some(max) = node.max_items
            && arr.len() > max
        {
            return Err(format!("array at `{path}` exceeds {max} items"));
        }
        if let Some(item_idx) = node.items {
            for (i, item) in arr.iter().enumerate() {
                validate_node(nodes, item_idx, item, &format!("{path}[{i}]"), depth + 1)?;
            }
        }
    }
    if let Some(obj) = value.as_object() {
        for req in &node.required {
            if !obj.contains_key(req) {
                return Err(format!("missing required property `{path}.{req}`"));
            }
        }
        for (k, v) in obj {
            if let Some(&prop_idx) = node.properties.get(k) {
                validate_node(nodes, prop_idx, v, &format!("{path}.{k}"), depth + 1)?;
            } else {
                match &node.additional_props {
                    AdditionalProps::Allow => {}
                    AdditionalProps::Deny => {
                        return Err(format!("unexpected property `{path}.{k}`"));
                    }
                    AdditionalProps::Schema(addl_idx) => {
                        validate_node(nodes, *addl_idx, v, &format!("{path}.{k}"), depth + 1)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_combinators(
    nodes: &[SchemaNode],
    node: &SchemaNode,
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<(), String> {
    for &b in &node.all_of {
        validate_node(nodes, b, value, path, depth + 1)?;
    }
    if !node.any_of.is_empty()
        && !node
            .any_of
            .iter()
            .any(|&b| validate_node(nodes, b, value, path, depth + 1).is_ok())
    {
        return Err(format!("value at `{path}` did not match anyOf branch"));
    }
    if !node.one_of.is_empty() {
        let matched = node
            .one_of
            .iter()
            .filter(|&&b| validate_node(nodes, b, value, path, depth + 1).is_ok())
            .count();
        if matched != 1 {
            return Err(format!(
                "value at `{path}` matched {matched} oneOf branches (expected 1)"
            ));
        }
    }
    Ok(())
}

/// Checks structural compatibility between a consumer's expected payload schema
/// and the provider's authoritative schema at dependency resolution time.
pub fn are_payloads_compatible(
    consumer: &PayloadValidator,
    provider: &PayloadValidator,
) -> Result<(), String> {
    match (consumer, provider) {
        (PayloadValidator::Any, _)
        | (_, PayloadValidator::Any)
        | (PayloadValidator::Binary { .. }, PayloadValidator::Binary { .. }) => Ok(()),
        (PayloadValidator::Binary { .. }, PayloadValidator::Json { .. })
        | (PayloadValidator::Json { .. }, PayloadValidator::Binary { .. }) => {
            Err("incompatible content type (binary vs JSON)".to_string())
        }
        (
            PayloadValidator::Json {
                root: c_root,
                nodes: c_nodes,
                ..
            },
            PayloadValidator::Json {
                root: p_root,
                nodes: p_nodes,
                ..
            },
        ) => compare_nodes(c_nodes, *c_root, p_nodes, *p_root, 0),
    }
}

fn resolve_ref(nodes: &[SchemaNode], mut idx: usize) -> &SchemaNode {
    for _ in 0..MAX_VALIDATION_DEPTH {
        if let Some(next) = nodes[idx].ref_idx {
            idx = next;
        } else {
            break;
        }
    }
    &nodes[idx]
}

fn compare_nodes(
    c_nodes: &[SchemaNode],
    c_idx: usize,
    p_nodes: &[SchemaNode],
    p_idx: usize,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_VALIDATION_DEPTH {
        return Err("schema compatibility check exceeded max nesting depth".to_string());
    }
    let c = resolve_ref(c_nodes, c_idx);
    let p = resolve_ref(p_nodes, p_idx);

    if !c.types.is_empty() && !p.types.is_empty() && !c.types.iter().all(|ct| p.types.contains(ct))
    {
        return Err("incompatible JSON types".to_string());
    }
    if let (Some(cf), Some(pf)) = (c.int_format, p.int_format)
        && cf != pf
    {
        return Err(format!("incompatible integer formats: {cf:?} vs {pf:?}"));
    }
    if let (Some(c_enum), Some(p_enum)) = (&c.enum_vals, &p.enum_vals)
        && !c_enum.iter().all(|cv| p_enum.contains(cv))
    {
        return Err("consumer expects enum variant not offered by provider".to_string());
    }
    // Every required field demanded by provider must exist in consumer's declared properties
    // when consumer declares an explicit object shape.
    if !c.properties.is_empty() && !p.required.is_empty() {
        for req in &p.required {
            if !c.properties.contains_key(req) {
                return Err(format!(
                    "missing required property `{req}` expected by provider"
                ));
            }
        }
    }
    for (prop, &c_prop_idx) in &c.properties {
        if let Some(&p_prop_idx) = p.properties.get(prop) {
            compare_nodes(c_nodes, c_prop_idx, p_nodes, p_prop_idx, depth + 1)
                .map_err(|err| format!("property `{prop}`: {err}"))?;
        }
    }
    if let (Some(c_item), Some(p_item)) = (c.items, p.items) {
        compare_nodes(c_nodes, c_item, p_nodes, p_item, depth + 1)
            .map_err(|err| format!("items: {err}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_validator_enforces_required_additional_props_and_one_of() {
        let schemas: Map<String, Value> = serde_json::from_value(json!({
            "Cmd": {
                "oneOf": [
                    {
                        "type": "object",
                        "required": ["op", "n"],
                        "additionalProperties": false,
                        "properties": {
                            "op": { "const": "inc" },
                            "n": { "type": "integer", "minimum": 1, "maximum": 10 }
                        }
                    },
                    {
                        "type": "object",
                        "required": ["op"],
                        "additionalProperties": false,
                        "properties": {
                            "op": { "const": "reset" }
                        }
                    }
                ]
            }
        }))
        .unwrap();
        let (nodes, names) = SchemaCompiler::compile_all(&schemas).unwrap();
        let validator = PayloadValidator::Json {
            root: names["Cmd"],
            nodes,
            names,
            max_bytes: Some(256),
        };
        assert!(validator.validate_bytes(br#"{"op":"inc","n":5}"#).is_ok());
        assert!(validator.validate_bytes(br#"{"op":"reset"}"#).is_ok());
        assert!(validator.validate_bytes(br#"{"op":"inc","n":0}"#).is_err());
        assert!(
            validator
                .validate_bytes(br#"{"op":"inc","n":5,"extra":true}"#)
                .is_err()
        );
        assert!(validator.validate_bytes(br#"not-json"#).is_err());
    }

    #[test]
    fn compatibility_rejects_binary_vs_json_and_missing_required_fields() {
        let bin = PayloadValidator::Binary { max_bytes: None };
        let schemas_p: Map<String, Value> = serde_json::from_value(json!({
            "Req": {
                "type": "object",
                "required": ["id", "text"],
                "properties": {
                    "id": { "type": "string" },
                    "text": { "type": "string" }
                }
            }
        }))
        .unwrap();
        let (pn, pnames) = SchemaCompiler::compile_all(&schemas_p).unwrap();
        let pv = PayloadValidator::Json {
            root: pnames["Req"],
            nodes: pn,
            names: pnames,
            max_bytes: None,
        };
        assert!(are_payloads_compatible(&bin, &pv).is_err());

        let schemas_c: Map<String, Value> = serde_json::from_value(json!({
            "Req": {
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" }
                }
            }
        }))
        .unwrap();
        let (cn, cnames) = SchemaCompiler::compile_all(&schemas_c).unwrap();
        let cv = PayloadValidator::Json {
            root: cnames["Req"],
            nodes: cn,
            names: cnames,
            max_bytes: None,
        };
        assert!(are_payloads_compatible(&cv, &pv).is_err());
    }
}
