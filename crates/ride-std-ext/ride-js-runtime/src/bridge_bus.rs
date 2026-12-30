//! QuickJS bindings for `ride:kernel/bus@0.1.2` and `wasi:clocks/monotonic-clock@0.3.0`.

use base64::Engine;
use rquickjs::prelude::{Async, Func};
use rquickjs::{Ctx, Result as JsResult};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::handles::{
    BytesReply, DeliveryReply, JsBytes, JsonReply, StreamReply, close_handle, err_json,
    mark_ready_if_needed, ok_json, with_slab,
};
use crate::ride::kernel::bus::{
    self, CongestionControl, GatherOptions, GatherScope, Priority, PublishOptions, PublishTarget,
    RequestNode, RequestOptions,
};
use crate::ride::kernel::sys::NodeRole;
use crate::wasi::clocks::monotonic_clock;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsRequestOptions {
    node: Option<String>,
    peer: Option<String>,
    allow_draining: bool,
    target: Option<String>,
    timeout_ms: Option<u64>,
    trace_id: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsPublishOptions {
    target: Option<String>,
    peer: Option<String>,
    ordering_key: Option<String>,
    congestion: Option<String>,
    priority: Option<String>,
    express: bool,
    trace_id: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct JsGatherOptions {
    scope: Option<String>,
    timeout_ms: Option<u64>,
    trace_id: Option<u64>,
}

fn parse_request_opts(raw: &str) -> Result<RequestOptions, String> {
    let o: JsRequestOptions = if raw.trim().is_empty() {
        JsRequestOptions::default()
    } else {
        serde_json::from_str(raw).map_err(|e| format!("invalid request options: {e}"))?
    };
    let node = match o.node.as_deref() {
        Some("local") => RequestNode::Local,
        Some("central") => RequestNode::Central,
        Some("peer") => RequestNode::Peer(
            o.peer
                .ok_or_else(|| "node='peer' requires `peer`".to_string())?,
        ),
        _ => RequestNode::Auto,
    };
    Ok(RequestOptions {
        node,
        allow_draining: o.allow_draining,
        target: o.target,
        timeout_ms: o.timeout_ms,
        trace_id: o.trace_id,
    })
}

fn parse_publish_opts(raw: &str) -> Result<PublishOptions, String> {
    let o: JsPublishOptions = if raw.trim().is_empty() {
        JsPublishOptions::default()
    } else {
        serde_json::from_str(raw).map_err(|e| format!("invalid publish options: {e}"))?
    };
    let target = match o.target.as_deref() {
        Some("local") => PublishTarget::Local,
        Some("central") => PublishTarget::Central,
        Some("peer") => PublishTarget::Peer(
            o.peer
                .ok_or_else(|| "target='peer' requires `peer`".to_string())?,
        ),
        _ => PublishTarget::Broadcast,
    };
    let congestion = match o.congestion.as_deref() {
        Some("block") => CongestionControl::Block,
        _ => CongestionControl::Drop,
    };
    let priority = match o.priority.as_deref() {
        Some("real_time") | Some("real-time") => Priority::RealTime,
        Some("interactive_high") | Some("interactive-high") => Priority::InteractiveHigh,
        Some("interactive_low") | Some("interactive-low") => Priority::InteractiveLow,
        Some("data_high") | Some("data-high") => Priority::DataHigh,
        Some("data_low") | Some("data-low") => Priority::DataLow,
        Some("background") => Priority::Background,
        _ => Priority::Data,
    };
    Ok(PublishOptions {
        target,
        ordering_key: o.ordering_key,
        congestion,
        priority,
        express: o.express,
        trace_id: o.trace_id,
    })
}

fn parse_gather_opts(raw: &str) -> Result<GatherOptions, String> {
    let o: JsGatherOptions = if raw.trim().is_empty() {
        JsGatherOptions::default()
    } else {
        serde_json::from_str(raw).map_err(|e| format!("invalid gather options: {e}"))?
    };
    let scope = match o.scope.as_deref() {
        Some("local") => GatherScope::Local,
        Some("central") => GatherScope::Central,
        _ => GatherScope::All,
    };
    Ok(GatherOptions {
        scope,
        timeout_ms: o.timeout_ms,
        trace_id: o.trace_id,
    })
}

pub fn install(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set("__ride_close_handle", Func::from(close_handle))?;
    g.set(
        "__ride_ctx_info",
        Func::from(|| -> String {
            with_slab(|s| {
                let Some(c) = &s.module_ctx else {
                    return "{}".into();
                };
                let info = c.node_info();
                let role = match info.role {
                    NodeRole::Central => "central",
                    NodeRole::Peer => "peer",
                };
                json!({
                    "origin": c.origin(),
                    "role": role,
                    "homeDir": info.home_dir,
                    "userHome": info.user_home,
                    "assetsDir": info.assets_dir,
                    "os": info.os,
                    "arch": info.arch,
                    "machineCode": info.machine_code,
                    "connectId": info.connect_id,
                    "extensions": c.extensions(),
                })
                .to_string()
            })
        }),
    )?;
    g.set("__ride_ctx_ready", Func::from(mark_ready_if_needed))?;
    g.set(
        "__ride_clock_sleep_ms",
        Func::from(Async(|ms: u64| async move {
            monotonic_clock::wait_for(ms.saturating_mul(1_000_000)).await;
        })),
    )?;
    install_bus_calls(ctx)?;
    install_sub_and_liveliness_calls(ctx)?;
    install_delivery_calls(ctx)?;
    Ok(())
}

fn install_bus_calls(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_bus_request",
        Func::from(Async(
            |channel: String, payload: JsBytes, opts_json: String| async move {
                let opts = match parse_request_opts(&opts_json) {
                    Ok(o) => o,
                    Err(e) => return BytesReply(false, JsBytes::default(), e),
                };
                match bus::request(channel, payload.0, opts).await {
                    Ok(bytes) => BytesReply(true, JsBytes(bytes), String::new()),
                    Err(e) => BytesReply(false, JsBytes::default(), e),
                }
            },
        )),
    )?;
    g.set(
        "__ride_bus_request_stream",
        Func::from(Async(
            |channel: String, payload: JsBytes, opts_json: String| async move {
                let opts = match parse_request_opts(&opts_json) {
                    Ok(o) => o,
                    Err(e) => return err_json(e),
                };
                match bus::request_stream(channel, payload.0, opts).await {
                    Ok(stream) => {
                        let id = with_slab(|s| {
                            let id = s.alloc();
                            s.chunk_streams.insert(id, stream);
                            id
                        });
                        ok_json(json!(id))
                    }
                    Err(e) => err_json(e),
                }
            },
        )),
    )?;
    g.set(
        "__ride_chunk_stream_next",
        Func::from(Async(|id: u64| async move {
            let Some(mut stream) = with_slab(|s| s.chunk_streams.remove(&id)) else {
                return StreamReply(true, true, JsBytes::default(), String::new());
            };
            let item = stream.next().await;
            match item {
                Some(Ok(bytes)) => {
                    with_slab(|s| s.chunk_streams.insert(id, stream));
                    StreamReply(true, false, JsBytes(bytes), String::new())
                }
                Some(Err(err)) => {
                    with_slab(|s| s.chunk_streams.insert(id, stream));
                    StreamReply(false, false, JsBytes::default(), err)
                }
                None => StreamReply(true, true, JsBytes::default(), String::new()),
            }
        })),
    )?;
    g.set(
        "__ride_bus_gather",
        Func::from(Async(
            |channel: String, payload: JsBytes, opts_json: String| async move {
                let opts = match parse_gather_opts(&opts_json) {
                    Ok(o) => o,
                    Err(e) => return err_json(e),
                };
                match bus::gather(channel, payload.0, opts).await {
                    Ok(contribs) => {
                        let arr: Vec<Value> = contribs
                            .into_iter()
                            .map(|c| match c.outcome {
                                Ok(bytes) => json!({
                                    "source": c.source,
                                    "ok": true,
                                    "dataBase64": base64::engine::general_purpose::STANDARD.encode(bytes),
                                }),
                                Err(err) => json!({
                                    "source": c.source,
                                    "ok": false,
                                    "error": err,
                                }),
                            })
                            .collect();
                        ok_json(Value::Array(arr))
                    }
                    Err(e) => err_json(e),
                }
            },
        )),
    )?;
    g.set(
        "__ride_bus_publish",
        Func::from(Async(
            |channel: String, payload: JsBytes, opts_json: String| async move {
                let opts = match parse_publish_opts(&opts_json) {
                    Ok(o) => o,
                    Err(e) => return err_json(e),
                };
                match bus::publish(channel, payload.0, opts).await {
                    Ok(()) => ok_json(Value::Null),
                    Err(e) => err_json(e),
                }
            },
        )),
    )?;
    Ok(())
}

fn install_sub_and_liveliness_calls(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_bus_subscribe",
        Func::from(Async(|channel: String| async move {
            match bus::subscribe(channel).await {
                Ok(stream) => {
                    let id = with_slab(|s| {
                        let id = s.alloc();
                        s.delivery_streams.insert(id, stream);
                        id
                    });
                    ok_json(json!(id))
                }
                Err(e) => err_json(e),
            }
        })),
    )?;
    g.set(
        "__ride_sub_next_delivery",
        Func::from(Async(|id: u64| async move {
            let Some(mut stream) = with_slab(|s| s.delivery_streams.remove(&id)) else {
                return DeliveryReply(true, String::new(), JsBytes::default());
            };
            let item = stream.next().await;
            let Some(d) = item else {
                return DeliveryReply(true, String::new(), JsBytes::default());
            };
            with_slab(|s| s.delivery_streams.insert(id, stream));
            let meta = d.meta();
            let payload = d.payload();
            let trace_id = d.trace_id();
            let handle = with_slab(|s| {
                let h = s.alloc();
                s.deliveries.insert(h, d);
                h
            });
            let json_meta = json!({
                "handle": handle,
                "channel": meta.channel,
                "caller": meta.caller,
                "peer": meta.peer,
                "callChain": meta.call_chain,
                "traceId": trace_id,
            })
            .to_string();
            DeliveryReply(false, json_meta, JsBytes(payload))
        })),
    )?;
    g.set(
        "__ride_bus_declare_liveliness",
        Func::from(Async(|channel: String| async move {
            match bus::declare_liveliness(channel).await {
                Ok(token) => {
                    let id = with_slab(|s| {
                        let id = s.alloc();
                        s.liveliness_tokens.insert(id, token);
                        id
                    });
                    ok_json(json!(id))
                }
                Err(e) => err_json(e),
            }
        })),
    )?;
    g.set(
        "__ride_bus_subscribe_liveliness",
        Func::from(Async(|pattern: String, history: bool| async move {
            match bus::subscribe_liveliness(pattern, history).await {
                Ok(stream) => {
                    let id = with_slab(|s| {
                        let id = s.alloc();
                        s.liveliness_streams.insert(id, stream);
                        id
                    });
                    ok_json(json!(id))
                }
                Err(e) => err_json(e),
            }
        })),
    )?;
    g.set(
        "__ride_liveliness_next",
        Func::from(Async(|id: u64| async move {
            let Some(mut stream) = with_slab(|s| s.liveliness_streams.remove(&id)) else {
                return String::new();
            };
            let Some(ev) = stream.next().await else {
                return String::new();
            };
            with_slab(|s| s.liveliness_streams.insert(id, stream));
            json!({
                "channel": ev.channel,
                "caller": ev.caller,
                "peer": ev.peer,
                "alive": ev.alive,
            })
            .to_string()
        })),
    )?;
    Ok(())
}

fn install_delivery_calls(ctx: &Ctx<'_>) -> JsResult<()> {
    let g = ctx.globals();
    g.set(
        "__ride_delivery_reply",
        Func::from(|id: u64, data: JsBytes| {
            if let Some(d) = with_slab(|s| s.deliveries.remove(&id)) {
                d.reply(&data.0);
            }
        }),
    )?;
    g.set(
        "__ride_delivery_reply_chunk",
        Func::from(|id: u64, data: JsBytes| -> JsonReply {
            with_slab(|s| match s.deliveries.get(&id) {
                Some(d) => match d.reply_chunk(&data.0) {
                    Ok(()) => ok_json(Value::Null),
                    Err(e) => err_json(e),
                },
                None => err_json("delivery already closed"),
            })
        }),
    )?;
    g.set(
        "__ride_delivery_fail",
        Func::from(|id: u64, reason: String| {
            if let Some(d) = with_slab(|s| s.deliveries.remove(&id)) {
                d.fail(&reason);
            }
        }),
    )?;
    Ok(())
}
