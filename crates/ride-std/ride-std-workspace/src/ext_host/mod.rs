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

use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_workspace::ext::{
    ConfigValidateRequest, ConfigValidateResponse, ExtConfigRequest, ExtConfigResponse,
    ExtHttpRequest, ExtHttpResponse,
};
/// Ask the optional hooks on `channel` to answer `request`. An extension point
/// nobody subscribed to is not an error: the host sees the `optional` mark and
/// completes the emit without a response. When listeners answer, the response
/// they accumulated comes back from `response`; with nobody listening there is
/// none, which is what `None` means.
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

/// Let config-owning extensions check a patch before it is saved.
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

/// `CORE_EXT_CONFIG`: read/patch one namespace of `config.extensions`, then
/// validate, persist and reload so disk and the in-memory settings agree.
pub async fn ext_config(request: Vec<u8>) -> Result<Vec<u8>, String> {
    let request: ExtConfigRequest = serde_json::from_slice(&request).map_err(|e| e.to_string())?;
    let workspace = crate::server::workspace().map_err(|err| err.message)?;
    let mut config = crate::config_fs::load_config().map_err(|err| err.to_string())?;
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
            crate::server::agents::apply_config(&workspace, config)
                .await
                .map_err(|err| err.to_string())?;
            ExtConfigResponse { value_json: None }
        }
    };
    serde_json::to_vec(&response).map_err(|e| e.to_string())
}

/// `EXT_HTTP`: a bundle serves `/api/ext/<module>/<path>` by emitting this
/// frame. A bundle that does not claim the route simply calls `ctx.next()`
/// without writing `"response"`; a route no listener claimed 404s.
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
