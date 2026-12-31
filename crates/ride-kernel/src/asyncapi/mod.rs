//! AsyncAPI 3.0 contract model and compiled runtime policy table for Ride's
//! Zenoh message bus.

pub mod bundle;
pub mod kernel_spec;
pub mod schema;

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::identity::{CanonicalId, channel_pattern_matches, compile_address_template};
pub use schema::{PayloadValidator, SchemaCompiler, check_sender_to_receiver};

/// Default channel access policy declared by the channel authority (`x-default-permissions`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultPermission {
    Allow,
    Approve,
    #[default]
    Reject,
}

/// AsyncAPI 3.0 operation direction (`action`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationAction {
    Send,
    Receive,
}

/// Ride transport primitive bound to an AsyncAPI operation (`x-mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationMode {
    Request,
    RequestStream,
    Gather,
    Publish,
    Liveliness,
    Virtual,
}

/// Node locality constraint (`x-locality`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelLocality {
    #[default]
    Any,
    Local,
    Central,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AsyncApiInfo {
    pub title: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefObject {
    #[serde(rename = "$ref")]
    pub ref_path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AsyncApiChannel {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<BTreeMap<String, Value>>,
    #[serde(
        rename = "x-default-permissions",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub default_permissions: Option<DefaultPermission>,
    #[serde(
        rename = "x-allow-list",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub allow_list: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub messages: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AsyncApiReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<RefObject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<RefObject>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AsyncApiOperation {
    pub action: OperationAction,
    pub channel: RefObject,
    #[serde(rename = "x-mode")]
    pub mode: OperationMode,
    #[serde(rename = "x-locality", default)]
    pub locality: ChannelLocality,
    #[serde(rename = "x-optional", default)]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<RefObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<AsyncApiReply>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AsyncApiComponents {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub messages: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub schemas: Map<String, Value>,
}

/// Embedded AsyncAPI 3.0 JSON profile inside `module.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AsyncApiSpec {
    pub asyncapi: String,
    pub info: AsyncApiInfo,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<String, AsyncApiChannel>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub operations: BTreeMap<String, AsyncApiOperation>,
    #[serde(default)]
    pub components: AsyncApiComponents,
}

#[derive(Debug, Clone)]
pub struct CompiledChannel {
    pub key: String,
    pub address: String,
    pub pattern: String,
    pub description: String,
    pub default_permission: DefaultPermission,
    pub allow_list: Vec<String>,
    pub has_explicit_default: bool,
}

#[derive(Debug, Clone)]
pub struct CompiledOperation {
    pub name: String,
    pub action: OperationAction,
    pub channel_idx: usize,
    pub pattern: String,
    pub mode: OperationMode,
    pub locality: ChannelLocality,
    pub optional: bool,
    pub summary: String,
    pub request_validator: PayloadValidator,
    pub reply_validator: PayloadValidator,
}

impl CompiledOperation {
    /// Returns `true` when this operation makes the owning module the single
    /// authority (policy owner) for its channel.
    pub fn is_authority(&self) -> bool {
        match self.mode {
            OperationMode::Request | OperationMode::RequestStream => {
                self.action == OperationAction::Receive
            }
            OperationMode::Publish | OperationMode::Gather | OperationMode::Liveliness => {
                self.action == OperationAction::Send
            }
            OperationMode::Virtual => false,
        }
    }
}

/// Pre-compiled runtime representation of one module's `AsyncApiSpec`.
#[derive(Debug, Clone, Default)]
pub struct CompiledAsyncApi {
    pub channels: Vec<CompiledChannel>,
    pub operations: Vec<CompiledOperation>,
}

impl CompiledAsyncApi {
    pub fn compile(spec: &AsyncApiSpec) -> Result<Self, String> {
        if !spec.asyncapi.starts_with("3.") {
            return Err(format!(
                "unsupported asyncapi version `{}` (expected `3.x`)",
                spec.asyncapi
            ));
        }
        let mut compiler = SchemaCompiler::new(&spec.components.schemas)?;

        let mut channel_indices = BTreeMap::new();
        let mut channels = Vec::with_capacity(spec.channels.len());
        for (key, ch) in &spec.channels {
            let pattern = compile_address_template(&ch.address)?;
            let mut allow_list = Vec::with_capacity(ch.allow_list.len());
            for raw_id in &ch.allow_list {
                let canon = CanonicalId::parse(raw_id)?;
                allow_list.push(canon.into_string());
            }
            let idx = channels.len();
            channel_indices.insert(key.clone(), idx);
            channels.push(CompiledChannel {
                key: key.clone(),
                address: ch.address.clone(),
                pattern,
                description: ch
                    .description
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string(),
                default_permission: ch.default_permissions.unwrap_or(DefaultPermission::Reject),
                allow_list,
                has_explicit_default: ch.default_permissions.is_some(),
            });
        }

        let mut pending_ops = Vec::with_capacity(spec.operations.len());
        for (name, op) in &spec.operations {
            let ch_key = op
                .channel
                .ref_path
                .strip_prefix("#/channels/")
                .ok_or_else(|| {
                    format!(
                        "operation `{name}` channel `$ref` must start with `#/channels/`, got `{}`",
                        op.channel.ref_path
                    )
                })?;
            let Some(&channel_idx) = channel_indices.get(ch_key) else {
                return Err(format!(
                    "operation `{name}` references unknown channel `{ch_key}`"
                ));
            };
            let ch = &spec.channels[ch_key];
            if op.mode == OperationMode::Virtual && op.action == OperationAction::Receive {
                return Err(format!(
                    "operation `{name}` cannot use action `receive` with mode `virtual`"
                ));
            }
            let has_reply_binding = op.reply.as_ref().is_some_and(|r| !r.messages.is_empty());
            let req_pending = resolve_message_validator(
                spec,
                ch,
                &op.messages,
                &mut compiler,
                true,
                has_reply_binding,
                name,
            )?;
            let reply_refs = op
                .reply
                .as_ref()
                .map(|r| r.messages.as_slice())
                .unwrap_or(&[]);
            let reply_pending = resolve_message_validator(
                spec,
                ch,
                reply_refs,
                &mut compiler,
                false,
                has_reply_binding,
                name,
            )?;
            pending_ops.push((name, op, channel_idx, req_pending, reply_pending));
        }

        let (schema_nodes, schema_names) = compiler.finish();
        let operations = pending_ops
            .into_iter()
            .map(|(name, op, channel_idx, req_p, reply_p)| {
                let is_auth = matches!(
                    (op.mode, op.action),
                    (
                        OperationMode::Request | OperationMode::RequestStream,
                        OperationAction::Receive
                    ) | (
                        OperationMode::Publish | OperationMode::Gather | OperationMode::Liveliness,
                        OperationAction::Send
                    )
                );
                let summary = non_empty_trimmed(op.description.as_deref())
                    .or_else(|| non_empty_trimmed(op.summary.as_deref()))
                    .or_else(|| {
                        (!is_auth)
                            .then(|| channels[channel_idx].description.as_str())
                            .and_then(|s| non_empty_trimmed(Some(s)))
                    })
                    .unwrap_or_default();
                CompiledOperation {
                    name: name.clone(),
                    action: op.action,
                    channel_idx,
                    pattern: channels[channel_idx].pattern.clone(),
                    mode: op.mode,
                    locality: op.locality,
                    optional: op.optional,
                    summary,
                    request_validator: req_p.finalize(&schema_nodes, &schema_names),
                    reply_validator: reply_p.finalize(&schema_nodes, &schema_names),
                }
            })
            .collect();

        Ok(Self {
            channels,
            operations,
        })
    }

    fn select_most_specific(
        &self,
        channel: &str,
        pred: impl Fn(&CompiledOperation) -> bool,
    ) -> Option<(&CompiledOperation, &CompiledChannel)> {
        self.operations
            .iter()
            .filter(|op| pred(op) && channel_pattern_matches(&op.pattern, channel))
            .min_by_key(|op| crate::identity::pattern_specificity_key(&op.pattern))
            .map(|op| (op, &self.channels[op.channel_idx]))
    }

    /// Finds the most specific declared operation matching `(action, mode, channel)`.
    pub fn find_operation(
        &self,
        action: OperationAction,
        mode: OperationMode,
        channel: &str,
    ) -> Option<(&CompiledOperation, &CompiledChannel)> {
        self.select_most_specific(channel, |op| op.action == action && op.mode == mode)
    }

    /// Finds the authoritative operation and channel metadata for `channel`.
    pub fn find_authority(&self, channel: &str) -> Option<(&CompiledOperation, &CompiledChannel)> {
        self.select_most_specific(channel, CompiledOperation::is_authority)
    }

    /// Returns all channel patterns this module acts as an authority for.
    pub fn authority_patterns(&self) -> Vec<String> {
        let mut out = Vec::new();
        for op in &self.operations {
            if op.is_authority() && !out.contains(&op.pattern) {
                out.push(op.pattern.clone());
            }
        }
        out.sort();
        out
    }

    /// Returns non-optional upstream RPC/stream channel patterns that this module calls.
    pub fn required_upstream_calls(&self) -> Vec<&CompiledOperation> {
        self.operations
            .iter()
            .filter(|op| {
                !op.optional
                    && op.action == OperationAction::Send
                    && matches!(
                        op.mode,
                        OperationMode::Request | OperationMode::RequestStream
                    )
                    && self.find_authority(&op.pattern).is_none()
            })
            .collect()
    }

    /// Returns all non-authority channel operations that may require permission grants.
    pub fn external_access_operations(&self) -> Vec<(&CompiledOperation, &CompiledChannel)> {
        self.operations
            .iter()
            .filter(|op| !op.is_authority() && self.find_authority(&op.pattern).is_none())
            .map(|op| (op, &self.channels[op.channel_idx]))
            .collect()
    }

    /// Returns non-blocking authoring warnings for authority channels missing a
    /// `description` or external permission operations missing a `description` / `summary`.
    pub fn permission_description_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        for op in &self.operations {
            if op.is_authority() {
                let ch = &self.channels[op.channel_idx];
                if ch.description.trim().is_empty() {
                    warnings.push(format!(
                        "authority channel `{}` (operation `{}`) is missing `description` explaining what capability it provides",
                        op.pattern, op.name
                    ));
                }
            }
        }
        for (op, _) in self.external_access_operations() {
            if op.summary.trim().is_empty() {
                warnings.push(format!(
                    "permission `{}` (operation `{}`) is missing `description` explaining why this module needs it",
                    op.pattern, op.name
                ));
            }
        }
        warnings
    }
}

fn non_empty_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

enum PendingValidator {
    Any,
    Binary {
        max_bytes: Option<usize>,
    },
    Json {
        root: usize,
        max_bytes: Option<usize>,
    },
}

impl PendingValidator {
    fn finalize(
        self,
        nodes: &Arc<Vec<schema::SchemaNode>>,
        names: &Arc<BTreeMap<String, usize>>,
    ) -> PayloadValidator {
        match self {
            Self::Any => PayloadValidator::Any,
            Self::Binary { max_bytes } => PayloadValidator::Binary { max_bytes },
            Self::Json { root, max_bytes } => PayloadValidator::Json {
                root,
                nodes: Arc::clone(nodes),
                names: Arc::clone(names),
                max_bytes,
            },
        }
    }
}

fn resolve_message_validator(
    spec: &AsyncApiSpec,
    channel: &AsyncApiChannel,
    explicit_refs: &[RefObject],
    compiler: &mut SchemaCompiler<'_>,
    is_request: bool,
    has_reply_binding: bool,
    op_name: &str,
) -> Result<PendingValidator, String> {
    let target_ref = if explicit_refs.len() > 1 {
        return Err(format!(
            "operation `{op_name}` declares {} message refs; only a single schema ref is supported",
            explicit_refs.len()
        ));
    } else if let Some(first) = explicit_refs.first() {
        first.ref_path.clone()
    } else if is_request
        && !has_reply_binding
        && channel.messages.len() == 1
        && !channel.messages.contains_key("reply")
    {
        let only = channel.messages.values().next().expect("len == 1");
        let Some(r) = only.get("$ref").and_then(Value::as_str) else {
            return compile_message_object(only, compiler, op_name);
        };
        r.to_string()
    } else {
        return Ok(PendingValidator::Any);
    };

    let msg_obj = resolve_ref_value(spec, channel, &target_ref).ok_or_else(|| {
        format!("operation `{op_name}` references unknown message `{target_ref}`")
    })?;
    compile_message_object(msg_obj, compiler, op_name)
}

fn resolve_ref_value<'a>(
    spec: &'a AsyncApiSpec,
    channel: &'a AsyncApiChannel,
    ref_path: &str,
) -> Option<&'a Value> {
    if let Some(name) = ref_path.strip_prefix("#/components/messages/") {
        return spec.components.messages.get(name);
    }
    if let Some(rest) = ref_path.strip_prefix("#/channels/") {
        let (ch_key, msg_part) = rest.split_once("/messages/")?;
        return spec.channels.get(ch_key)?.messages.get(msg_part);
    }
    channel.messages.get(ref_path)
}

