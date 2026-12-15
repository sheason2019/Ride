//! A real code bundle fixture speaking `ride:kernel@0.2.0`.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "ride-module",
        generate_all,
    });
}

use bindings::exports::ride::kernel::module_guest::Guest;
use bindings::ride::kernel::bus::{self, Context, ModuleContext};
use futures::FutureExt;
use futures::StreamExt;
use wit_bindgen::rt::async_support::spawn_local;

struct Component;

fn identity() -> String {
    std::fs::read_to_string("/bundle/identity").unwrap_or_else(|_| "unknown".into())
}

fn read_str(ctx: &Context, key: &str) -> String {
    ctx.get_value(key)
        .and_then(|v| String::from_utf8(v).ok())
        .unwrap_or_default()
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

async fn prove(key: &str, value: &str) {
    let ctx = Context::new();
    ctx.set_value(key, value.as_bytes());
    let _ = bus::emit("proof".to_string(), &ctx).await;
}

impl Guest for Component {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let id = identity();
        prove("init", &id).await;
        if id == "fail-init" {
            return Err("init refuses this instance".into());
        }

        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        for ch in [
            "proof",
            "hello",
            "kernel::flush",
            "kernel::ext_http",
            "kernel::module_rpc",
            "updates",
        ] {
            if let Ok(mut stream) = ctx.subscribe(ch.to_string()).await {
                let tx = tx.clone();
                let ch_name = ch.to_string();
                drop(spawn_local(async move {
                    while let Some(d) = stream.next().await {
                        if tx.unbounded_send((ch_name.clone(), d)).is_err() {
                            break;
                        }
                    }
                }));
            }
        }
        drop(tx);
        ctx.ready();

        let mut teardown = Box::pin(ctx.wait_teardown().fuse());
        loop {
            let next_item = futures::select! {
                item = rx.next() => item,
                () = teardown => None,
            };
            let Some((channel, delivery)) = next_item else {
                break;
            };
            if let Err(err) = handle(&channel, &delivery).await {
                delivery.fail(&err);
            }
        }

        prove("teardown", &identity()).await;
        Ok(())
    }
}

async fn handle(channel: &str, ctx: &Context) -> Result<(), String> {
    let id = identity();
    match channel {
        "proof" => {
            ctx.set_value("proof-seen", b"yes");
            Ok(())
        }
        "hello" => {
            ctx.set_value("who", id.as_bytes());
            ctx.set_value(&format!("done:{id}"), b"yes");
            Ok(())
        }
        "kernel::flush" => {
            let _ = std::fs::write("/bundle/flushed", id.as_bytes());
            ctx.set_value("flushed", id.as_bytes());
            Ok(())
        }
        "kernel::ext_http" => {
            let caller_b = read_str(ctx, "caller_bundle");
            let caller_m = read_str(ctx, "caller_module");
            let req = read_str(ctx, "request");
            let body = format!(
                r#"{{"identity":"{}","caller_bundle":"{}","caller_module":"{}","request":{}}}"#,
                esc(&id),
                esc(&caller_b),
                esc(&caller_m),
                if req.is_empty() { "null" } else { &req }
            );
            ctx.set_value(
                "response",
                br#"{"status":200,"content_type":"application/json","headers":[],"body":[]}"#,
            );
            ctx.set_value("bytes", body.as_bytes());
            Ok(())
        }
        "kernel::module_rpc" => {
            let caller_b = read_str(ctx, "caller_bundle");
            let caller_m = read_str(ctx, "caller_module");
            let req = read_str(ctx, "request");
            let resp = format!(
                r#"{{"identity":"{}","caller_bundle":"{}","caller_module":"{}","request":{}}}"#,
                esc(&id),
                esc(&caller_b),
                esc(&caller_m),
                if req.is_empty() { "null" } else { &req }
            );
            ctx.set_value("response", resp.as_bytes());
            Ok(())
        }
        "updates" => {
            let req = read_str(ctx, "request");
            if req.contains("\"subscribe\"") {
                let event_ctx = Context::new();
                let event_json = format!(
                    r#"{{"channel":"updates","payload":{{"identity":"{}","kind":"initial"}}}}"#,
                    esc(&id)
                );
                event_ctx.set_value("request", event_json.as_bytes());
                let _ = bus::emit("kernel::module_stream".to_string(), &event_ctx).await;
            }
            ctx.set_value("response", br#"{"subscribed":true}"#);
            Ok(())
        }
        other => Err(format!("unknown channel {other}")),
    }
}

bindings::export!(Component with_types_in bindings);
