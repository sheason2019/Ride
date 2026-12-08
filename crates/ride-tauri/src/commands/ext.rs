use std::collections::HashMap;

use ride_client::{
    MODULE_RPC_CHANNEL, ModuleAddress, ScopedHttpRequest, SyncedUiModule, authorize_module_call,
};
use serde::Serialize;
use serde_json::Value;
use tauri::State;
use tauri::ipc::{Channel, Response};
use tokio::sync::watch;

use crate::error::Failure;
use crate::events::encode_frame;
use crate::protocol::is_safe_segment;

use super::HostState;
use super::bundles::collect_ui_modules;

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

fn validate_module_address(bundle: &str, module: &str) -> Result<ModuleAddress, Failure> {
    if !is_safe_segment(bundle) || !is_safe_segment(module) {
        return Err(Failure::invalid("invalid bundle or module scope"));
    }
    Ok(ModuleAddress::new(bundle, module))
}

pub fn authorize_ui_call(
    ui_modules: &[SyncedUiModule],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    kind: &str,
) -> Result<(), Failure> {
    if caller.bundle == "host" || caller.bundle == "shell" {
        return Err(Failure {
            code: "forbidden".into(),
            message: format!(
                "reserved caller bundle `{}` cannot invoke scoped module IPC",
                caller.bundle
            ),
            status: Some(403),
            detail: None,
        });
    }
    authorize_module_call(caller, target, kind, ui_modules, &[]).map_err(Failure::from)
}

pub async fn dispatch_module_ext_http(
    client: &ride_client::Client,
    ui_modules: &[SyncedUiModule],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    request: ScopedHttpRequest,
) -> Result<ExtHttpReplyDto, Failure> {
    authorize_ui_call(ui_modules, caller, target, "ext_http")?;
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
    client: &ride_client::Client,
    ui_modules: &[SyncedUiModule],
    caller: &ModuleAddress,
    target: &ModuleAddress,
    channel: Option<&str>,
    request: Value,
) -> Result<Value, Failure> {
    authorize_ui_call(ui_modules, caller, target, "module_rpc")?;
    let target_channel = channel
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MODULE_RPC_CHANNEL);
    client
        .module_rpc(caller, target, target_channel, request)
        .await
        .map_err(Failure::from)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Tauri command signature maps flat IPC arguments"
)]
#[tauri::command]
pub async fn module_ext_http(
    state: State<'_, HostState>,
    caller_bundle: String,
    caller_module: String,
    target_bundle: String,
    target_module: String,
    method: String,
    path: String,
    query: HashMap<String, String>,
    body: Option<Value>,
) -> Result<ExtHttpReplyDto, Failure> {
    let client = state.client()?;
    let caller = validate_module_address(&caller_bundle, &caller_module)?;
    let target = validate_module_address(&target_bundle, &target_module)?;
    let ui_modules = collect_ui_modules(&client);
    let request = ScopedHttpRequest {
        method,
        path,
        query: query.into_iter().collect(),
        headers: Vec::new(),
        body: encode_body(body)?,
    };
    dispatch_module_ext_http(&client, &ui_modules, &caller, &target, request).await
}

#[tauri::command]
pub async fn module_rpc(
    state: State<'_, HostState>,
    caller_bundle: String,
    caller_module: String,
    target_bundle: String,
    target_module: String,
    channel: Option<String>,
    request: Value,
) -> Result<Value, Failure> {
    let client = state.client()?;
    let caller = validate_module_address(&caller_bundle, &caller_module)?;
    let target = validate_module_address(&target_bundle, &target_module)?;
    let ui_modules = collect_ui_modules(&client);
    dispatch_module_rpc(
        &client,
        &ui_modules,
        &caller,
        &target,
        channel.as_deref(),
        request,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "Tauri command signature maps flat IPC arguments"
)]
#[tauri::command]
pub async fn module_stream_subscribe(
    state: State<'_, HostState>,
    caller_bundle: String,
    caller_module: String,
    target_bundle: String,
    target_module: String,
    channel: String,
    filter: Option<Value>,
    on_event: Channel<Response>,
) -> Result<String, Failure> {
    let client = state.client()?;
    let caller = validate_module_address(&caller_bundle, &caller_module)?;
    let target = validate_module_address(&target_bundle, &target_module)?;
    let clean_channel = channel.trim();
    if clean_channel.is_empty() {
        return Err(Failure::invalid("stream channel cannot be empty"));
    }
    let ui_modules = collect_ui_modules(&client);
    authorize_ui_call(&ui_modules, &caller, &target, "module_stream")?;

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
    use super::*;
    use ride_kernel::wasm::{ModuleUiManifest, ModuleUiMode, ModuleUiTrust};

    fn ui_mod(bundle: &str, module: &str, capabilities: &[&str]) -> SyncedUiModule {
        SyncedUiModule {
            bundle: bundle.to_string(),
            version: "0.1.0".to_string(),
            module: module.to_string(),
            ui: ModuleUiManifest {
                trust: ModuleUiTrust::Sandboxed,
                mode: ModuleUiMode::Iframe,
                assets: "ui".to_string(),
                entry: "ui/index.html".to_string(),
                routes: Vec::new(),
                slots: Vec::new(),
                shared_context_topics: Vec::new(),
                capabilities: capabilities.iter().map(|s| (*s).to_string()).collect(),
                dev_url: None,
            },
            ui_sha256: None,
            cache_dir: None,
        }
    }

    #[test]
    fn scoped_ipc_capability_checks_enforce_self_and_cross_module_rules() {
        let modules = vec![
            ui_mod(
                "notes",
                "notes-ui",
                &["ext_http:self", "rpc:self", "module_stream:self"],
            ),
            ui_mod(
                "suite",
                "panel-ui",
                &[
                    "ext_http:notes/*",
                    "rpc:notes/api",
                    "module_stream:notes/api",
                ],
            ),
        ];
        let notes_ui = ModuleAddress::new("notes", "notes-ui");
        let suite_ui = ModuleAddress::new("suite", "panel-ui");
        let notes_api = ModuleAddress::new("notes", "api");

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
        assert!(authorize_ui_call(&modules, &suite_ui, &notes_api, "module_stream").is_ok());
        assert_eq!(
            authorize_ui_call(&modules, &suite_ui, &notes_ui, "module_rpc")
                .unwrap_err()
                .status,
            Some(403)
        );

        let spoofed = ModuleAddress::new("host", "host");
        assert_eq!(
            authorize_ui_call(&modules, &spoofed, &notes_ui, "ext_http")
                .unwrap_err()
                .status,
            Some(403)
        );
    }
}
