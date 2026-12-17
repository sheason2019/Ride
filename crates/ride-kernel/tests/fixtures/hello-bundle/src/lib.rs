//! A real code bundle fixture speaking `ride:kernel@0.1.2`.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "ride-module",
        generate_all,
    });
}

use bindings::exports::ride::kernel::module_guest::Guest;
use bindings::ride::kernel::bus::{self, Delivery, ModuleContext, RequestOptions};
use futures::FutureExt;
use futures::StreamExt;
use wit_bindgen::rt::async_support::spawn_local;

struct Component;

fn req_opts() -> RequestOptions {
    RequestOptions {
        allow_draining: false,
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
    let payload = format!(r#"{{"{}":"{}"}}"#, esc(key), esc(value)).into_bytes();
    let _ = bus::request(
        "local/hello-bundle#ext/proof".to_string(),
        payload,
        req_opts(),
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
            match handle(&channel, &delivery).await {
                Ok(bytes) => delivery.reply(&bytes),
                Err(err) => delivery.fail(&err),
            }
        }

        prove("teardown", &identity()).await;
        Ok(())
    }
}

async fn handle(channel: &str, d: &Delivery) -> Result<Vec<u8>, String> {
    let id = identity();
    match channel {
        "local/hello-bundle#ext/proof" => Ok(br#"{"proof-seen":"yes"}"#.to_vec()),
        "local/hello-bundle#hello" => Ok(
            format!(r#"{{"who":"{}","done:{}":"yes"}}"#, esc(&id), esc(&id)).into_bytes(),
        ),
        "host/kernel#flush" => {
            let _ = std::fs::write("/bundle/flushed", id.as_bytes());
            Ok(id.into_bytes())
        }
        "host/kernel#ext/http" => {
            let meta = d.meta();
            let req = String::from_utf8(d.payload()).unwrap_or_default();
            let body = format!(
                r#"{{"identity":"{}","caller":"{}","request":{}}}"#,
                esc(&id),
                esc(&meta.caller),
                if req.is_empty() { "null" } else { &req }
            );
            let body_bytes: Vec<String> = body.as_bytes().iter().map(|b| b.to_string()).collect();
            let reply = format!(
                r#"{{"status":200,"content_type":"application/json","headers":[],"body":[{}]}}"#,
                body_bytes.join(",")
            );
            Ok(reply.into_bytes())
        }
        "host/kernel#module/rpc" => {
            let meta = d.meta();
            let req = String::from_utf8(d.payload()).unwrap_or_default();
            let resp = format!(
                r#"{{"identity":"{}","caller":"{}","request":{}}}"#,
                esc(&id),
                esc(&meta.caller),
                if req.is_empty() { "null" } else { &req }
            );
            Ok(resp.into_bytes())
        }
        "#updates" => {
            let meta = d.meta();
            let req = String::from_utf8(d.payload()).unwrap_or_default();
            if req.contains("\"subscribe\"") {
                let event_json = format!(
                    r#"{{"channel":"{}","payload":{{"identity":"{}","kind":"initial"}}}}"#,
                    esc(&meta.channel),
                    esc(&id)
                );
                let _ = bus::request(
                    "host/kernel#module/stream".to_string(),
                    event_json.into_bytes(),
                    req_opts(),
                )
                .await;
            }
            Ok(br#"{"subscribed":true}"#.to_vec())
        }
        other => Err(format!("unknown channel {other}")),
    }
}

bindings::export!(Component with_types_in bindings);
