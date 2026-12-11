//! Minimal kernel/client WASM guest: lifecycle hooks plus the two host
//! service channels (`kernel::module_rpc`, `kernel::ext_http`) echoing the
//! caller's stamped identity back as JSON. Copy the shape, rename the
//! channels in `bundle.json`, and replace the echo with real work.
//!
//! The guest's private sandbox is `/bundle` (`identity` is written there by
//! the host). No dangerous permission is needed for sandbox + bus access.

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
use bindings::ride::kernel::ride_network_host::Context;

struct Guest;

fn identity() -> String {
    std::fs::read_to_string("/bundle/identity")
        .map(|raw| raw.trim().to_string())
        .unwrap_or_else(|_| "unknown".into())
}

fn read_str(ctx: &Context, key: &str) -> String {
    ctx.get_value(key)
        .and_then(|v| String::from_utf8(v).ok())
        .unwrap_or_default()
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

impl LifecycleGuest for Guest {
    async fn init() -> Result<(), String> {
        // Failing init refuses the mount/swap and keeps the old instance
        // serving; keep real health checks behind this hook.
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

impl NetworkGuest for Guest {
    async fn handle(channel: String, ctx: &Context) -> Result<(), String> {
        match channel.as_str() {
            "kernel::module_rpc" => {
                let body = format!(
                    r#"{{"identity":"{}","caller_bundle":"{}","caller_module":"{}","request":{}}}"#,
                    esc(&identity()),
                    esc(&read_str(ctx, "caller_bundle")),
                    esc(&read_str(ctx, "caller_module")),
                    { let req = read_str(ctx, "request"); if req.is_empty() { "null".to_string() } else { req } },
                );
                ctx.set_value("response", body.as_bytes());
                Ok(())
            }
            "kernel::ext_http" => {
                let body = format!(
                    r#"{{"identity":"{}","caller_bundle":"{}","caller_module":"{}","request":{}}}"#,
                    esc(&identity()),
                    esc(&read_str(ctx, "caller_bundle")),
                    esc(&read_str(ctx, "caller_module")),
                    { let req = read_str(ctx, "request"); if req.is_empty() { "null".to_string() } else { req } },
                );
                ctx.set_value(
                    "response",
                    br#"{"status":200,"content_type":"application/json","headers":[],"body":[]}"#,
                );
                ctx.set_value("bytes", body.as_bytes());
                Ok(())
            }
            other => Err(format!("unknown channel {other}")),
        }
    }
}

bindings::export!(Guest with_types_in bindings);
