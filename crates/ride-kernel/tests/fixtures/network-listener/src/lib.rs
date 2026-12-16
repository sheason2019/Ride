//! A real listener fixture exercising the `ride:kernel@0.3.0` stream bus.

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

struct Listener;

fn opts() -> CallOptions {
    CallOptions {
        allow_draining: false,
        optional: false,
        target: None,
        timeout_ms: None,
    }
}

impl Guest for Listener {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let mut streams = Vec::new();
        for ch in ["probe", "refuse", "selfemit", "onion", "undeclared", "spoof"] {
            if let Ok(stream) = ctx.subscribe(ch.to_string()).await {
                streams.push((ch.to_string(), stream));
            }
        }
        ctx.ready();

        let mut tasks = futures::stream::FuturesUnordered::new();
        for (channel, mut stream) in streams {
            tasks.push(async move {
                while let Some(d) = stream.next().await {
                    let ch = channel.clone();
                    drop(spawn_local(async move {
                        if let Err(err) = handle_delivery(&ch, &d).await {
                            d.fail(&err);
                        }
                    }));
                }
            });
        }

        let mut teardown = Box::pin(ctx.wait_teardown().fuse());
        loop {
            futures::select! {
                () = tasks.select_next_some() => {}
                () = teardown => break,
            }
        }
        Ok(())
    }
}

async fn handle_delivery(channel: &str, ctx: &Context) -> Result<(), String> {
    if channel == "refuse" {
        return Err("refused by guest".into());
    }
    let meta = ctx.meta();
    let seed = ctx.get_attr("seed").unwrap_or_default();
    ctx.set_attr("seen", &seed);
    ctx.set_attr("raw", &[0xff, 0x00, 0x80]);
    if channel == "probe" {
        ctx.set_attr("observed_bundle", meta.caller.bundle.as_bytes());
        ctx.set_attr("observed_module", meta.caller.module.as_bytes());
    }
    if channel == "selfemit" {
        if ctx.get_attr("mark").is_none() {
            ctx.set_attr("mark", b"outer");
            bus::call("selfemit".to_string(), ctx, opts()).await?;
            ctx.set_attr("after", b"outer-continued");
        } else {
            ctx.set_attr("inner-saw", &ctx.get_attr("mark").unwrap());
        }
        return Ok(());
    }
    if channel == "onion" {
        ctx.next().await?;
        ctx.set_attr("post", b"after-next");
    }
    if channel == "undeclared" {
        bus::call("forbidden-channel".to_string(), ctx, opts()).await?;
    }
    if channel == "spoof" {
        let inner = Context::new();
        inner.set_attr("caller_bundle", b"evil-bundle");
        inner.set_attr("caller_module", b"evil-mod");
        inner.set_attr("seed", b"from-spoof");
        bus::call("probe".to_string(), &inner, opts()).await?;
        if let Some(bundle) = inner.get_attr("observed_bundle") {
            ctx.set_attr("observed_bundle", &bundle);
        }
        if let Some(module) = inner.get_attr("observed_module") {
            ctx.set_attr("observed_module", &module);
        }
    }
    Ok(())
}

bindings::export!(Listener with_types_in bindings);
