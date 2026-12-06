//! The extension host: channels optional bundles subscribe to (`config-validate`,
//! `http`) and the controlled config API (`ride-std::core::ext-config`).

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_provider::types::ContentBlock;
use crate::ride::std_workspace::ext::{
    ConfigValidateRequest, ConfigValidateResponse, ExtConfigRequest, ExtConfigResponse,
    ExtHttpRequest, ExtHttpResponse, PromptIngestRequest, PromptIngestResponse,
};
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) async fn emit_optional<Req, Resp>(
    channel: &str,
    request: &Req,
) -> Result<Option<Resp>, String>
where
    Req: serde::Serialize,
    Resp: serde::de::DeserializeOwned,
{
    let request = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    let ctx = Context::new();
    ctx.set_value("request", &request);
    ctx.set_value("optional", b"1".as_slice());
    crate::ride::kernel::ride_network_host::emit(channel.to_string(), &ctx).await?;
    match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|e| e.to_string()),
        None => Ok(None),
    }
}

/// Offer an incoming prompt to kernel-side extensions (`ride-std-time`, etc.)
/// before it is queued/persisted so `info` annotations are frozen at write time.
pub async fn prompt_ingest(
    agent_id: &str,
    content: Vec<ContentBlock>,
    notification: bool,
) -> Vec<ContentBlock> {
    let request = PromptIngestRequest {
        agent_id: agent_id.to_string(),
        content: content.clone(),
        notification,
    };
    emit_optional::<PromptIngestRequest, PromptIngestResponse>(
        "ride-std::ext::prompt-ingest",
        &request,
    )
    .await
    .ok()
    .flatten()
    .map_or(content, |response| response.content)
}

/// Let config-owning extensions validate `config.extensions` before saving.
pub async fn config_issues(request: &ConfigValidateRequest) -> Vec<String> {
    emit_optional::<ConfigValidateRequest, ConfigValidateResponse>(
        "ride-std::ext::config-validate",
        request,
    )
    .await
    .ok()
    .flatten()
    .map(|response| response.issues)
    .unwrap_or_default()
}

/// `ride-std::core::ext-config`: read or patch one namespace of
/// `config.extensions`, then validate, persist, and reload.
pub async fn ext_config(request: Vec<u8>) -> Result<Vec<u8>, String> {
    let request: ExtConfigRequest = serde_json::from_slice(&request).map_err(|e| e.to_string())?;
    let ride = crate::server::workspace().map_err(|err| err.message)?;
    let mut config = crate::config::load_config()?;
    let response = match &request {
        ExtConfigRequest::Get(namespace) => ExtConfigResponse {
            value_json: config.extensions.get(namespace).map(|v| v.to_string()),
        },
        ExtConfigRequest::Patch(patch) => {
            let value: serde_json::Value =
                serde_json::from_str(&patch.value_json).map_err(|e| e.to_string())?;
            if value.is_null() {
                config.extensions.remove(&patch.namespace);
            } else {
                config.extensions.insert(patch.namespace.clone(), value);
            }
            crate::server::apply_config(&ride, config)
                .await
                .map_err(|err| err.message)?;
            ExtConfigResponse { value_json: None }
        }
    };
    serde_json::to_vec(&response).map_err(|e| e.to_string())
}

/// Notify config-owning extensions that workspace config reloaded.
pub async fn config_reloaded(extensions: &BTreeMap<String, Value>) {
    let request = ConfigValidateRequest {
        extensions_json: serde_json::to_string(extensions).unwrap_or_default(),
    };
    let _ = emit_optional::<ConfigValidateRequest, serde_json::Value>(
        "ride-std::ext::config-reloaded",
        &request,
    )
    .await;
}

/// Forward an extension HTTP request over `ride-std::ext::http`; returns 404
/// when no mounted extension claims it.
pub async fn ext_http(request: &ExtHttpRequest) -> ExtHttpResponse {
    emit_optional::<ExtHttpRequest, ExtHttpResponse>("ride-std::ext::http", request)
        .await
        .ok()
        .flatten()
        .unwrap_or(ExtHttpResponse {
            status: 404,
            content_type: String::new(),
            body: b"no extension serves this route".to_vec(),
        })
}
