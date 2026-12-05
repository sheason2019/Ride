//! `ride-network` ingress/egress and internal slice channel dispatch.

use crate::ride::kernel::ride_network_host::{self, Context};

pub(crate) const LINK_GONE: &str = "link-gone";
pub(crate) const LINK_ERROR: &str = "link-error";

pub(crate) fn is_slice(name: &str) -> bool {
    name.starts_with("ride-std::core::") || name.starts_with("ride-std::agent::")
}

pub(crate) async fn dispatch(channel: &str, ctx: &Context) -> Result<(), String> {
    let request = ctx.get_value("request").unwrap_or_default();
    match channel {
        "ride-std::core::ext-config" => {
            let answer = crate::ext_host::ext_config(request).await?;
            ctx.set_value("response", answer.as_slice());
            Ok(())
        }
        "ride-std::core::agent-ops" => {
            let answer = crate::agent_rpc::handle_agent_ops(&request).await?;
            ctx.set_value("response", answer.as_slice());
            Ok(())
        }
        "ride-std::agent::api" => {
            let answer = crate::agent_rpc::handle_api(&request).await;
            ctx.set_value("response", answer.as_slice());
            Ok(())
        }
        "ride-std::agent::resolve-media" => {
            let answer = crate::agent_rpc::handle_resolve_media(&request).await?;
            ctx.set_value("response", answer.as_slice());
            Ok(())
        }
        "ride-std::agent::externalize-media" => {
            let answer = crate::agent_rpc::handle_externalize_media(&request).await?;
            ctx.set_value("response", answer.as_slice());
            Ok(())
        }
        "ride-std::agent::event" => {
            let event: crate::ride::std_agent::events::AgentEvent =
                serde_json::from_slice(&request).map_err(|err| err.to_string())?;
            if let Ok(agents) = crate::agents::get() {
                agents.apply_event(event).await;
            }
            Ok(())
        }
        other => Err(format!("no slice channel `{other}`")),
    }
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

pub(crate) async fn optional_call<Req: serde::Serialize>(
    channel: &str,
    request: &Req,
) -> Result<Option<Vec<u8>>, String> {
    let bytes = serde_json::to_vec(request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_value("request", &bytes);
    ctx.set_value("optional", b"1".as_slice());
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    Ok(ctx.get_value("response"))
}

pub(crate) async fn callback(channel: &str, bytes: &[u8]) -> Result<(), String> {
    let ctx = Context::new();
    ctx.set_value("request", bytes);
    ctx.set_value("callback", b"1".as_slice());
    ride_network_host::emit(channel.to_string(), &ctx).await
}

pub(crate) async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos == 0 {
        return;
    }
    crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
}

fn text_of(ctx: &Context, key: &str) -> String {
    ctx.get_value(key)
        .and_then(|value| String::from_utf8(value).ok())
        .unwrap_or_default()
}

pub(crate) async fn handle(channel: &str, ctx: &Context) {
    crate::server::take_frame(channel, &text_of(ctx, "peer"), text_of(ctx, "request")).await;
}
