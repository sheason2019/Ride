//! Pure-MQ WASIp3 sub-module speaking `ride:kernel-boot/ride-module@0.1.2`.
//!
//! Imports ONLY the 4-primitive `mq` interface + standard WASI. Has ZERO
//! `host-process`, `host-wasm`, `sys`, or legacy `bus` imports — every kernel
//! service (including host child-process execution) is requested over MQ.

use std::sync::atomic::{AtomicU64, Ordering};

use futures::FutureExt;
use serde::{Deserialize, Serialize};
use wit_bindgen::rt::async_support::spawn_local;

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "ride-module",
        generate_all,
    });
}

use bindings::exports::ride::kernel_boot::module_entry::Guest;
use bindings::ride::kernel_boot::mq;

static SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Deserialize)]
struct RpcReq {
    reply_to: String,
    body: String,
}

#[derive(Deserialize)]
struct HttpReq {
    method: String,
    path: String,
    reply_to: String,
}

#[derive(Deserialize)]
struct ExecReq {
    command: String,
    args: Vec<String>,
    reply_to: String,
}

#[derive(Serialize)]
struct KernelProcSpawn {
    req_id: String,
    command: String,
    args: Vec<String>,
    reply_to: String,
}

#[derive(Deserialize)]
struct KernelProcEvent {
    stdout: Option<String>,
    stderr: Option<String>,
    exit: Option<i32>,
    error: Option<String>,
}

async fn handle_exec(my_id: String, req: ExecReq) {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let proc_reply = format!("proc/reply/{my_id}/{seq}");
    let Ok(mut ev_sub) = mq::subscribe(proc_reply.clone()).await else {
        return;
    };
    let spawn_body = serde_json::to_vec(&KernelProcSpawn {
        req_id: format!("{my_id}-{seq}"),
        command: req.command,
        args: req.args,
        reply_to: proc_reply,
    })
    .unwrap();
    if let Err(err) = mq::publish("kernel/process/spawn".to_string(), spawn_body).await {
        let out = serde_json::to_vec(&serde_json::json!({ "error": err })).unwrap();
        let _ = mq::publish(req.reply_to, out).await;
        return;
    }

    let mut stdout = String::new();
    let mut stderr = String::new();
    while let Some(msg) = ev_sub.next().await {
        let Ok(ev) = serde_json::from_slice::<KernelProcEvent>(&msg.payload) else {
            continue;
        };
        if let Some(err) = ev.error {
            let out = serde_json::to_vec(&serde_json::json!({ "error": err })).unwrap();
            let _ = mq::publish(req.reply_to, out).await;
            return;
        }
        if let Some(s) = ev.stdout {
            stdout.push_str(&s);
        }
        if let Some(s) = ev.stderr {
            stderr.push_str(&s);
        }
        if let Some(code) = ev.exit {
            let out = serde_json::to_vec(&serde_json::json!({
                "stdout": stdout,
                "stderr": stderr,
                "exit": code,
            }))
            .unwrap();
            let _ = mq::publish(req.reply_to, out).await;
            return;
        }
    }
}

struct Component;

impl Guest for Component {
    async fn run() -> Result<(), String> {
        let my_id = std::env::var("RIDE_MODULE_ID").unwrap_or_else(|_| "unknown".to_string());
        std::fs::write("/module/started", &my_id)
            .map_err(|e| format!("write /module/started: {e}"))?;

        let mut rpc_sub = mq::subscribe(format!("demo/rpc/{my_id}")).await?;
        let mut http_sub = mq::subscribe(format!("mod/http/{my_id}")).await?;
        let mut exec_sub = mq::subscribe(format!("demo/exec/{my_id}")).await?;
        let mut forb_sub = mq::subscribe(format!("demo/try-forbidden/{my_id}")).await?;
        let mut teardown_sub = mq::subscribe(format!("kernel/teardown/{my_id}")).await?;

        // Readiness is purely an MQ liveliness declaration — native host knows nothing about it.
        let _ready_token = mq::declare_liveliness(format!("ready/{my_id}")).await?;

        loop {
            futures::select! {
                msg = rpc_sub.next().fuse() => {
                    let Some(msg) = msg else { break; };
                    if let Ok(req) = serde_json::from_slice::<RpcReq>(&msg.payload) {
                        let body = serde_json::to_vec(&serde_json::json!({
                            "module_id": my_id,
                            "echo": req.body,
                        }))
                        .unwrap();
                        let _ = mq::publish(req.reply_to, body).await;
                    }
                }
                msg = http_sub.next().fuse() => {
                    let Some(msg) = msg else { break; };
                    if let Ok(req) = serde_json::from_slice::<HttpReq>(&msg.payload) {
                        let body = serde_json::to_vec(&serde_json::json!({
                            "status": 200,
                            "body": format!("http-ok:{my_id}:{}:{}", req.method, req.path),
                        }))
                        .unwrap();
                        let _ = mq::publish(req.reply_to, body).await;
                    }
                }
                msg = exec_sub.next().fuse() => {
                    let Some(msg) = msg else { break; };
                    if let Ok(req) = serde_json::from_slice::<ExecReq>(&msg.payload) {
                        let id = my_id.clone();
                        drop(spawn_local(handle_exec(id, req)));
                    }
                }
                msg = forb_sub.next().fuse() => {
                    let Some(msg) = msg else { break; };
                    if let Ok(req) = serde_json::from_slice::<RpcReq>(&msg.payload) {
                        let res = mq::publish("forbidden/secret".to_string(), b"hack".to_vec()).await;
                        let body = serde_json::to_vec(&serde_json::json!({
                            "result": res.err().unwrap_or_else(|| "allowed".to_string()),
                        }))
                        .unwrap();
                        let _ = mq::publish(req.reply_to, body).await;
                    }
                }
                msg = teardown_sub.next().fuse() => {
                    if msg.is_some() {
                        let _ = std::fs::write("/module/torndown", &my_id);
                    }
                    break;
                }
            }
        }
        Ok(())
    }
}

bindings::export!(Component with_types_in bindings);
