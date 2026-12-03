//! The standard extension host: the channels optional bundles use to extend
//! the core without owning any of its state. The instruction hook is emitted
//! by the instructions module, which owns the prompt, rather than from here.
//!
//! The hooks (`EXT_*`) are *emitted* by the core and every subscribed bundle
//! contributes to a frame; with no subscriber the host completes the emit as a
//! no-op and the caller's value stands. The controlled APIs (`CORE_*`) are
//! *answered* here: a zero-permission bundle asks the core to read an agent's
//! extensions, patch its own config namespace, or perform one of a fixed list
//! of agent operations, never touching the document or the filesystem itself.

mod agent_ops;

pub use agent_ops::agent_ops;

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_workspace::ext::{
    CompactionFactsFrame, ConfigValidateFrame, ExtConfigRequest, ExtConfigResponse, ExtHttpRequest,
    ExtHttpResponse, ExtStateRequest, ExtStateResponse, ToolCatalogFrame,
};
/// Ask the optional hooks on `channel` to contribute to `payload`. An
/// extension point nobody subscribed to is not an error: the host sees the
/// `optional` mark and completes the emit without a response, so the caller's
/// own value stands. When listeners answer, their accumulated value comes back
/// from `response`.
pub(crate) async fn emit_optional<T>(channel: &str, payload: &T) -> Result<T, String>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Clone,
{
    let frame = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let ctx = Context::new();
    ctx.set_value("frame", &frame);
    ctx.set_value("optional", b"1".as_slice());
    crate::ride::kernel::ride_network_host::emit(channel.to_string(), &ctx).await?;
    match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|e| e.to_string()),
        None => Ok(payload.clone()),
    }
}

/// The catalog after every extension has added its tools. The turn's context
/// travels with the specs so a bundle can decide which of its tools belong to
/// a subagent, a seeing model, or a machine-bound turn.
pub async fn extend_catalog(frame: &ToolCatalogFrame) -> ToolCatalogFrame {
    emit_optional::<ToolCatalogFrame>("ride-std::ext::tool-catalog", frame)
        .await
        .unwrap_or_else(|_| frame.clone())
}

/// Extra facts a compaction should carry forward, from every extension that
/// keeps state outside the conversation's history.
pub async fn compaction_facts(frame: &CompactionFactsFrame) -> Vec<String> {
    emit_optional::<CompactionFactsFrame>("ride-std::ext::compaction-facts", frame)
        .await
        .map(|frame| frame.facts)
        .unwrap_or_default()
}

/// Let config-owning extensions check a patch before it is saved.
pub async fn config_issues(frame: &ConfigValidateFrame) -> Vec<String> {
    emit_optional::<ConfigValidateFrame>("ride-std::ext::config-validate", frame)
        .await
        .map(|frame| frame.issues)
        .unwrap_or_default()
}

/// `CORE_EXT_STATE`: read/write one namespace in an agent's Loro document.
/// Opens the agent lazily so an idle agent is just as reachable as a running
/// one, and flushes the document after a write.
pub async fn ext_state(request: Vec<u8>) -> Result<Vec<u8>, String> {
    let request: ExtStateRequest = serde_json::from_slice(&request).map_err(|e| e.to_string())?;
    let workspace = crate::server::workspace().map_err(|err| err.message)?;
    let agent_id = match &request {
        ExtStateRequest::Get(key) | ExtStateRequest::Delete(key) => key.agent_id.clone(),
        ExtStateRequest::Set(write) => write.agent_id.clone(),
    };
    let response = match request {
        ExtStateRequest::Get(key) => {
            let value_json = crate::agent_api::ext_get(&workspace, &agent_id, &key.namespace)
                .await
                .map_err(|err| err.to_string())?;
            ExtStateResponse { value_json }
        }
        ExtStateRequest::Set(write) => {
            crate::agent_api::ext_set(&workspace, &agent_id, &write.namespace, &write.value_json)
                .await
                .map_err(|err| err.to_string())?;
            ExtStateResponse { value_json: None }
        }
        ExtStateRequest::Delete(key) => {
            crate::agent_api::ext_delete(&workspace, &agent_id, &key.namespace)
                .await
                .map_err(|err| err.to_string())?;
            ExtStateResponse { value_json: None }
        }
    };
    serde_json::to_vec(&response).map_err(|e| e.to_string())
}

/// `CORE_EXT_CONFIG`: read/patch one namespace of `config.extensions`, then
/// validate, persist and reload so disk and the in-memory settings agree.
pub async fn ext_config(request: Vec<u8>) -> Result<Vec<u8>, String> {
    let request: ExtConfigRequest = serde_json::from_slice(&request).map_err(|e| e.to_string())?;
    let workspace = crate::server::workspace().map_err(|err| err.message)?;
    let mut config = crate::platform::config::load_config()
        .await
        .map_err(|err| err.to_string())?;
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
            crate::server::agents::validate_config(&config)
                .await
                .map_err(|err| err.to_string())?;
            crate::platform::config::save_config(&config)
                .await
                .map_err(|err| err.to_string())?;
            workspace
                .reload(config)
                .await
                .map_err(|err| err.to_string())?;
            ExtConfigResponse { value_json: None }
        }
    };
    serde_json::to_vec(&response).map_err(|e| e.to_string())
}

/// `EXT_HTTP`: a bundle serves `/api/ext/<module>/<path>` by emitting this
/// frame. A bundle that does not claim the route leaves `handled` false so
/// the next one in the chain gets a turn; with none, the route 404s.
pub async fn ext_http(request: &ExtHttpRequest) -> ExtHttpResponse {
    let not_handled = ExtHttpResponse {
        status: 404,
        handled: false,
        content_type: String::new(),
        body: b"no extension serves this route".to_vec(),
    };
    let frame = match serde_json::to_vec(request) {
        Ok(frame) => frame,
        Err(_) => return not_handled,
    };
    let ctx = Context::new();
    ctx.set_value("frame", &frame);
    ctx.set_value("optional", b"1".as_slice());
    if crate::ride::kernel::ride_network_host::emit("ride-std::ext::http".to_string(), &ctx)
        .await
        .is_err()
    {
        return not_handled;
    }
    match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice::<ExtHttpResponse>(&raw)
            .ok()
            .filter(|response| response.handled)
            .unwrap_or(not_handled),
        None => not_handled,
    }
}
