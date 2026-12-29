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
    pub x_open: bool,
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
        if let Some(obj) = payload.as_object()
            && obj.len() == 1
            && let Some(ref_str) = obj.get("$ref").and_then(Value::as_str)
        {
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
            node.x_open = obj.get("x-open").and_then(Value::as_bool).unwrap_or(false);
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
        node.x_open = obj.get("x-open").and_then(Value::as_bool).unwrap_or(false);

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
        x_open: false,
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
    let Some((resolved_idx, x_open)) = resolve_ref_with_open_checked(nodes, idx) else {
        return Ok(());
    };
    let node = &nodes[resolved_idx];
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
        && !(x_open && value.is_string())
    {
        return Err(format!("value at `{path}` is not an allowed enum variant"));
    }
    validate_scalar_bounds(node, value, path)?;
    validate_containers(nodes, node, value, path, depth)?;
    validate_combinators(nodes, node, x_open, value, path, depth)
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
    x_open: bool,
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
        let is_unknown_open_variant = x_open
            && matched == 0
            && matches!(value, Value::String(_) | Value::Object(_))
            && !node
                .one_of
                .iter()
                .any(|&b| value_matches_known_branch_tag(nodes, b, value));
        if matched != 1 && !is_unknown_open_variant {
            return Err(format!(
                "value at `{path}` matched {matched} oneOf branches (expected 1)"
            ));
        }
    }
    Ok(())
}

/// Checks directional structural compatibility from a `sender`'s emitted payload
/// schema to a `receiver`'s expected payload schema (`Sender → Receiver`).
///
/// Uses coinductive cycle tracking so self- and mutually-recursive schemas
/// terminate cleanly.
pub fn check_sender_to_receiver(
    sender: &PayloadValidator,
    receiver: &PayloadValidator,
) -> Result<(), String> {
    match (sender, receiver) {
        (PayloadValidator::Any, _)
        | (_, PayloadValidator::Any)
        | (PayloadValidator::Binary { .. }, PayloadValidator::Binary { .. }) => Ok(()),
        (PayloadValidator::Binary { .. }, PayloadValidator::Json { .. })
        | (PayloadValidator::Json { .. }, PayloadValidator::Binary { .. }) => {
            Err("incompatible content type (binary vs JSON)".to_string())
        }
        (
            PayloadValidator::Json {
                root: s_root,
                nodes: s_nodes,
                ..
            },
            PayloadValidator::Json {
                root: r_root,
                nodes: r_nodes,
                ..
            },
        ) => {
            let mut visited = BTreeSet::new();
            check_nodes(s_nodes, *s_root, r_nodes, *r_root, &mut visited, 0)
        }
    }
}

fn resolve_ref_idx(nodes: &[SchemaNode], idx: usize) -> usize {
    resolve_ref_with_open(nodes, idx).0
}

fn resolve_ref_with_open(nodes: &[SchemaNode], mut idx: usize) -> (usize, bool) {
    let mut open = false;
    for _ in 0..MAX_VALIDATION_DEPTH {
        open |= nodes[idx].x_open;
        if let Some(next) = nodes[idx].ref_idx {
            idx = next;
        } else {
            break;
        }
    }
    (idx, open | nodes[idx].x_open)
}

fn resolve_ref_with_open_checked(nodes: &[SchemaNode], mut idx: usize) -> Option<(usize, bool)> {
    let mut open = false;
    for _ in 0..MAX_VALIDATION_DEPTH {
        let node = nodes.get(idx)?;
        open |= node.x_open;
        if let Some(next) = node.ref_idx {
            idx = next;
        } else {
            return Some((idx, open));
        }
    }
    let node = nodes.get(idx)?;
    Some((idx, open | node.x_open))
}

fn int_format_widens(sender: IntFormat, receiver: IntFormat) -> bool {
    sender == receiver
        || matches!(
            (sender, receiver),
            (
                IntFormat::Uint16,
                IntFormat::Uint32 | IntFormat::Uint64 | IntFormat::Int32 | IntFormat::Int64
            ) | (IntFormat::Uint32, IntFormat::Uint64 | IntFormat::Int64)
                | (IntFormat::Int32, IntFormat::Int64)
        )
}

fn json_type_compatible(sender: JsonType, receiver: JsonType) -> bool {
    sender == receiver || (sender == JsonType::Integer && receiver == JsonType::Number)
}

fn union_branches(node: &SchemaNode) -> Option<&[usize]> {
    if !node.one_of.is_empty() {
        Some(&node.one_of)
    } else if !node.any_of.is_empty() {
        Some(&node.any_of)
    } else {
        None
    }
}

