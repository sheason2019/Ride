use std::collections::HashMap;

use ride_kernel::bundle::{CanonicalId, parse_interface_target};
use ride_kernel::{
    KernelRuntime, MODULE_RPC_CHANNEL, ModuleAddress, ScopedHttpRequest, SyncedModule,
    authorize_module_call,
};
use serde::Serialize;
use serde_json::Value;
use tauri::State;
use tauri::ipc::{Channel, Response};
use tokio::sync::watch;

use crate::error::Failure;
use crate::events::encode_frame;

use super::HostState;

#[derive(Debug, Clone, Serialize)]
pub struct ExtHttpReplyDto {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Value,
}

fn encode_body(body: Option<Value>) -> Result<Vec<u8>, Failure> {
    match body {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(text)) => Ok(text.into_bytes()),
        Some(other) => serde_json::to_vec(&other).map_err(Failure::from),
    }
}

fn decode_body(raw: &[u8]) -> Value {
    if raw.is_empty() {
        Value::Null
    } else if let Ok(json_val) = serde_json::from_slice::<Value>(raw) {
        json_val
    } else {
        Value::String(String::from_utf8_lossy(raw).into_owned())
    }
}

fn validate_caller_address(raw: &str) -> Result<ModuleAddress, Failure> {
    let trimmed = raw.trim();
    if trimmed == "host"
        || trimmed == "shell"
        || trimmed.starts_with("host/")
        || trimmed.starts_with("shell/")
    {
        return Ok(ModuleAddress::new(trimmed));
    }
    let cid = CanonicalId::parse(trimmed).map_err(Failure::invalid)?;
    Ok(ModuleAddress::new(cid.as_str()))
}

fn validate_target_address(raw: &str) -> Result<ModuleAddress, Failure> {
    let trimmed = raw.trim();
    if parse_interface_target(trimmed).is_some() {
        return Ok(ModuleAddress::new(trimmed));
    }
    let cid = CanonicalId::parse(trimmed).map_err(Failure::invalid)?;
    Ok(ModuleAddress::new(cid.as_str()))
}

pub fn authorize_ui_call(
    modules: &[SyncedModule],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    kind: &str,
) -> Result<(), Failure> {
    let c = caller.as_str();
    if caller.is_host() || c == "shell" || c.starts_with("shell/") {
        return Err(Failure {
            code: "forbidden".into(),
            message: format!("reserved caller `{c}` cannot invoke scoped module IPC"),
            status: Some(403),
            detail: None,
        });
    }
    authorize_module_call(caller, target, kind, modules).map_err(Failure::from)
}

pub async fn dispatch_module_ext_http(
    client: &KernelRuntime,
    modules: &[SyncedModule],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    request: ScopedHttpRequest,
) -> Result<ExtHttpReplyDto, Failure> {
    authorize_ui_call(modules, caller, target, "ext_http")?;
    let reply = client.ext_http(caller, target, request).await?;
    let mut headers: HashMap<String, String> = reply.headers.into_iter().collect();
    if !reply.content_type.is_empty() {
        headers
            .entry("content-type".to_string())
            .or_insert(reply.content_type);
    }
    Ok(ExtHttpReplyDto {
        status: reply.status,
        headers,
        body: decode_body(&reply.body),
    })
}

pub async fn dispatch_module_rpc(
    client: &KernelRuntime,
    modules: &[SyncedModule],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    channel: Option<&str>,
    request: Value,
) -> Result<Value, Failure> {
    authorize_ui_call(modules, caller, target, "module_rpc")?;
    let target_channel = channel
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MODULE_RPC_CHANNEL);
    client
        .module_rpc(caller, target, target_channel, request)
        .await
        .map_err(Failure::from)
}

#[tauri::command]
pub async fn module_ext_http(
    state: State<'_, HostState>,
    caller: String,
    target: String,
    method: String,
    path: String,
    query: HashMap<String, String>,
    body: Option<Value>,
) -> Result<ExtHttpReplyDto, Failure> {
    let client = state.client()?;
    let caller = validate_caller_address(&caller)?;
    let target = validate_target_address(&target)?;
    let modules = client.current_modules();
    let request = ScopedHttpRequest {
        method,
        path,
        query: query.into_iter().collect(),
        headers: Vec::new(),
        body: encode_body(body)?,
    };
    dispatch_module_ext_http(&client, &modules, &caller, &target, request).await
}

#[tauri::command]
pub async fn module_rpc(
    state: State<'_, HostState>,
    caller: String,
    target: String,
    channel: Option<String>,
    request: Value,
) -> Result<Value, Failure> {
    let client = state.client()?;
    let caller = validate_caller_address(&caller)?;
    let target = validate_target_address(&target)?;
    let modules = client.current_modules();
    dispatch_module_rpc(
        &client,
        &modules,
        &caller,
        &target,
        channel.as_deref(),
        request,
    )
    .await
}

