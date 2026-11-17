//! A real WASIp3 module with the optional lifecycle hooks, used by the
//! kernel's module-table lifecycle tests.
//!
//! Identity comes from `/bundle/identity` in the sandbox: each test writes a
//! different file into a fresh sandbox, so two instances of the same compiled
//! component are distinguishable by what they write. Channels:
//!
//! * `work` — writes `who` = identity and `done:<identity>` = "yes".
//! * `slow` — writes `started` = identity, sleeps 400ms, then writes `done`.
//!   Pins the drain timing: a swap during the sleep must wait for `done`.
//! * `reenter` — emits `probe` from inside `init` is not possible here, so
//!   this channel exists to keep the guest simple; reentry is driven host-side.
//!
//! `init` fails when the identity file says `fail-init`. `init` and
//! `teardown` both write proof keys through a chain of their own on `proof`.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "lifecycle-fixture",
        generate_all,
    });
}

use bindings::exports::ride::kernel::ride_module_guest::Guest as LifecycleGuest;
use bindings::exports::ride::kernel::ride_network_guest::Guest as NetworkGuest;
use bindings::ride::kernel::ride_module_host::Module;
use bindings::ride::kernel::ride_network_host::{self, Context};

struct Guest;

fn identity() -> String {
    std::fs::read_to_string("/bundle/identity").unwrap_or_else(|_| "unknown".into())
}

/// Open a chain of our own on `proof` and write one key into it: how a hook
/// leaves evidence the host can read after the instance is gone.
async fn prove(key: &str, value: &str) -> Result<(), String> {
    let ctx = Context::new();
    ctx.set_value(key, value.as_bytes());
    ride_network_host::emit("proof".to_string(), &ctx).await
}

impl LifecycleGuest for Guest {
    async fn init(m: &Module) -> Result<(), String> {
        let id = identity();
        // The module resource must answer who we are and where we live.
        let name = m.name();
        let sandbox = m.sandbox();
        prove("init", &format!("{id}|{name}|{sandbox}")).await?;
        if id == "fail-init" {
            return Err("init refuses this instance".into());
        }
        Ok(())
    }

    async fn teardown(m: &Module) -> Result<(), String> {
        let _ = m;
        prove("teardown", &identity()).await
    }
}

impl NetworkGuest for Guest {
    async fn handle(channel: String, ctx: &Context) -> Result<(), String> {
        let id = identity();
        match channel.as_str() {
            "proof" => {
                // Echo what the emitting hook wrote, so a host-side deliver
                // of this channel can read the proof out of the result.
                ctx.set_value("proof-seen", b"yes");
                Ok(())
            }
            "work" => {
                ctx.set_value("who", id.as_bytes());
                ctx.set_value(&format!("done:{id}"), b"yes");
                Ok(())
            }
            "slow" => {
                ctx.set_value("started", id.as_bytes());
                // Long enough that the host swaps mid-flight; short enough
                // that the drain (60s ceiling) waits it out comfortably.
                tokio_sleep(400).await;
                ctx.set_value(&format!("done:{id}"), b"yes");
                Ok(())
            }
            other => Err(format!("unknown channel {other}")),
        }
    }
}

/// wasi clocks: a monotonic wait, no tokio in the guest.
async fn tokio_sleep(ms: u64) {
    bindings::wasi::clocks::monotonic_clock::wait_for(ms * 1_000_000).await;
}

bindings::export!(Guest with_types_in bindings);