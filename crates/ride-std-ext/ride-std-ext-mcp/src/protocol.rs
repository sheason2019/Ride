//! MCP JSON-RPC 2.0 frame shaping, tool catalog mapping, and `tools/call`
//! result conversion onto `ride:std-provider/types`.

use crate::ride::std_provider::types::{
    Base64Image, ContentBlock, ImageSource, ToolDisplayMeta, ToolDisplayStyle, ToolSpec,
};
use serde_json::{Map, Value, json};
use std::collections::{HashSet, VecDeque};

pub(crate) const PROTOCOL_VERSION: &str = "2025-11-25";
const MAX_TOOL_NAME_LEN: usize = 64;
const MAX_LINE: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InitOutcome {
    pub(crate) protocol_version: String,
    pub(crate) has_tools: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum IncomingFrame {
    Response {
        id: u64,
        result: Result<Value, String>,
    },
    ServerRequest {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RegisteredTool {
    pub(crate) spec: ToolSpec,
    pub(crate) raw_name: String,
}

pub(crate) fn initialize_request(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {
                "experimental": {
                    "ride/inbox": {}
                }
            },
            "clientInfo": {
                "name": "Ride",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    })
}

pub(crate) fn initialized_notification() -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    })
}

pub(crate) fn jsonrpc_request(id: u64, method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
}

pub(crate) fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

pub(crate) fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

pub(crate) fn parse_initialize_result(result: &Value) -> Result<InitOutcome, String> {
    let obj = result
        .as_object()
        .ok_or_else(|| "initialize result must be a JSON object".to_string())?;
    let protocol_version = obj
        .get("protocolVersion")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(PROTOCOL_VERSION)
        .to_string();
    let has_tools = obj
        .get("capabilities")
        .and_then(Value::as_object)
        .and_then(|caps| caps.get("tools"))
        .is_some_and(|tools| !tools.is_null());
    Ok(InitOutcome {
        protocol_version,
        has_tools,
    })
}

fn format_rpc_error(err: &Value) -> String {
    let code = err.get("code").and_then(Value::as_i64);
    let message = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown JSON-RPC error");
    match code {
        Some(c) => format!("JSON-RPC error {c}: {message}"),
        None => message.to_string(),
    }
}

fn classify_single(value: Value) -> Option<IncomingFrame> {
    let Value::Object(mut obj) = value else {
        return None;
    };
    let method = obj
        .remove("method")
        .and_then(|v| v.as_str().map(str::to_string));
    let id = obj.remove("id").filter(|v| !v.is_null());
    match (method, id) {
        (Some(method), Some(req_id)) => Some(IncomingFrame::ServerRequest {
            id: req_id,
            method,
            params: obj.remove("params").unwrap_or(Value::Null),
        }),
        (Some(method), None) => Some(IncomingFrame::Notification {
            method,
            params: obj.remove("params").unwrap_or(Value::Null),
        }),
        (None, Some(resp_id)) => {
            let numeric_id = resp_id.as_u64()?;
            let result = if let Some(err) = obj.remove("error").filter(|v| !v.is_null()) {
                Err(format_rpc_error(&err))
            } else {
                Ok(obj.remove("result").unwrap_or(Value::Null))
            };
            Some(IncomingFrame::Response {
                id: numeric_id,
                result,
            })
        }
        (None, None) => None,
    }
}

pub(crate) fn classify_jsonrpc(value: Value) -> Vec<IncomingFrame> {
    match value {
        Value::Array(items) => items.into_iter().filter_map(classify_single).collect(),
        other => classify_single(other).into_iter().collect(),
    }
}

fn fnv1a_32(input: &str) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for byte in input.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn sanitize_ident(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "tool".into()
    } else {
        cleaned
    }
}

fn clip_with_hash(name: &str, salt: &str) -> String {
    if name.len() <= MAX_TOOL_NAME_LEN {
        return name.to_string();
    }
    let suffix = format!("{:08x}", fnv1a_32(salt));
    let prefix_len = MAX_TOOL_NAME_LEN - suffix.len() - 1;
    format!("{}_{}", &name[..prefix_len], suffix)
}

pub(crate) fn advertised_tool_name(
    server: &str,
    raw_tool: &str,
    used: &mut HashSet<String>,
) -> String {
    let base = format!(
        "mcp_{}_{}",
        sanitize_ident(server),
        sanitize_ident(raw_tool)
    );
    let salt = format!("{server}/{raw_tool}");
    let mut candidate = clip_with_hash(&base, &salt);
    let mut counter = 0u32;
    while used.contains(&candidate) {
        counter = counter.saturating_add(1);
        let tagged = format!("{salt}#{counter}");
        candidate = clip_with_hash(&format!("{base}_{counter}"), &tagged);
    }
    used.insert(candidate.clone());
    candidate
}

