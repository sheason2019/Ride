//! A real code bundle, used by `ride-kernel`'s install tests.
//!
//! It is what a third-party bundle looks like from the host's side: one wasm
//! module, a `bundle.json` naming it, and the optional lifecycle hooks. Its
//! identity comes from `/bundle/identity` in the sandbox, so an upgrade (a new
//! instance reading a new identity) is distinguishable from the instance it
//! replaced, and a re-enable proves the same `data/` is still there.
//!
//! Channels:
//!
//! * `hello` — writes `who` = identity and `done:<identity>` = "yes".
//! * `proof` — where `init` and `teardown` leave evidence.
//!
//! `init` fails when the identity is `fail-init`, which is how a test drives an
//! upgrade whose replacement refuses to start.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "kernel-module",
        generate_all,
    });
}

use bindings::exports::ride::kernel::ride_module_guest::Guest as LifecycleGuest;
use bindings::exports::ride::kernel::ride_network_guest::Guest as NetworkGuest;
use bindings::ride::kernel::ride_network_host::{self, Context};

struct Guest;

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

/// Open a chain of our own on `proof` and write one key into it.
///
/// Best effort on purpose: proof is evidence for whoever is watching, and a
/// channel with no listener is the normal case in a real daemon (only a test
/// mounts an observer). A bundle whose `init` failed because nobody was
/// listening to its diagnostics would be a bundle that cannot install.
async fn prove(key: &str, value: &str) {
    let ctx = Context::new();
    ctx.set_value(key, value.as_bytes());
    let _ = ride_network_host::emit("proof".to_string(), &ctx).await;
}

impl LifecycleGuest for Guest {
    async fn init() -> Result<(), String> {
        let id = identity();
        prove("init", &id).await;
        if id == "fail-init" {
            return Err("init refuses this instance".into());
        }
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        prove("teardown", &identity()).await;
        Ok(())
    }
}

impl NetworkGuest for Guest {
    async fn handle(channel: String, ctx: &Context) -> Result<(), String> {
        let id = identity();
        match channel.as_str() {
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
                    let _ = ride_network_host::emit("kernel::module_stream".to_string(), &event_ctx).await;
                }
                ctx.set_value("response", br#"{"subscribed":true}"#);
                Ok(())
            }
            other => Err(format!("unknown channel {other}")),
        }
    }
}

bindings::export!(Guest with_types_in bindings);
