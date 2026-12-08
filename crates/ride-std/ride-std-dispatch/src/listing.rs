//! How the machines are shown on the kernel table: to the model, as a
//! paragraph of the system prompt and as the `machines` tool; to the user, as
//! the `machines` HTTP endpoint.

use crate::machines;
use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_workspace::ext::{
    ExtHttpRequest, ExtHttpResponse, InstructionResponse, InstructionSection,
};
use serde_json::json;

/// `ride-std::ext::instruction`: how the model names a machine.
pub(crate) async fn instruction(ctx: &Context) -> Result<(), String> {
    ctx.next().await?;
    let mut response: InstructionResponse = match ctx.get_value("response") {
        Some(raw) => serde_json::from_slice(&raw).map_err(|err| err.to_string())?,
        None => InstructionResponse {
            sections: Vec::new(),
        },
    };
    response.sections.push(InstructionSection {
        id: "machines".into(),
        priority: 60,
        content: "每次调用 bash、read、write、edit、grep、glob 都用 `machine` 写明在哪台机器的哪个目录执行；用 `machines` 查看可用机器。".into(),
    });
    let encoded = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded.as_slice());
    Ok(())
}

/// `ride-std::ext::http` / `kernel::ext_http`: the listing as the `machines` /
/// `ride-std-dispatch-server` endpoint.
pub(crate) async fn http(ctx: &Context, point_to_point: bool) -> Result<(), String> {
    let raw = ctx.get_value("request").unwrap_or_default();
    let request: ExtHttpRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if !point_to_point && request.module != "machines" {
        return ctx.next().await;
    }
    let response = if request.method.eq_ignore_ascii_case("GET")
        && (request.path == "/machines" || request.path == "/" || !point_to_point)
    {
        ExtHttpResponse {
            status: 200,
            content_type: "application/json".into(),
            body: serde_json::to_vec(&json!({ "machines": machines::list() }))
                .map_err(|err| err.to_string())?,
        }
    } else {
        ExtHttpResponse {
            status: 404,
            content_type: "application/json".into(),
            body: serde_json::to_vec(&json!({ "error": "machines route not found" }))
                .map_err(|err| err.to_string())?,
        }
    };
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}

pub(crate) fn rpc(ctx: &Context) -> Result<(), String> {
    let bytes = serde_json::to_vec(&json!({ "machines": machines::list() }))
        .map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}
