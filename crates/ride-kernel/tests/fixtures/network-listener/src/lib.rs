//! A real listener fixture exercising the `ride:kernel@0.2.0` stream bus.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "ride-module",
        generate_all,
    });
}

use bindings::exports::ride::kernel::module_guest::Guest;
use bindings::ride::kernel::bus::{self, Context, ModuleContext};
use futures::FutureExt;
use futures::StreamExt;
use wit_bindgen::rt::async_support::spawn_local;

struct Listener;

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
    let seed = ctx.get_value("seed").unwrap_or_default();
    ctx.set_value("seen", &seed);
    ctx.set_value("raw", &[0xff, 0x00, 0x80]);
    if channel == "selfemit" {
        if ctx.get_value("mark").is_none() {
            ctx.set_value("mark", b"outer");
            bus::emit("selfemit".to_string(), ctx).await?;
            ctx.set_value("after", b"outer-continued");
        } else {
            ctx.set_value("inner-saw", &ctx.get_value("mark").unwrap());
        }
        return Ok(());
    }
    if channel == "onion" {
        ctx.next().await?;
        ctx.set_value("post", b"after-next");
    }
    if channel == "undeclared" {
        bus::emit("forbidden-channel".to_string(), ctx).await?;
    }
    if channel == "spoof" {
        let inner = Context::new();
        inner.set_value("caller_bundle", b"evil-bundle");
        inner.set_value("caller_module", b"evil-mod");
        inner.set_value("seed", b"from-spoof");
        bus::emit("probe".to_string(), &inner).await?;
        if let Some(bundle) = inner.get_value("caller_bundle") {
            ctx.set_value("observed_bundle", &bundle);
        }
        if let Some(module) = inner.get_value("caller_module") {
            ctx.set_value("observed_module", &module);
        }
    }
    Ok(())
}

bindings::export!(Listener with_types_in bindings);
