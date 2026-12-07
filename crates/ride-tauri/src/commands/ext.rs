use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;
use tauri::State;

use crate::error::Failure;

use super::HostState;

#[derive(Debug, Clone, Serialize)]
pub struct ExtHttpReplyDto {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Value,
}

#[tauri::command]
pub async fn ext_http(
    state: State<'_, HostState>,
    module: String,
    method: String,
    path: String,
    query: HashMap<String, String>,
    body: Option<Value>,
) -> Result<ExtHttpReplyDto, Failure> {
    let client = state.client()?;
    let body_bytes = match body {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(text)) => text.into_bytes(),
        Some(other) => serde_json::to_vec(&other)?,
    };
    let query_pairs: Vec<(String, String)> = query.into_iter().collect();
    let reply = client
        .ext_http(&module, &method, &path, query_pairs, body_bytes)
        .await?;

    let mut headers = HashMap::new();
    if !reply.content_type.is_empty() {
        headers.insert("content-type".to_string(), reply.content_type.clone());
    }
    let parsed_body = if reply.body.is_empty() {
        Value::Null
    } else if let Ok(json_val) = serde_json::from_slice::<Value>(&reply.body) {
        json_val
    } else {
        Value::String(String::from_utf8_lossy(&reply.body).into_owned())
    };

    Ok(ExtHttpReplyDto {
        status: reply.status,
        headers,
        body: parsed_body,
    })
}