pub(crate) fn parse_tools_page(
    server: &str,
    result: &Value,
    used: &mut HashSet<String>,
) -> Result<(Vec<RegisteredTool>, Option<String>), String> {
    let obj = result
        .as_object()
        .ok_or_else(|| "tools/list result must be a JSON object".to_string())?;
    let list = obj
        .get("tools")
        .and_then(Value::as_array)
        .ok_or_else(|| "tools/list result missing `tools` array".to_string())?;
    let mut tools = Vec::with_capacity(list.len());
    for entry in list {
        let Some(raw_name) = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let mut schema = entry
            .get("inputSchema")
            .or_else(|| entry.get("input_schema"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        schema
            .entry("type".to_string())
            .or_insert_with(|| json!("object"));
        let name = advertised_tool_name(server, raw_name, used);
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(
                || format!("{raw_name} (MCP server `{server}`)"),
                |desc| format!("[MCP {server}] {desc}"),
            );
        tools.push(RegisteredTool {
            raw_name: raw_name.to_string(),
            spec: ToolSpec {
                name,
                description,
                input_schema_json: serde_json::to_string(&Value::Object(schema))
                    .unwrap_or_else(|_| r#"{"type":"object"}"#.into()),
                display: Some(ToolDisplayMeta {
                    icon: Some("plug".into()),
                    label: Some(format!("{server} · {raw_name}")),
                    label_i18n: None,
                    running_label: Some(format!("Calling {server} · {raw_name}")),
                    running_label_i18n: None,
                    style: ToolDisplayStyle::Code,
                    tail_preview: false,
                    summary_key: None,
                    location_key: None,
                }),
            },
        });
    }
    let next_cursor = obj
        .get("nextCursor")
        .or_else(|| obj.get("next_cursor"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok((tools, next_cursor))
}

pub(crate) fn parse_tool_arguments(raw: &str) -> Result<Map<String, Value>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(trimmed)
        .map_err(|err| format!("invalid arguments: {err}"))?
    {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Map::new()),
        other => Err(format!("MCP tool expects a JSON object, got {other}")),
    }
}

pub(crate) fn convert_call_tool_result(result: &Value) -> (Vec<ContentBlock>, bool) {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut blocks = Vec::new();
    if let Some(items) = result.get("content").and_then(Value::as_array) {
        for item in items {
            if let Some(block) = convert_content_item(item) {
                blocks.push(block);
            }
        }
    }
    if blocks.is_empty() {
        if let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null()) {
            blocks.push(ContentBlock::Text(
                serde_json::to_string_pretty(structured).unwrap_or_else(|_| structured.to_string()),
            ));
        } else if !result.is_null() && result.get("content").is_none() {
            blocks.push(ContentBlock::Text(result.to_string()));
        }
    }
    (blocks, is_error)
}

fn convert_content_item(item: &Value) -> Option<ContentBlock> {
    match item.get("type").and_then(Value::as_str)? {
        "text" => Some(ContentBlock::Text(
            item.get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        )),
        "image" => {
            if let Some(url) = item
                .get("url")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return Some(ContentBlock::Image(ImageSource::Url(url.to_string())));
            }
            let data = item.get("data").and_then(Value::as_str)?;
            if data.is_empty() {
                return None;
            }
            let media_type = item
                .get("mimeType")
                .or_else(|| item.get("media_type"))
                .or_else(|| item.get("mime_type"))
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            Some(ContentBlock::Image(ImageSource::Base64(Base64Image {
                media_type: media_type.to_string(),
                data: data.to_string(),
            })))
        }
        "resource" => {
            let res = item.get("resource")?;
            if let Some(text) = res.get("text").and_then(Value::as_str) {
                Some(ContentBlock::Text(text.to_string()))
            } else {
                res.get("uri")
                    .and_then(Value::as_str)
                    .map(|uri| ContentBlock::Text(format!("[resource: {uri}]")))
            }
        }
        "resource_link" => {
            let uri = item.get("uri").and_then(Value::as_str)?;
            let label = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(uri);
            Some(ContentBlock::Text(format!("[{label}]({uri})")))
        }
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct LineBuffer {
    pending: String,
    ready: VecDeque<String>,
}

impl LineBuffer {
    pub(crate) fn push(&mut self, chunk: &str) {
        self.pending.push_str(chunk);
        let mut start = 0;
        while let Some(pos) = self.pending[start..].find('\n') {
            let line = self.pending[start..start + pos].trim_end_matches('\r');
            if !line.trim().is_empty() {
                self.ready.push_back(line.to_string());
            }
            start += pos + 1;
        }
        if start > 0 {
            self.pending.drain(..start);
        }
        if self.pending.len() > MAX_LINE {
            self.pending.clear();
        }
    }

    pub(crate) fn next(&mut self) -> Option<String> {
        self.ready.pop_front()
    }

    pub(crate) fn finish(&mut self) -> Option<String> {
        let trimmed = self.pending.trim_end_matches('\r');
        let last = (!trimmed.trim().is_empty()).then(|| trimmed.to_string());
        self.pending.clear();
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertised_tool_name_clips_to_64_and_resolves_collisions() {
        let mut used = HashSet::new();
        let long_tool =
            "a_very_long_tool_name_that_definitely_exceeds_the_sixty_four_character_limit";
        let first = advertised_tool_name("my.server", long_tool, &mut used);
        let second = advertised_tool_name("my/server", long_tool, &mut used);
        assert!(first.len() <= MAX_TOOL_NAME_LEN);
        assert!(second.len() <= MAX_TOOL_NAME_LEN);
        assert_ne!(first, second);
        assert!(first.starts_with("mcp_my_server_"));
    }

    #[test]
    fn classify_jsonrpc_handles_responses_requests_notifications_and_batches() {
        let batch = json!([
            { "jsonrpc": "2.0", "id": 7, "result": { "ok": true } },
            { "jsonrpc": "2.0", "id": 8, "error": { "code": -32602, "message": "bad params" } },
            { "jsonrpc": "2.0", "id": "srv-1", "method": "ping" },
            { "jsonrpc": "2.0", "method": "notifications/tools/list_changed" },
        ]);
        let frames = classify_jsonrpc(batch);
        assert_eq!(frames.len(), 4);
        assert!(
            matches!(&frames[0], IncomingFrame::Response { id: 7, result: Ok(v) } if v["ok"] == true)
        );
        assert!(
            matches!(&frames[1], IncomingFrame::Response { id: 8, result: Err(e) } if e.contains("-32602"))
        );
        assert!(
            matches!(&frames[2], IncomingFrame::ServerRequest { id, method, .. } if id == "srv-1" && method == "ping")
        );
        assert!(
            matches!(&frames[3], IncomingFrame::Notification { method, .. } if method == "notifications/tools/list_changed")
        );
    }

    #[test]
    fn parse_initialize_distinguishes_tool_server_from_inbox_only_bridge() {
        let pure_inbox = parse_initialize_result(&json!({})).expect("pure inbox init");
        assert!(!pure_inbox.has_tools);
        assert_eq!(pure_inbox.protocol_version, PROTOCOL_VERSION);

        let hybrid = parse_initialize_result(&json!({
            "protocolVersion": "2025-11-25",
            "capabilities": { "tools": { "listChanged": true } }
        }))
        .expect("hybrid init");
        assert!(hybrid.has_tools);
        assert_eq!(hybrid.protocol_version, "2025-11-25");
    }

    #[test]
    fn parse_tools_page_and_convert_result_handle_schema_and_media() {
        let mut used = HashSet::new();
        let (tools, cursor) = parse_tools_page(
            "docs",
            &json!({
                "tools": [
                    { "name": "search", "description": "Find docs", "inputSchema": { "properties": {} } }
                ],
                "nextCursor": "p2"
            }),
            &mut used,
        )
        .expect("tools page");
        assert_eq!(cursor.as_deref(), Some("p2"));
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].spec.name, "mcp_docs_search");
        assert_eq!(tools[0].raw_name, "search");
        let schema: Value = serde_json::from_str(&tools[0].spec.input_schema_json).unwrap();
        assert_eq!(schema["type"], "object");

        let (blocks, is_error) = convert_call_tool_result(&json!({
            "isError": true,
            "content": [
                { "type": "text", "text": "boom" },
                { "type": "image", "mimeType": "image/jpeg", "data": "AQID" }
            ]
        }));
        assert!(is_error);
        assert_eq!(blocks.len(), 2);
        assert!(matches!(&blocks[0], ContentBlock::Text(t) if t == "boom"));
        assert!(matches!(
            &blocks[1],
            ContentBlock::Image(ImageSource::Base64(b))
                if b.media_type == "image/jpeg" && b.data == "AQID"
        ));
    }

    #[test]
    fn parse_tool_arguments_rejects_non_object_json() {
        assert_eq!(parse_tool_arguments("").unwrap().len(), 0);
        assert_eq!(parse_tool_arguments("null").unwrap().len(), 0);
        assert_eq!(
            parse_tool_arguments(r#"{"q":"hi"}"#).unwrap().get("q"),
            Some(&json!("hi"))
        );
        assert!(parse_tool_arguments("[1,2]").is_err());
    }

    #[test]
    fn line_buffer_handles_chunk_boundaries_and_crlf() {
        let mut buf = LineBuffer::default();
        buf.push("{\"a\":1");
        assert!(buf.next().is_none());
        buf.push("}\r\n\n{\"b\":2}\n");
        assert_eq!(buf.next().as_deref(), Some("{\"a\":1}"));
        assert_eq!(buf.next().as_deref(), Some("{\"b\":2}"));
        assert!(buf.next().is_none());
        buf.push("tail");
        assert_eq!(buf.finish().as_deref(), Some("tail"));
    }
}
