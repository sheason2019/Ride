//! The client table's half of dispatch: tells the prompt which machine it is.
//! The calls that reach this machine over `dispatch` are served by the same
//! `server::serve` the kernel table uses — on a client nothing is ever owed,
//! so every frame is a call to run.

use crate::machines;
use crate::ride::kernel::ride_network_host::Context;
use crate::ride::std_workspace::ext::PromptExtraFrame;
use serde_json::Value;
use std::collections::BTreeMap;

/// `ride-std::ext::prompt-extra`: where this machine is and what time it is.
pub(crate) async fn prompt_extra(ctx: &Context) -> Result<(), String> {
    ctx.next().await?;
    let carried = ctx
        .get_value("response")
        .or_else(|| ctx.get_value("frame"))
        .ok_or_else(|| "an onion frame carried neither response nor frame".to_string())?;
    let mut frame: PromptExtraFrame =
        serde_json::from_slice(&carried).map_err(|err| err.to_string())?;
    let mut extra: BTreeMap<String, Value> = frame
        .extra_json
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    extra
        .entry("source".into())
        .or_insert_with(|| Value::String("user".into()));
    let own = machines::own();
    if !own.identity.machine_code.is_empty() {
        extra
            .entry(machines::TARGET_FIELD.into())
            .or_insert_with(|| Value::String(own.url()));
    }
    extra.entry("time".into()).or_insert_with(|| {
        Value::String(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
    });
    frame.extra_json = serde_json::to_string(&extra).ok();
    let encoded = serde_json::to_vec(&frame).map_err(|err| err.to_string())?;
    ctx.set_value("response", encoded.as_slice());
    Ok(())
}