fn compile_message_object(
    msg_val: &Value,
    compiler: &mut SchemaCompiler<'_>,
    op_name: &str,
) -> Result<PendingValidator, String> {
    let Some(msg) = msg_val.as_object() else {
        return Err(format!(
            "operation `{op_name}` message definition must be a JSON object"
        ));
    };
    let content_type = msg
        .get("contentType")
        .and_then(Value::as_str)
        .unwrap_or("application/json");
    let max_bytes = msg
        .get("x-max-bytes")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok());
    if content_type == "application/octet-stream" {
        return Ok(PendingValidator::Binary { max_bytes });
    }
    let Some(payload) = msg.get("payload") else {
        return Ok(PendingValidator::Any);
    };
    let root = compiler.compile_payload(payload, op_name)?;
    Ok(PendingValidator::Json { root, max_bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reply_only_channel_never_compiles_reply_schema_as_request_validator() {
        let spec: AsyncApiSpec = serde_json::from_value(json!({
            "asyncapi": "3.0.0",
            "info": { "title": "t", "version": "0.1.0" },
            "channels": {
                "catalog": {
                    "address": "provider/catalog/read",
                    "messages": {
                        "reply": {
                            "payload": {
                                "type": "object",
                                "required": ["models"],
                                "properties": { "models": { "type": "array" } }
                            }
                        }
                    }
                }
            },
            "operations": {
                "readCatalog": {
                    "action": "receive",
                    "channel": { "$ref": "#/channels/catalog" },
                    "x-mode": "request",
                    "reply": {
                        "channel": { "$ref": "#/channels/catalog" },
                        "messages": [{ "$ref": "#/channels/catalog/messages/reply" }]
                    }
                }
            }
        }))
        .unwrap();
        let compiled = CompiledAsyncApi::compile(&spec).unwrap();
        let op = &compiled.operations[0];
        assert!(matches!(op.request_validator, PayloadValidator::Any));
        assert!(matches!(op.reply_validator, PayloadValidator::Json { .. }));
        assert!(op.reply_validator.validate_bytes(b"{}").is_err());
        assert!(
            op.reply_validator
                .validate_bytes(br#"{"models":[]}"#)
                .is_ok()
        );
    }

    #[test]
    fn operation_reason_falls_back_description_to_summary_to_non_authority_channel_and_warns() {
        let spec: AsyncApiSpec = serde_json::from_value(json!({
            "asyncapi": "3.0.0",
            "info": { "title": "t", "version": "0.1.0" },
            "channels": {
                "ownRpc": {
                    "address": "demo/rpc",
                    "x-default-permissions": "approve"
                },
                "fs": {
                    "address": "kernel/host/fs",
                    "description": "Channel fallback reason"
                },
                "exec": {
                    "address": "kernel/host/exec",
                    "description": "Channel fallback ignored"
                },
                "clip": {
                    "address": "kernel/clipboard/read",
                    "description": "Channel fallback also ignored"
                },
                "missing": {
                    "address": "peer/session/read"
                }
            },
            "operations": {
                "serveRpc": {
                    "action": "receive",
                    "channel": { "$ref": "#/channels/ownRpc" },
                    "x-mode": "request"
                },
                "useFs": {
                    "action": "send",
                    "channel": { "$ref": "#/channels/fs" },
                    "x-mode": "virtual"
                },
                "useExec": {
                    "action": "send",
                    "channel": { "$ref": "#/channels/exec" },
                    "x-mode": "virtual",
                    "summary": "Summary reason"
                },
                "useClip": {
                    "action": "send",
                    "channel": { "$ref": "#/channels/clip" },
                    "x-mode": "virtual",
                    "summary": "Summary ignored",
                    "description": "Explicit operation description"
                },
                "readPeer": {
                    "action": "send",
                    "channel": { "$ref": "#/channels/missing" },
                    "x-mode": "request"
                }
            }
        }))
        .unwrap();
        let compiled = CompiledAsyncApi::compile(&spec).unwrap();
        let reason_of = |name: &str| {
            compiled
                .operations
                .iter()
                .find(|op| op.name == name)
                .unwrap()
                .summary
                .as_str()
        };
        assert_eq!(reason_of("useFs"), "Channel fallback reason");
        assert_eq!(reason_of("useExec"), "Summary reason");
        assert_eq!(reason_of("useClip"), "Explicit operation description");
        assert_eq!(reason_of("readPeer"), "");

        let warnings = compiled.permission_description_warnings();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("demo/rpc")));
        assert!(warnings.iter().any(|w| w.contains("peer/session/read")));
    }
}
