//! How the machines are shown on the kernel table: to the model, as a
//! paragraph of the system prompt and as the `machines` tool; to the user, as
//! the `machines` HTTP endpoint.

use crate::machines;
use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_agent::agent::InstructionSection;
use crate::ride::std_workspace::ext::{ExtHttpRequest, ExtHttpResponse, InstructionFrame};
use serde_json::json;

/// `ride-std::ext::instruction`: how the model names a machine.
pub(crate) async fn instruction(ctx: &Context) -> Result<(), String> {
    ctx.next().await?;
    let carried = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: InstructionFrame =
        serde_json::from_slice(&carried).map_err(|err| err.to_string())?;
    frame.sections.push(InstructionSection {
        id: "machines".into(),
        priority: 60,
        content: "每次调用 bash、read、write、edit、grep、glob 都用 `machine` 写明在哪台机器的哪个目录执行；用 `machines` 查看可用机器。".into(),
    });
    let encoded = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded.as_slice());
    Ok(())
}

/// `ride-std::ext::http`: the listing as the `machines` module's endpoint.
pub(crate) async fn http(ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let request: ExtHttpRequest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if request.module != "machines" {
        return ctx.next().await;
    }
    let response = ExtHttpResponse {
        status: 200,
        handled: true,
        content_type: "application/json".into(),
        body: serde_json::to_vec(&json!({ "machines": machines::list() }))
            .map_err(|err| err.to_string())?,
    };
    let bytes = serde_json::to_vec(&response).map_err(|err| err.to_string())?;
    ctx.set_value("response", bytes.as_slice());
    Ok(())
}
