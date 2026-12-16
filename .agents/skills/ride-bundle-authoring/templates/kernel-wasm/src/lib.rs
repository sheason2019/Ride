//! Minimal kernel/client WASM guest: lifecycle hooks plus the two host
//! service channels (`host/kernel#module/rpc`, `host/kernel#ext/http`) echoing
//! the caller's stamped identity back as JSON.
//!
//! The guest's private sandbox is `/bundle` (`identity` is written there by
//! the host). No dangerous permission is needed for sandbox + bus access.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "ride-module",
        generate_all,
    });
}

use bindings::exports::ride::kernel::module_guest::Guest;
use bindings::ride::kernel::bus::{Delivery, ModuleContext};
use futures::StreamExt;
use wit_bindgen::rt::async_support::spawn_local;

struct Module;

fn identity() -> String {
    std::fs::read_to_string("/bundle/identity")
        .map(|raw| raw.trim().to_string())
        .unwrap_or_else(|_| "unknown".into())
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn handle(channel: &str, d: &Delivery) -> Result<Vec<u8>, String> {
    let meta = d.meta();
    let req = String::from_utf8(d.payload()).unwrap_or_default();
    let body = format!(
        r#"{{"identity":"{}","caller":"{}","request":{}}}"#,
        esc(&identity()),
        esc(&meta.caller),
        if req.is_empty() { "null" } else { &req },
    );
    match channel {
        "host/kernel#module/rpc" => Ok(body.into_bytes()),
        "host/kernel#ext/http" => {
            let bytes: Vec<String> = body.as_bytes().iter().map(|b| b.to_string()).collect();
            Ok(format!(
                r#"{{"status":200,"content_type":"application/json","headers":[],"body":[{}]}}"#,
                bytes.join(",")
            )
            .into_bytes())
        }
        other => Err(format!("unknown channel {other}")),
    }
}

impl Guest for Module {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        for ch in ["host/kernel#module/rpc", "host/kernel#ext/http"] {
            let mut sub = ctx.subscribe(ch.to_string()).await?;
            spawn_local(async move {
                while let Some(d) = sub.next().await {
                    match handle(ch, &d) {
                        Ok(bytes) => d.reply(&bytes),
                        Err(err) => d.fail(&err),
                    }
                }
            });
        }
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

bindings::export!(Module with_types_in bindings);