/// Extracts a discriminator label `(tag_kind, value)` for `oneOf`/`anyOf` branches
/// (string `const`, single-property externally tagged object, or internally tagged
/// object with a `const` string field such as `op` / `type` / `kind`).
fn branch_tag(nodes: &[SchemaNode], node: &SchemaNode) -> Option<(String, String)> {
    if let Some(Value::String(s)) = &node.const_val {
        return Some(("const".to_string(), s.clone()));
    }
    if node.properties.len() == 1
        && node.required.len() == 1
        && matches!(node.additional_props, AdditionalProps::Deny)
        && let Some((key, _)) = node.properties.iter().next()
        && node.required.contains(key)
    {
        return Some(("ext".to_string(), key.clone()));
    }
    for candidate in ["op", "type", "kind"] {
        if let Some(&prop_idx) = node.properties.get(candidate)
            && node.required.contains(candidate)
            && let Some(Value::String(v)) = &nodes[resolve_ref_idx(nodes, prop_idx)].const_val
        {
            return Some((format!("tag:{candidate}"), v.clone()));
        }
    }
    None
}

fn value_matches_known_branch_tag(nodes: &[SchemaNode], branch_idx: usize, value: &Value) -> bool {
    let branch = &nodes[resolve_ref_idx(nodes, branch_idx)];
    match branch_tag(nodes, branch) {
        Some((kind, tag)) if kind == "const" => value.as_str() == Some(tag.as_str()),
        Some((kind, tag)) if kind == "ext" => {
            value.as_object().is_some_and(|m| m.contains_key(&tag))
        }
        Some((kind, tag)) => kind.strip_prefix("tag:").is_some_and(|field| {
            value
                .as_object()
                .and_then(|m| m.get(field))
                .and_then(Value::as_str)
                == Some(tag.as_str())
        }),
        None => false,
    }
}

fn check_nodes(
    s_nodes: &[SchemaNode],
    s_idx: usize,
    r_nodes: &[SchemaNode],
    r_idx: usize,
    visited: &mut BTreeSet<(usize, usize, bool)>,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_VALIDATION_DEPTH {
        return Err("schema compatibility check exceeded max nesting depth".to_string());
    }
    let s_resolved = resolve_ref_idx(s_nodes, s_idx);
    let (r_resolved, r_open) = resolve_ref_with_open(r_nodes, r_idx);
    if !visited.insert((s_resolved, r_resolved, r_open)) {
        return Ok(());
    }
    let s = &s_nodes[s_resolved];
    let r = &r_nodes[r_resolved];

    // 1. Sender union: every branch emitted by sender must be accepted by receiver.
    if let Some(s_branches) = union_branches(s) {
        for &sb in s_branches {
            let sb_node = &s_nodes[resolve_ref_idx(s_nodes, sb)];
            if let Err(err) = check_nodes(s_nodes, sb, r_nodes, r_idx, visited, depth + 1) {
                let tag_label = branch_tag(s_nodes, sb_node).map(|(_, v)| v);
                if let Some(tag) = tag_label {
                    return Err(format!("variant `{tag}`: {err}"));
                }
                return Err(err);
            }
        }
        return Ok(());
    }

    // 2. Receiver union: match by discriminator tag when available, else find any accepting branch.
    if let Some(r_branches) = union_branches(r) {
        let s_tag = branch_tag(s_nodes, s);
        if let Some(ref st) = s_tag
            && let Some(&matched_rb) = r_branches.iter().find(|&&rb| {
                branch_tag(r_nodes, &r_nodes[resolve_ref_idx(r_nodes, rb)]).as_ref() == Some(st)
            })
        {
            return check_nodes(s_nodes, s_resolved, r_nodes, matched_rb, visited, depth + 1);
        }
        // Check nullable `anyOf: [T, { type: "null" }]` without misleading variant errors.
        if r_branches.iter().any(|&rb| {
            let mut probe = visited.clone();
            check_nodes(s_nodes, s_resolved, r_nodes, rb, &mut probe, depth + 1).is_ok()
        }) {
            return Ok(());
        }
        // Handle multi-type sender (e.g. `type: ["string", "null"]`) against receiver union.
        if s.types.len() > 1
            && s.types.iter().all(|st| {
                r_branches.iter().any(|&rb| {
                    let mut single = s.clone();
                    single.types = vec![*st];
                    let mut probe = visited.clone();
                    let (rb_resolved, rb_open) = resolve_ref_with_open(r_nodes, rb);
                    check_scalar_and_container(
                        s_nodes,
                        &single,
                        r_nodes,
                        &r_nodes[rb_resolved],
                        rb_open,
                        &mut probe,
                        depth + 1,
                    )
                    .is_ok()
                })
            })
        {
            return Ok(());
        }
        if r_open && s_tag.is_some() {
            return Ok(());
        }
        return if let Some((_, tag)) = s_tag {
            Err(format!(
                "sender emits variant `{tag}` not accepted by receiver"
            ))
        } else {
            Err("sender payload does not match any receiver union branch".to_string())
        };
    }

    check_scalar_and_container(s_nodes, s, r_nodes, r, r_open, visited, depth)
}

