//! A real code bundle fixture speaking `ride:kernel@0.3.0`.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "ride-module",
        generate_all,
    });
}

use bindings::exports::ride::kernel::module_guest::Guest;
use bindings::ride::kernel::bus::{self, CallOptions, Context, ModuleContext};
use futures::FutureExt;
use futures::StreamExt;
use wit_bindgen::rt::async_support::spawn_local;

struct Component;

fn call_opts(optional: bool) -> CallOptions {
    CallOptions {
        allow_draining: false,
        optional,
        target: None,
        timeout_ms: None,
    }
}

fn identity() -> String {
    std::fs::read_to_string("/bundle/identity").unwrap_or_else(|_| "unknown".into())
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

async fn prove(key: &str, value: &str) {
    let ctx = Context::new();
    ctx.set_attr(key, value.as_bytes());
    let _ = bus::call(
        "local/hello-bundle#ext/proof".to_string(),
        &ctx,
        call_opts(false),
    )
    .await;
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
            "local/hello-bundle#ext/proof",
            "local/hello-bundle#hello",
            "host/kernel#flush",
            "host/kernel#ext/http",
            "host/kernel#module/rpc",
            "#updates",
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
        "local/hello-bundle#ext/proof" => {
            ctx.set_attr("proof-seen", b"yes");
            Ok(())
        }
        "local/hello-bundle#hello" => {
            ctx.set_attr("who", id.as_bytes());
            ctx.set_attr(&format!("done:{id}"), b"yes");
            Ok(())
        }
        "host/kernel#flush" => {
            let _ = std::fs::write("/bundle/flushed", id.as_bytes());
            ctx.set_attr("flushed", id.as_bytes());
            Ok(())
        }
        "host/kernel#ext/http" => {
            let meta = ctx.meta();
            let req = String::from_utf8(ctx.request()).unwrap_or_default();
            let body = format!(
                r#"{{"identity":"{}","caller":"{}","request":{}}}"#,
                esc(&id),
                esc(&meta.caller),
                if req.is_empty() { "null" } else { &req }
            );
            ctx.set_response(
                br#"{"status":200,"content_type":"application/json","headers":[],"body":[]}"#,
            );
            ctx.set_attr("bytes", body.as_bytes());
            Ok(())
        }
        "host/kernel#module/rpc" => {
            let meta = ctx.meta();
            let req = String::from_utf8(ctx.request()).unwrap_or_default();
            let resp = format!(
                r#"{{"identity":"{}","caller":"{}","request":{}}}"#,
                esc(&id),
                esc(&meta.caller),
                if req.is_empty() { "null" } else { &req }
            );
            ctx.set_response(resp.as_bytes());
            Ok(())
        }
        "#updates" => {
            let meta = ctx.meta();
            let req = String::from_utf8(ctx.request()).unwrap_or_default();
            if req.contains("\"subscribe\"") {
                let event_ctx = Context::new();
                let event_json = format!(
                    r#"{{"channel":"{}","payload":{{"identity":"{}","kind":"initial"}}}}"#,
                    esc(&meta.channel),
                    esc(&id)
                );
                event_ctx.set_request(event_json.as_bytes());
                let _ = bus::call(
                    "host/kernel#module/stream".to_string(),
                    &event_ctx,
                    call_opts(true),
                )
                .await;
            }
            ctx.set_response(br#"{"subscribed":true}"#);
            Ok(())
        }
        other => Err(format!("unknown channel {other}")),
    }
}

bindings::export!(Component with_types_in bindings);
