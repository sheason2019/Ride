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
        for ch in [
            "local/test#probe",
            "local/test#refuse",
            "local/test#selfemit",
            "local/test#onion",
            "local/test#private-ch",
            "local/test#protected-ch",
            "local/test#call-target",
            "local/test#spoof",
            "#origin",
        ] {
            if let Ok(stream) = ctx.subscribe(ch.to_string()).await {
                let is_origin = ch == "#origin";
                let origin = ctx.origin();
                streams.push((ch.to_string(), is_origin, origin, stream));
            }
        }
        ctx.ready();

        let mut tasks = futures::stream::FuturesUnordered::new();
        for (channel, is_origin, origin, mut stream) in streams {
            tasks.push(async move {
                while let Some(d) = stream.next().await {
                    let ch = channel.clone();
                    let orig = origin.clone();
                    drop(spawn_local(async move {
                        let res = if is_origin {
                            d.set_attr("origin", orig.as_bytes());
                            Ok(())
                        } else {
                            handle_delivery(&ch, &d).await
                        };
                        if let Err(err) = res {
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
    if channel == "local/test#refuse" {
        return Err("refused by guest".into());
    }
    let meta = ctx.meta();
    let seed = ctx.get_attr("seed").unwrap_or_default();
    ctx.set_attr("seen", &seed);
    ctx.set_attr("raw", &[0xff, 0x00, 0x80]);
    if channel == "local/test#probe" {
        ctx.set_attr("observed_caller", meta.caller.as_bytes());
    }
    if channel == "local/test#selfemit" {
        if ctx.get_attr("mark").is_none() {
            ctx.set_attr("mark", b"outer");
            bus::call("local/test#selfemit".to_string(), ctx, opts()).await?;
            ctx.set_attr("after", b"outer-continued");
        } else {
            ctx.set_attr("inner-saw", &ctx.get_attr("mark").unwrap());
        }
        return Ok(());
    }
    if channel == "local/test#onion" {
        ctx.next().await?;
        ctx.set_attr("post", b"after-next");
    }
    if channel == "local/test#call-target" {
        let target_ch = ctx
            .get_attr("target_ch")
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_else(|| "local/test#probe".to_string());
        bus::call(target_ch, ctx, opts()).await?;
    }
    if channel == "local/test#spoof" {
        let inner = Context::new();
        inner.set_attr("caller", b"evil-bundle/evil-mod");
        inner.set_attr("seed", b"from-spoof");
        bus::call("local/test#probe".to_string(), &inner, opts()).await?;
        if let Some(caller) = inner.get_attr("observed_caller") {
            ctx.set_attr("observed_caller", &caller);
        }
    }
    Ok(())
}

bindings::export!(Listener with_types_in bindings);
