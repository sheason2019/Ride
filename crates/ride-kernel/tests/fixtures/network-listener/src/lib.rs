//! A real listener fixture exercising the `ride:kernel@0.1.2` stream bus.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "ride-module",
        generate_all,
    });
}

use bindings::exports::ride::kernel::module_guest::Guest;
use bindings::ride::kernel::bus::{self, Delivery, ModuleContext, RequestNode, RequestOptions};
use futures::FutureExt;
use futures::StreamExt;
use wit_bindgen::rt::async_support::spawn_local;

struct Listener;

fn opts() -> RequestOptions {
    RequestOptions {
        node: RequestNode::Auto,
        allow_draining: false,
        target: None,
        timeout_ms: None,
        trace_id: None,
    }
}

impl Guest for Listener {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let mut streams = Vec::new();
        for ch in [
            "test/ext/probe",
            "test/ext/refuse",
            "test/ext/selfemit",
            "test/ext/reply-drop",
            "test/ext/call-target",
            "test/ext/spoof",
            "test/ext/origin",
            "test/ext/forward",
        ] {
            if let Ok(stream) = ctx.subscribe(ch.to_string()).await {
                let is_origin = ch == "test/ext/origin";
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
                            Ok(Some(orig.into_bytes()))
                        } else {
                            handle_delivery(&ch, &d).await
                        };
                        match res {
                            Ok(Some(bytes)) => d.reply(&bytes),
                            Ok(None) => {}
                            Err(err) => d.fail(&err),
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

async fn handle_delivery(channel: &str, d: &Delivery) -> Result<Option<Vec<u8>>, String> {
    if channel == "test/ext/refuse" {
        return Err("refused by guest".into());
    }
    if channel == "test/ext/reply-drop" {
        return Ok(None);
    }
    if channel == "test/ext/probe" {
        let meta = d.meta();
        let seed = String::from_utf8(d.payload()).unwrap_or_default();
        return Ok(Some(
            format!("caller={};seed={seed}", meta.caller).into_bytes(),
        ));
    }
    if channel == "test/ext/forward" {
        let raw = String::from_utf8(d.payload()).unwrap_or_default();
        let (target_ch, body) = raw.split_once('\n').unwrap_or((raw.as_str(), ""));
        let mut forward_opts = opts();
        forward_opts.trace_id = Some(d.trace_id());
        let reply =
            bus::request(target_ch.to_string(), body.as_bytes().to_vec(), forward_opts).await?;
        return Ok(Some(reply));
    }
    if channel == "test/ext/selfemit" {
        let payload = d.payload();
        if let Some(rest) = payload.strip_prefix(b"inner:") {
            return Ok(Some(rest.to_vec()));
        }
        let mut inner = b"inner:outer".to_vec();
        inner.extend_from_slice(&payload);
        let reply = bus::request("test/ext/selfemit".to_string(), inner, opts()).await?;
        let mut out = reply;
        out.extend_from_slice(b";after=outer-continued");
        return Ok(Some(out));
    }
    if channel == "test/ext/call-target" {
        let target_ch =
            String::from_utf8(d.payload()).unwrap_or_else(|_| "test/ext/probe".to_string());
        let reply = bus::request(target_ch, b"from-call-target".to_vec(), opts()).await?;
        return Ok(Some(reply));
    }
    if channel == "test/ext/spoof" {
        let reply = bus::request(
            "test/ext/probe".to_string(),
            b"from-spoof".to_vec(),
            opts(),
        )
        .await?;
        return Ok(Some(reply));
    }
    Ok(Some(vec![0xff, 0x00, 0x80]))
}

bindings::export!(Listener with_types_in bindings);
