//! Minimal central/peer WASM guest: lifecycle hooks and an AsyncAPI 3.0
//! `example/rpc` channel echoing the caller's stamped identity back as JSON.
//!
//! Open-source license attribution is declared statically via the optional
//! package-root `license.json` file (no runtime code required).
//!
//! The guest's private sandbox is `/module` (`identity` is written there by
//! the host). No host virtual channel permission is needed for sandbox + own bus access.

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
use wit_bindgen::rt::async_support::spawn_local;

struct Module;

fn identity() -> String {
    std::fs::read_to_string("/module/identity")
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
        "example/rpc" => Ok(body.into_bytes()),
        other => Err(format!("unknown channel {other}")),
    }
}

impl Guest for Module {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let mut sub = ctx.subscribe("example/rpc".to_string()).await?;
        spawn_local(async move {
            while let Some(d) = sub.next().await {
                match handle("example/rpc", &d) {
                    Ok(bytes) => d.reply(&bytes),
                    Err(err) => d.fail(&err),
                }
            }
        });
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

bindings::export!(Module with_types_in bindings);
