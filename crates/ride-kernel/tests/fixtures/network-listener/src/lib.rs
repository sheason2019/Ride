//! A real listener for the kernel's `ride-network-guest` interface.
//!
//! It exercises both halves of the contract from the guest side: reading and
//! writing the chain's bytes through the borrowed `context`, and continuing the
//! chain with `next` before writing a post-phase key. Anything it can do here,
//! ride-std can do.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "kernel-module",
        generate_all,
    });
}

use bindings::exports::ride::kernel::ride_network_guest::Guest;
use bindings::ride::kernel::ride_network_host::{self, Context};

struct Listener;

impl Guest for Listener {
    async fn handle(channel: String, ctx: &Context) -> Result<(), String> {
        if channel == "refuse" {
            return Err("refused by guest".into());
        }
        // Proof the guest sees what the emitter wrote before the chain began.
        let seed = ctx.get_value("seed").unwrap_or_default();
        ctx.set_value("seen", &seed);
        // Bytes that are not UTF-8 survive the boundary untouched.
        ctx.set_value("raw", &[0xff, 0x00, 0x80]);
        if channel == "selfemit" {
            if ctx.get_value("mark").is_none() {
                // The outer pass: emit the SAME channel on the SAME borrowed
                // context, so the host re-enters this very instance while this
                // call is suspended. The nested pass sees the key this one set.
                ctx.set_value("mark", b"outer");
                ride_network_host::emit("selfemit".to_string(), ctx).await?;
                ctx.set_value("after", b"outer-continued");
            } else {
                ctx.set_value("inner-saw", &ctx.get_value("mark").unwrap());
            }
            return Ok(());
        }
        if channel == "onion" {
            // Enter the next listener, then write again: the post phase.
            ctx.next().await?;
            ctx.set_value("post", b"after-next");
        }
        if channel == "undeclared" {
            ride_network_host::emit("forbidden-channel".to_string(), ctx).await?;
        }
        if channel == "spoof" {
            let inner = Context::new();
            inner.set_value("caller_bundle", b"evil-bundle");
            inner.set_value("caller_module", b"evil-mod");
            inner.set_value("seed", b"from-spoof");
            ride_network_host::emit("probe".to_string(), &inner).await?;
            if let Some(bundle) = inner.get_value("caller_bundle") {
                ctx.set_value("observed_bundle", &bundle);
            }
            if let Some(module) = inner.get_value("caller_module") {
                ctx.set_value("observed_module", &module);
            }
        }
        Ok(())
    }
}

bindings::export!(Listener with_types_in bindings);
