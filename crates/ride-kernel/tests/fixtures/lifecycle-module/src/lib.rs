//! A real WASIp3 module using `ride:kernel@0.1.2` (`start(ctx)`,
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
use bindings::ride::kernel::bus::{self, ModuleContext, RequestNode, RequestOptions};
use futures::FutureExt;
use futures::StreamExt;
use wit_bindgen::rt::async_support::spawn_local;

struct Component;

fn identity() -> String {
    std::fs::read_to_string("/module/identity").unwrap_or_else(|_| "unknown".into())
}

async fn prove(key: &str, value: &str) {
    let _ = bus::request(
        "local/test#ext/proof".to_string(),
        format!("{key}={value}").into_bytes(),
        RequestOptions {
            node: RequestNode::Auto,
            allow_draining: false,
            target: None,
            timeout_ms: None,
            trace_id: None,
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
        for ch in ["local/test#ext/proof", "local/test#ext/work", "local/test#ext/slow"] {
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
            match handle(&channel).await {
                Ok(bytes) => delivery.reply(&bytes),
                Err(err) => delivery.fail(&err),
            }
        }

        prove("teardown", &identity()).await;
        Ok(())
    }
}

async fn handle(channel: &str) -> Result<Vec<u8>, String> {
    let id = identity();
    match channel {
        "local/test#ext/proof" => Ok(b"proof-seen=yes".to_vec()),
        "local/test#ext/work" => Ok(format!(r#"{{"who":"{id}","done:{id}":"yes"}}"#).into_bytes()),
        "local/test#ext/slow" => {
            tokio_sleep(400).await;
            Ok(format!(r#"{{"started":"{id}","done:{id}":"yes"}}"#).into_bytes())
        }
        other => Err(format!("unknown channel {other}")),
    }
}

async fn tokio_sleep(ms: u64) {
    bindings::wasi::clocks::monotonic_clock::wait_for(ms * 1_000_000).await;
}

bindings::export!(Component with_types_in bindings);
