//! A real WASIp3 module using `ride:kernel@0.3.0` (`start(ctx)`,
//! `subscribe`, `ready`, `wait-teardown`), used by lifecycle tests.

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "lifecycle-fixture",
        generate_all,
    });
}

use bindings::exports::ride::kernel::module_guest::Guest;
use bindings::ride::kernel::bus::{self, CallOptions, Context, ModuleContext};
use futures::FutureExt;
use futures::StreamExt;
use wit_bindgen::rt::async_support::spawn_local;

struct Component;

fn identity() -> String {
    std::fs::read_to_string("/bundle/identity").unwrap_or_else(|_| "unknown".into())
}

async fn prove(key: &str, value: &str) {
    let ctx = Context::new();
    ctx.set_attr(key, value.as_bytes());
    let _ = bus::call(
        "local/test#proof".to_string(),
        &ctx,
        CallOptions {
            allow_draining: false,
            optional: false,
            target: None,
            timeout_ms: None,
        },
    )
    .await;
}

impl Guest for Component {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        let id = identity();
        prove("init", &id).await;
        if id == "fail-init" {
            return Err("init refuses this instance".into());
        }

        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        for ch in ["local/test#proof", "local/test#work", "local/test#slow"] {
            if let Ok(mut stream) = ctx.subscribe(ch.to_string()).await {
                let tx = tx.clone();
                let ch_name = ch.to_string();
                drop(spawn_local(async move {
                    while let Some(d) = stream.next().await {
                        if tx.unbounded_send((ch_name.clone(), d)).is_err() {
                            break;
                        }
                    }
                }));
            }
        }
        drop(tx);
        ctx.ready();

        let mut teardown = Box::pin(ctx.wait_teardown().fuse());
        loop {
            let next_item = futures::select! {
                item = rx.next() => item,
                () = teardown => None,
            };
            let Some((channel, delivery)) = next_item else {
                break;
            };
            if let Err(err) = handle(&channel, &delivery).await {
                delivery.fail(&err);
            }
        }

        prove("teardown", &identity()).await;
        Ok(())
    }
}

async fn handle(channel: &str, ctx: &Context) -> Result<(), String> {
    let id = identity();
    match channel {
        "local/test#proof" => {
            ctx.set_attr("proof-seen", b"yes");
            Ok(())
        }
        "local/test#work" => {
            ctx.set_attr("who", id.as_bytes());
            ctx.set_attr(&format!("done:{id}"), b"yes");
            Ok(())
        }
        "local/test#slow" => {
            ctx.set_attr("started", id.as_bytes());
            tokio_sleep(400).await;
            ctx.set_attr(&format!("done:{id}"), b"yes");
            Ok(())
        }
        other => Err(format!("unknown channel {other}")),
    }
}

async fn tokio_sleep(ms: u64) {
    bindings::wasi::clocks::monotonic_clock::wait_for(ms * 1_000_000).await;
}

bindings::export!(Component with_types_in bindings);
