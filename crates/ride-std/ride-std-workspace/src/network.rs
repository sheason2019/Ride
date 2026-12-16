//! `ride-network` ingress/egress and internal slice channel dispatch.

use crate::ride::kernel::bus::{self, CallOptions, Context};

pub(crate) const LINK_GONE: &str = "link-gone";
pub(crate) const LINK_ERROR: &str = "link-error";

pub(crate) fn is_slice(name: &str) -> bool {
    name.starts_with("ride-std::core::")
        || name.starts_with("ride-std::agent::")
        || name == "kernel::ext_http"
        || name == "kernel::module_rpc"
}

pub(crate) async fn dispatch(channel: &str, ctx: &Context) -> Result<(), String> {
    let request = ctx.request();
    match channel {
        "kernel::ext_http" => crate::module_api::handle_ext_http(ctx).await,
        "kernel::module_rpc" => crate::module_api::handle_module_rpc(ctx).await,
        "ride-std::core::ext-config" => {
            let answer = crate::ext_host::ext_config(request).await?;
            ctx.set_response(answer.as_slice());
            Ok(())
        }
        "ride-std::agent::api" => {
            let answer = crate::agent_rpc::handle_api(&request).await;
            ctx.set_response(answer.as_slice());
            Ok(())
        }
        "ride-std::agent::resolve-media" => {
            let answer = crate::agent_rpc::handle_resolve_media(&request).await?;
            ctx.set_response(answer.as_slice());
            Ok(())
        }
        "ride-std::agent::externalize-media" => {
            let answer = crate::agent_rpc::handle_externalize_media(&request).await?;
            ctx.set_response(answer.as_slice());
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
    ctx.set_attr("channel", channel.as_bytes());
    ctx.set_request(frame.as_bytes());
    if let Some(to) = to {
        ctx.set_attr("to", to.as_bytes());
    }
    bus::call(
        "egress".to_string(),
        &ctx,
        CallOptions {
            allow_draining: false,
            optional: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await
    .is_ok()
}

pub(crate) async fn optional_call<Req: serde::Serialize>(
    channel: &str,
    request: &Req,
) -> Result<Option<Vec<u8>>, String> {
    let bytes = serde_json::to_vec(request).map_err(|err| err.to_string())?;
    let ctx = Context::new();
    ctx.set_request(&bytes);
    bus::call(
        channel.to_string(),
        &ctx,
        CallOptions {
            allow_draining: false,
            optional: true,
            target: None,
            timeout_ms: None,
        },
    )
    .await?;
    Ok(ctx.response())
}

pub(crate) async fn publish(
    channel: &str,
    bytes: Vec<u8>,
    ordering_key: Option<String>,
) -> Result<(), String> {
    bus::publish(channel.to_string(), bytes, ordering_key).await
}

pub(crate) async fn sleep(dur: std::time::Duration) {
    let nanos = u64::try_from(dur.as_nanos()).unwrap_or(u64::MAX);
    if nanos == 0 {
        return;
    }
    crate::wasi::clocks::monotonic_clock::wait_for(nanos).await;
}

pub(crate) async fn handle(channel: &str, ctx: &Context) {
    let peer = ctx.meta().peer.unwrap_or_default();
    let request = String::from_utf8(ctx.request()).unwrap_or_default();
    crate::server::take_frame(channel, &peer, request).await;
}