fn check_scalar_and_container(
    s_nodes: &[SchemaNode],
    s: &SchemaNode,
    r_nodes: &[SchemaNode],
    r: &SchemaNode,
    r_open: bool,
    visited: &mut BTreeSet<(usize, usize, bool)>,
    depth: usize,
) -> Result<(), String> {
    if !s.types.is_empty()
        && !r.types.is_empty()
        && !s
            .types
            .iter()
            .all(|st| r.types.iter().any(|rt| json_type_compatible(*st, *rt)))
    {
        return Err("incompatible JSON types".to_string());
    }
    if let (Some(sf), Some(rf)) = (s.int_format, r.int_format)
        && !int_format_widens(sf, rf)
    {
        return Err(format!("incompatible integer formats: {sf:?} vs {rf:?}"));
    }
    if let (Some(sc), Some(rc)) = (&s.const_val, &r.const_val)
        && sc != rc
    {
        return Err(format!("const mismatch: {sc} vs {rc}"));
    }
    if let (Some(s_enum), Some(r_enum)) = (&s.enum_vals, &r.enum_vals)
        && !r_open
        && let Some(missing) = s_enum.iter().find(|sv| !r_enum.contains(sv))
    {
        return Err(format!(
            "sender emits enum variant {missing} not accepted by receiver"
        ));
    }

    let sender_has_shape = !s.properties.is_empty()
        || !s.required.is_empty()
        || matches!(s.additional_props, AdditionalProps::Deny);
    if sender_has_shape {
        for req in &r.required {
            if !s.properties.contains_key(req) || !s.required.contains(req) {
                return Err(format!(
                    "missing required property `{req}` expected by receiver"
                ));
            }
        }
    }
    for (prop, &s_prop_idx) in &s.properties {
        if let Some(&r_prop_idx) = r.properties.get(prop) {
            check_nodes(s_nodes, s_prop_idx, r_nodes, r_prop_idx, visited, depth + 1)
                .map_err(|err| format!("property `{prop}`: {err}"))?;
        } else {
            match r.additional_props {
                AdditionalProps::Allow => {}
                AdditionalProps::Deny => {
                    return Err(format!(
                        "sender provides unexpected property `{prop}` rejected by receiver"
                    ));
                }
                AdditionalProps::Schema(r_addl) => {
                    check_nodes(s_nodes, s_prop_idx, r_nodes, r_addl, visited, depth + 1)
                        .map_err(|err| format!("property `{prop}`: {err}"))?;
                }
            }
        }
    }
    if let (Some(s_item), Some(r_item)) = (s.items, r.items) {
        check_nodes(s_nodes, s_item, r_nodes, r_item, visited, depth + 1)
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

    fn compile_validator(val: Value, root_name: &str) -> PayloadValidator {
        let schemas: Map<String, Value> =
            serde_json::from_value(json!({ root_name: val })).unwrap();
        let (nodes, names) = SchemaCompiler::compile_all(&schemas).unwrap();
        PayloadValidator::Json {
            root: names[root_name],
            nodes,
            names,
            max_bytes: None,
        }
    }

    #[test]
    fn compatibility_checks_direction_unions_x_open_and_recursion() {
        let bin = PayloadValidator::Binary { max_bytes: None };
        let pv = compile_validator(
            json!({
                "type": "object",
                "required": ["id", "text"],
                "properties": {
                    "id": { "type": "string" },
                    "text": { "type": "string" }
                }
            }),
            "Req",
        );
        assert!(check_sender_to_receiver(&bin, &pv).is_err());

        // Missing required field & extra optional field allowed when receiver allows additionalProps.
        let missing = compile_validator(
            json!({
                "type": "object",
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }),
            "Req",
        );
        assert!(check_sender_to_receiver(&missing, &pv).is_err());
        let with_extra = compile_validator(
            json!({
                "type": "object",
                "required": ["id", "text"],
                "properties": {
                    "id": { "type": "string" },
                    "text": { "type": "string" },
                    "extra": { "type": ["boolean", "null"] }
                }
            }),
            "Req",
        );
        assert!(check_sender_to_receiver(&with_extra, &pv).is_ok());

        // Nullable sender -> non-null receiver rejected.
        let nullable_text = compile_validator(
            json!({
                "type": "object",
                "required": ["id", "text"],
                "properties": {
                    "id": { "type": "string" },
                    "text": { "type": ["string", "null"] }
                }
            }),
            "Req",
        );
        assert!(check_sender_to_receiver(&nullable_text, &pv).is_err());

        // oneOf subset accepted; unknown variant rejected unless receiver has x-open: true;
        // known variant with wrong inner field type still rejected even with x-open: true.
        let sender_ev = compile_validator(
            json!({
                "oneOf": [
                    { "type": "object", "required": ["A"], "additionalProperties": false, "properties": { "A": { "type": "string" } } },
                    { "type": "object", "required": ["B"], "additionalProperties": false, "properties": { "B": { "type": "integer", "format": "int32" } } }
                ]
            }),
            "Ev",
        );
        let recv_closed = compile_validator(
            json!({
                "oneOf": [
                    { "type": "object", "required": ["A"], "additionalProperties": false, "properties": { "A": { "type": "string" } } }
                ]
            }),
            "Ev",
        );
        let err = check_sender_to_receiver(&sender_ev, &recv_closed).unwrap_err();
        assert!(err.contains("B"), "{err}");

        let recv_open = compile_validator(
            json!({
                "x-open": true,
                "oneOf": [
                    { "type": "object", "required": ["A"], "additionalProperties": false, "properties": { "A": { "type": "string" } } }
                ]
            }),
            "Ev",
        );
        assert!(check_sender_to_receiver(&sender_ev, &recv_open).is_ok());

        let recv_open_wrong_a = compile_validator(
            json!({
                "x-open": true,
                "oneOf": [
                    { "type": "object", "required": ["A"], "additionalProperties": false, "properties": { "A": { "type": "integer" } } }
                ]
            }),
            "Ev",
        );
        let bad_a = check_sender_to_receiver(&sender_ev, &recv_open_wrong_a).unwrap_err();
        assert!(bad_a.contains("A"), "{bad_a}");

        // Self-recursive schema terminates cleanly.
        let rec_schemas: Map<String, Value> = serde_json::from_value(json!({
            "Node": {
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "next": { "anyOf": [{ "$ref": "#/components/schemas/Node" }, { "type": "null" }] }
                }
            }
        }))
        .unwrap();
        let (rn, rnames) = SchemaCompiler::compile_all(&rec_schemas).unwrap();
        let rec_v = PayloadValidator::Json {
            root: rnames["Node"],
            nodes: rn,
            names: rnames,
            max_bytes: None,
        };
        assert!(check_sender_to_receiver(&rec_v, &rec_v).is_ok());

        // Sibling `"x-open": true` next to `$ref` propagates to both runtime validation
        // and sender->receiver compatibility checks.
        let ref_open_schemas: Map<String, Value> = serde_json::from_value(json!({
            "Ev": {
                "oneOf": [
                    { "type": "object", "required": ["A"], "additionalProperties": false, "properties": { "A": { "type": "string" } } }
                ]
            }
        }))
        .unwrap();
        let mut compiler = SchemaCompiler::new(&ref_open_schemas).unwrap();
        let open_root = compiler
            .compile_payload(
                &json!({ "$ref": "#/components/schemas/Ev", "x-open": true }),
                "open_ev",
            )
            .unwrap();
        let (onodes, onames) = compiler.finish();
        let recv_ref_open = PayloadValidator::Json {
            root: open_root,
            nodes: onodes,
            names: onames,
            max_bytes: None,
        };
        assert!(check_sender_to_receiver(&sender_ev, &recv_ref_open).is_ok());
        assert!(recv_ref_open.validate_bytes(br#"{"B":42}"#).is_ok());
        assert!(
            recv_ref_open
                .validate_bytes(br#"{"FutureEvent":{"A":1}}"#)
                .is_ok()
        );
        assert!(recv_ref_open.validate_bytes(br#"{"A":42}"#).is_err());
        assert!(
            recv_ref_open
                .validate_bytes(br#"{"A":"ok","extra":1}"#)
                .is_err()
        );
    }
}
