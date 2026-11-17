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
//! * `bundle` — answers with what a guest sees when it asks the host for the
//!   bundle list: the install surface exists and this guest can reach it.
//!
//! `init` fails when the identity is `fail-init`, which is how a test drives an
//! upgrade whose replacement refuses to start.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "hello-fixture",
        generate_all,
    });
}

use bindings::exports::ride::kernel::ride_module_guest::Guest as LifecycleGuest;
use bindings::exports::ride::kernel::ride_network_guest::Guest as NetworkGuest;
use bindings::ride::kernel::ride_module_host::{self, Module};
use bindings::ride::kernel::ride_network_host::{self, Context};

struct Guest;

fn identity() -> String {
    std::fs::read_to_string("/bundle/identity").unwrap_or_else(|_| "unknown".into())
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
    async fn init(m: &Module) -> Result<(), String> {
        let id = identity();
        let name = m.name();
        let sandbox = m.sandbox();
        prove("init", &format!("{id}|{name}|{sandbox}")).await;
        if id == "fail-init" {
            return Err("init refuses this instance".into());
        }
        Ok(())
    }

    async fn teardown(m: &Module) -> Result<(), String> {
        let _ = m;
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
            // Asking the host for the bundle list is the capability this phase
            // guarantees: a third-party guest reaches the install surface.
            "bundle" => match ride_module_host::list_bundles() {
                Ok(list) => {
                    ctx.set_value("bundles", list.as_bytes());
                    Ok(())
                }
                Err(err) => Err(err.message),
            },
            other => Err(format!("unknown channel {other}")),
        }
    }
}

bindings::export!(Guest with_types_in bindings);
