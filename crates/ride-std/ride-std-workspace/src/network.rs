//! `ride-network` ingress/egress and internal slice channel dispatch.

use crate::ride::kernel::ride_network_host::{self, Context};

pub(crate) const LINK_GONE: &str = "link-gone";
pub(crate) const LINK_ERROR: &str = "link-error";

pub(crate) fn is_slice(name: &str) -> bool {
    name.starts_with("ride-std::core::") || name.starts_with("ride-std::workspace::")
}

pub(crate) async fn dispatch(channel: &str, ctx: &Context) -> Result<(), String> {
    let request = ctx.get_value("request").unwrap_or_default();
    let answer = match channel {
        "ride-std::core::ext-config" => crate::ext_host::ext_config(request).await?,
        "ride-std::workspace::providers" => crate::server::answer_providers().await?,
        other => return Err(format!("no slice channel `{other}`")),
    };
    ctx.set_value("response", answer.as_slice());
    Ok(())
}

pub(crate) async fn emit(channel: &str, to: Option<&str>, frame: String) -> bool {
    let ctx = Context::new();
    ctx.set_value("channel", channel.as_bytes());
    ctx.set_value("request", frame.as_bytes());
    if let Some(to) = to {
        ctx.set_value("to", to.as_bytes());
    }
    ride_network_host::emit("egress".to_string(), &ctx)
        .await
        .is_ok()
}

pub(crate) async fn call(channel: &str, frame: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let ctx = Context::new();
    ctx.set_value("request", frame);
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    Ok(ctx.get_value("response"))
}

fn text_of(ctx: &Context, key: &str) -> String {
    ctx.get_value(key)
        .and_then(|value| String::from_utf8(value).ok())
        .unwrap_or_default()
}

pub(crate) async fn handle(channel: &str, ctx: &Context) {
    crate::server::take_frame(channel, &text_of(ctx, "peer"), text_of(ctx, "request")).await;
}