#[tauri::command]
pub async fn module_stream_subscribe(
    state: State<'_, HostState>,
    caller: String,
    target: String,
    channel: String,
    filter: Option<Value>,
    on_event: Channel<Response>,
) -> Result<String, Failure> {
    let client = state.client()?;
    let caller = validate_caller_address(&caller)?;
    let target = validate_target_address(&target)?;
    let clean_channel = channel.trim();
    if clean_channel.is_empty() {
        return Err(Failure::invalid("stream channel cannot be empty"));
    }
    let modules = client.current_modules();
    authorize_ui_call(&modules, &caller, &target, "module_stream")?;

    let mut sub = client
        .subscribe_module_stream(&caller, &target, clean_channel, filter)
        .await?;
    let stream_id = sub.subscription_id().to_string();
    let (stop_tx, mut stop_rx) = watch::channel(false);
    state.insert_module_stream(stream_id.clone(), stop_tx);

    tauri::async_runtime::spawn(async move {
        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                maybe_ev = sub.recv() => {
                    let Some(ev) = maybe_ev else {
                        break;
                    };
                    let frame = serde_json::to_value(&ev).unwrap_or(Value::Null);
                    if on_event.send(Response::new(encode_frame(&frame))).is_err() {
                        break;
                    }
                }
            }
        }
        sub.unsubscribe().await;
    });

    Ok(stream_id)
}

#[tauri::command]
pub async fn module_stream_unsubscribe(
    state: State<'_, HostState>,
    stream_id: String,
) -> Result<bool, Failure> {
    Ok(state.stop_module_stream(&stream_id))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn test_mod(id: &str, provides: &[&str], capabilities: &[&str]) -> SyncedModule {
        SyncedModule {
            id: id.to_string(),
            storage_key: ride_kernel::storage_key(id),
            version: "0.2.0".to_string(),
            provides: provides.iter().map(|s| (*s).to_string()).collect(),
            wasm_sha256: "0".repeat(64),
            assets_sha256: None,
            assets_dir: None,
            capabilities: capabilities.iter().map(|s| (*s).to_string()).collect(),
            sandbox_dir: PathBuf::new(),
        }
    }

    #[test]
    fn scoped_ipc_capability_checks_enforce_self_and_cross_module_rules() {
        let modules = vec![
            test_mod(
                "local/notes-ui",
                &[],
                &["ext_http:self", "rpc:self", "module_stream:self"],
            ),
            test_mod(
                "local/panel-ui",
                &[],
                &[
                    "ext_http:local/notes-api",
                    "rpc:local/notes-api",
                    "module_stream:interface:ghcr.io/ride/api/notes",
                ],
            ),
            test_mod("local/notes-api", &["ghcr.io/ride/api/notes@0.1.0"], &[]),
        ];
        let notes_ui = ModuleAddress::new("local/notes-ui");
        let suite_ui = ModuleAddress::new("local/panel-ui");
        let notes_api = ModuleAddress::new("local/notes-api");
        let notes_iface = ModuleAddress::new("interface:ghcr.io/ride/api/notes");

        assert!(authorize_ui_call(&modules, &notes_ui, &notes_ui, "ext_http").is_ok());
        assert!(authorize_ui_call(&modules, &notes_ui, &notes_ui, "module_rpc").is_ok());
        assert!(authorize_ui_call(&modules, &notes_ui, &notes_ui, "module_stream").is_ok());

        let denied = authorize_ui_call(&modules, &notes_ui, &notes_api, "ext_http").unwrap_err();
        assert_eq!(denied.status, Some(403));

        let denied_rpc =
            authorize_ui_call(&modules, &notes_ui, &suite_ui, "module_rpc").unwrap_err();
        assert_eq!(denied_rpc.status, Some(403));

        let denied_stream =
            authorize_ui_call(&modules, &notes_ui, &notes_api, "module_stream").unwrap_err();
        assert_eq!(denied_stream.status, Some(403));

        assert!(authorize_ui_call(&modules, &suite_ui, &notes_api, "ext_http").is_ok());
        assert!(authorize_ui_call(&modules, &suite_ui, &notes_api, "module_rpc").is_ok());
        assert!(authorize_ui_call(&modules, &suite_ui, &notes_iface, "module_stream").is_ok());
        assert_eq!(
            authorize_ui_call(&modules, &suite_ui, &notes_ui, "module_rpc")
                .unwrap_err()
                .status,
            Some(403)
        );

        let spoofed = ModuleAddress::host();
        assert_eq!(
            authorize_ui_call(&modules, &spoofed, &notes_ui, "ext_http")
                .unwrap_err()
                .status,
            Some(403)
        );
    }
}
