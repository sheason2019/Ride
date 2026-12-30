//! Minimal WASIp3 Ride Kernel Hub/Interceptor & Module Scheduler (`ride:kernel-boot@0.1.2`).
//!
//! Runs single-threaded inside Wasmtime 52 using linear-memory state + `spawn_local`:
//! - **MQ Interceptor**: stamps caller identity from unforgeable `instance_id`,
//!   enforces ACL, routes local topics directly, and bridges `remote/<node>/**`
//!   over external 4-primitive `mq`.
//! - **Module Scheduler**: manages local sub-modules via POSIX-like `host-wasm`
//!   (`spawn`, `wait-exit`, `metrics`, Drop-to-kill) + `host-monitor`.
//! - **Process Proxy**: exclusively holds `host-process::spawn` and serves
//!   ACL-checked process execution requests from sub-modules over MQ.
//! - **HTTP Hub**: intercepts HTTP requests, enforces auth + CSP headers, and
//!   routes API requests to local sub-modules over MQ.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use futures::channel::{mpsc, oneshot};
use futures::{FutureExt, StreamExt};
use serde::{Deserialize, Serialize};
use wit_bindgen::StreamReader;
use wit_bindgen::rt::async_support::spawn_local;

#[allow(warnings, clippy::all)]
mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "ride-kernel",
        generate_all,
    });
}

use bindings::exports::ride::kernel_boot::http_interceptor::{
    Guest as HttpGuest, HttpRequest, HttpResponse,
};
use bindings::exports::ride::kernel_boot::kernel_boot::Guest as BootGuest;
use bindings::exports::ride::kernel_boot::mq_interceptor::Guest as MqInterceptorGuest;
use bindings::ride::kernel_boot::host_monitor;
use bindings::ride::kernel_boot::host_process::{self, ProcessEvent, SpawnRequest};
use bindings::ride::kernel_boot::host_wasm::{self, Instance, Preopen, SpawnConfig};
use bindings::ride::kernel_boot::mq::{self, LivelinessEvent, LivelinessToken, Message};

struct LocalSub {
    sub_id: u64,
    instance_id: u64,
    pattern: String,
    tx: mpsc::UnboundedSender<Message>,
}

struct MountedInstance {
    module_id: String,
    allow_host_exec: bool,
    instance: Option<Rc<Instance>>,
}

#[derive(Default)]
struct KernelState {
    my_node: String,
    next_instance_id: u64,
    next_sub_id: u64,
    next_liveliness_id: u64,
    next_http_seq: u64,
    instances: HashMap<u64, MountedInstance>,
    local_subs: Vec<LocalSub>,
    liveliness_tokens: HashMap<u64, (u64, LivelinessToken)>,
    proc_cancels: HashMap<String, (u64, oneshot::Sender<()>)>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

struct GlobalCell<T>(RefCell<T>);

// SAFETY: A WASIp3 component Store executes on a single thread; `RefCell`
// enforces dynamic borrow checking across concurrent async export tasks.
unsafe impl<T> Send for GlobalCell<T> {}
unsafe impl<T> Sync for GlobalCell<T> {}

impl<T> GlobalCell<T> {
    fn with<R>(&self, f: impl FnOnce(&RefCell<T>) -> R) -> R {
        f(&self.0)
    }
}

static KERNEL: std::sync::LazyLock<GlobalCell<KernelState>> =
    std::sync::LazyLock::new(|| GlobalCell(RefCell::new(KernelState::default())));

#[derive(Deserialize)]
struct BootConfigJson {
    role: String,
    node_id: String,
}

#[derive(Deserialize)]
struct SpawnModuleReq {
    module_id: String,
    wasm_bytes: Vec<u8>,
    sandbox_dir: String,
    memory_limit_bytes: u64,
    allow_host_exec: bool,
    reply_to: String,
}

#[derive(Deserialize)]
struct KillModuleReq {
    instance_id: u64,
    reply_to: String,
}

#[derive(Deserialize)]
struct MetricsReq {
    reply_to: String,
}

#[derive(Deserialize)]
struct ProcSpawnMqReq {
    req_id: String,
    command: String,
    args: Vec<String>,
    reply_to: String,
}

#[derive(Deserialize)]
struct ModHttpReply {
    status: u16,
    body: String,
}

#[derive(Serialize)]
struct InstanceMetricsJson {
    instance_id: u64,
    module_id: String,
    memory_bytes: u64,
    memory_peak_bytes: u64,
    cpu_time_us: u64,
}

fn pattern_matches(pattern: &str, topic: &str) -> bool {
    if pattern == topic {
        return true;
    }
    let pat: Vec<&str> = pattern.split('/').collect();
    let ch: Vec<&str> = topic.split('/').collect();
    let (m, n) = (pat.len(), ch.len());
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[m][n] = true;
    for i in (0..m).rev() {
        if pat[i] == "**" {
            dp[i][n] = dp[i + 1][n];
        }
    }
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = match pat[i] {
                "**" => dp[i + 1][j] || dp[i][j + 1],
                "*" => dp[i + 1][j + 1],
                lit => lit == ch[j] && dp[i + 1][j + 1],
            };
        }
    }
    dp[0][0]
}

fn caller_info(instance_id: u64) -> Result<(String, bool), String> {
    if instance_id == 0 {
        return Ok(("host/shell".to_string(), true));
    }
    KERNEL.with(|k| {
        k.borrow()
            .instances
            .get(&instance_id)
            .map(|m| (m.module_id.clone(), m.allow_host_exec))
            .ok_or_else(|| format!("unknown calling instance_id {instance_id}"))
    })
}

fn encode_b64url(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        }
    }
    out
}

fn fanout_local(topic: &str, payload: &[u8]) -> usize {
    let senders: Vec<mpsc::UnboundedSender<Message>> = KERNEL.with(|k| {
        let mut st = k.borrow_mut();
        st.local_subs.retain(|s| !s.tx.is_closed());
        st.local_subs
            .iter()
            .filter(|s| pattern_matches(&s.pattern, topic))
            .map(|s| s.tx.clone())
            .collect()
    });
    let mut delivered = 0;
    for tx in senders {
        if tx
            .unbounded_send(Message {
                topic: topic.to_string(),
                payload: payload.to_vec(),
            })
            .is_ok()
        {
            delivered += 1;
        }
    }
    delivered
}

async fn emit_topic(topic: &str, payload: Vec<u8>) -> Result<(), String> {
    if topic.starts_with("remote/") {
        mq::publish(topic.to_string(), payload).await
    } else {
        fanout_local(topic, &payload);
        Ok(())
    }
}

fn open_local_stream(instance_id: u64, pattern: String) -> StreamReader<Message> {
    let (tx, mut rx) = mpsc::unbounded::<Message>();
    let sub_id = KERNEL.with(|k| {
        let mut st = k.borrow_mut();
        st.next_sub_id += 1;
        let id = st.next_sub_id;
        st.local_subs.push(LocalSub {
            sub_id: id,
            instance_id,
            pattern,
            tx,
        });
        id
    });
    let (mut writer, reader) = bindings::wit_stream::new::<Message>();
    drop(spawn_local(async move {
        while let Some(msg) = rx.next().await {
            if writer.write_one(msg).await.is_some() {
                break;
            }
        }
        KERNEL.with(|k| {
            k.borrow_mut().local_subs.retain(|s| s.sub_id != sub_id);
        });
    }));
    reader
}

async fn handle_control_publish(
    instance_id: u64,
    caller: &str,
    allow_host_exec: bool,
    topic: &str,
    payload: &[u8],
) -> Result<bool, String> {
    if topic == "kernel/modules/spawn" {
        if instance_id != 0 {
            return Err(format!("forbidden: `{caller}` may not spawn modules"));
        }
        let req: SpawnModuleReq = serde_json::from_slice(payload).map_err(|e| e.to_string())?;
        let module_id = req.module_id;
        let new_id = KERNEL.with(|k| {
            let mut st = k.borrow_mut();
            st.next_instance_id += 1;
            let id = st.next_instance_id;
            st.instances.insert(
                id,
                MountedInstance {
                    module_id: module_id.clone(),
                    allow_host_exec: req.allow_host_exec,
                    instance: None,
                },
            );
            id
        });
        let config = SpawnConfig {
            instance_id: new_id,
            preopens: vec![Preopen {
                host_path: req.sandbox_dir,
                guest_path: "/module".to_string(),
                read_only: false,
            }],
            env: vec![("RIDE_MODULE_ID".to_string(), module_id.clone())],
            memory_limit_bytes: req.memory_limit_bytes,
        };
        let inst = match host_wasm::spawn(req.wasm_bytes, config).await {
            Ok(inst) => Rc::new(inst),
            Err(err) => {
                KERNEL.with(|k| {
                    k.borrow_mut().instances.remove(&new_id);
                });
                return Err(err);
            }
        };
        KERNEL.with(|k| {
            if let Some(entry) = k.borrow_mut().instances.get_mut(&new_id) {
                entry.instance = Some(Rc::clone(&inst));
            }
        });
        drop(spawn_local(async move {
            let outcome = inst.wait_exit().await;
            KERNEL.with(|k| {
                let mut st = k.borrow_mut();
                st.instances.remove(&new_id);
                st.local_subs.retain(|s| s.instance_id != new_id);
                st.liveliness_tokens
                    .retain(|_, (owner, _)| *owner != new_id);
            });
            let ev = serde_json::to_vec(&serde_json::json!({
                "instance_id": new_id,
                "module_id": module_id,
                "ok": outcome.is_ok(),
                "error": outcome.err(),
            }))
            .unwrap();
            fanout_local("kernel/events/exited", &ev);
        }));
        let reply = serde_json::to_vec(&serde_json::json!({ "ok": new_id })).unwrap();
        emit_topic(&req.reply_to, reply).await?;
        return Ok(true);
    }

    if topic == "kernel/modules/kill" {
        if instance_id != 0 {
            return Err(format!("forbidden: `{caller}` may not kill modules"));
        }
        let req: KillModuleReq = serde_json::from_slice(payload).map_err(|e| e.to_string())?;
        let removed = KERNEL.with(|k| {
            let mut st = k.borrow_mut();
            st.local_subs.retain(|s| s.instance_id != req.instance_id);
            st.liveliness_tokens
                .retain(|_, (owner, _)| *owner != req.instance_id);
            st.instances.remove(&req.instance_id)
        });
        if let Some(inst) = removed.as_ref().and_then(|m| m.instance.as_ref()) {
            inst.kill();
        }
        let reply = serde_json::to_vec(&serde_json::json!({ "ok": removed.is_some() })).unwrap();
        emit_topic(&req.reply_to, reply).await?;
        return Ok(true);
    }

    if topic == "kernel/metrics" {
        let req: MetricsReq = serde_json::from_slice(payload).map_err(|e| e.to_string())?;
        let sys = host_monitor::sys();
        let host = host_monitor::host_metrics();
        let instances: Vec<InstanceMetricsJson> = KERNEL.with(|k| {
            k.borrow()
                .instances
                .iter()
                .filter_map(|(&id, m)| {
                    let s = m.instance.as_ref()?.metrics();
                    Some(InstanceMetricsJson {
                        instance_id: id,
                        module_id: m.module_id.clone(),
                        memory_bytes: s.memory_bytes,
                        memory_peak_bytes: s.memory_peak_bytes,
                        cpu_time_us: s.cpu_time_us,
                    })
                })
                .collect()
        });
        let reply = serde_json::to_vec(&serde_json::json!({
            "sys": {
                "os": sys.os,
                "arch": sys.arch,
                "machine_code": sys.machine_code,
            },
            "host": {
                "memory_bytes": host.memory_bytes,
                "cpu_time_us": host.cpu_time_us,
            },
            "instances": instances,
        }))
        .unwrap();
        emit_topic(&req.reply_to, reply).await?;
        return Ok(true);
    }

    if topic == "kernel/process/spawn" {
        let req: ProcSpawnMqReq = serde_json::from_slice(payload).map_err(|e| e.to_string())?;
        if !allow_host_exec {
            let reply = serde_json::to_vec(&serde_json::json!({
                "error": format!("forbidden: `{caller}` lacks host_exec"),
            }))
            .unwrap();
            emit_topic(&req.reply_to, reply).await?;
            return Ok(true);
        }
        let mut events = match host_process::spawn(
            SpawnRequest {
                command: req.command,
                args: req.args,
                env: Vec::new(),
                cwd: None,
            },
            None,
        )
        .await
        {
            Ok(s) => s,
            Err(err) => {
                let reply = serde_json::to_vec(&serde_json::json!({ "error": err })).unwrap();
                emit_topic(&req.reply_to, reply).await?;
                return Ok(true);
            }
        };
        let (cancel_tx, mut cancel_rx) = oneshot::channel();
        let req_id = req.req_id;
        let reply_to = req.reply_to;
        KERNEL.with(|k| {
            k.borrow_mut()
                .proc_cancels
                .insert(req_id.clone(), (instance_id, cancel_tx));
        });
        drop(spawn_local(async move {
            loop {
                futures::select! {
                    _ = (&mut cancel_rx).fuse() => {
                        // Dropping `events` immediately kills the native OS ProcessGroup.
                        drop(events);
                        let msg = serde_json::to_vec(&serde_json::json!({ "error": "cancelled" })).unwrap();
                        let _ = emit_topic(&reply_to, msg).await;
                        break;
                    }
                    ev = events.next().fuse() => {
                        let Some(ev) = ev else { break; };
                        let msg = match ev {
                            ProcessEvent::Stdout(s) => serde_json::json!({ "stdout": s }),
                            ProcessEvent::Stderr(s) => serde_json::json!({ "stderr": s }),
                            ProcessEvent::Exit(code) => serde_json::json!({ "exit": code }),
                        };
                        if emit_topic(&reply_to, serde_json::to_vec(&msg).unwrap()).await.is_err() {
                            break;
                        }
                    }
                }
            }
            KERNEL.with(|k| {
                k.borrow_mut().proc_cancels.remove(&req_id);
            });
        }));
        return Ok(true);
    }

    if let Some(req_id) = topic.strip_prefix("kernel/process/cancel/") {
        let cancel = KERNEL.with(|k| {
            let mut st = k.borrow_mut();
            let allowed = st
                .proc_cancels
                .get(req_id)
                .is_some_and(|(owner, _)| instance_id == 0 || *owner == instance_id);
            allowed
                .then(|| st.proc_cancels.remove(req_id).map(|(_, tx)| tx))
                .flatten()
        });
        if let Some(tx) = cancel {
            let _ = tx.send(());
        }
        return Ok(true);
    }

    Ok(false)
}

struct Component;

impl BootGuest for Component {
    async fn boot(config_json: Vec<u8>) -> Result<(), String> {
        let cfg: BootConfigJson =
            serde_json::from_slice(&config_json).map_err(|e| e.to_string())?;
        let my_node = if cfg.role == "central" {
            "central".to_string()
        } else {
            cfg.node_id
        };
        let prefix = format!("remote/{my_node}/");
        let mut ext_sub = mq::subscribe(format!("{prefix}**")).await?;
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
        KERNEL.with(|k| {
            let mut st = k.borrow_mut();
            st.my_node = my_node;
            st.shutdown_tx = Some(shutdown_tx);
        });
        drop(spawn_local(async move {
            loop {
                futures::select! {
                    _ = (&mut shutdown_rx).fuse() => break,
                    msg = ext_sub.next().fuse() => {
                        let Some(msg) = msg else { break; };
                        let local_topic = msg.topic.strip_prefix(&prefix).unwrap_or(&msg.topic);
                        fanout_local(local_topic, &msg.payload);
                    }
                }
            }
        }));
        Ok(())
    }

    async fn shutdown() {
        let (instances, tx) = KERNEL.with(|k| {
            let mut st = k.borrow_mut();
            st.liveliness_tokens.clear();
            st.proc_cancels.clear();
            st.local_subs.clear();
            let drained: Vec<MountedInstance> = st.instances.drain().map(|(_, m)| m).collect();
            (drained, st.shutdown_tx.take())
        });
        for m in instances {
            if let Some(inst) = m.instance {
                inst.kill();
            }
        }
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
    }
}

impl MqInterceptorGuest for Component {
    async fn publish(instance_id: u64, topic: String, payload: Vec<u8>) -> Result<(), String> {
        let (caller, allow_host_exec) = caller_info(instance_id)?;
        if instance_id != 0 && topic.starts_with("forbidden/") {
            return Err(format!(
                "forbidden: `{caller}` may not publish to `{topic}`"
            ));
        }
        if handle_control_publish(instance_id, &caller, allow_host_exec, &topic, &payload).await? {
            return Ok(());
        }
        emit_topic(&topic, payload).await
    }

    async fn subscribe(instance_id: u64, pattern: String) -> Result<StreamReader<Message>, String> {
        let _ = caller_info(instance_id)?;
        Ok(open_local_stream(instance_id, pattern))
    }

    async fn declare_liveliness(instance_id: u64, key: String) -> Result<u64, String> {
        let (caller, _) = caller_info(instance_id)?;
        let node = KERNEL.with(|k| k.borrow().my_node.clone());
        let node_seg = encode_b64url(node.as_bytes());
        let caller_seg = encode_b64url(caller.as_bytes());
        let full_key = format!("ride/v1/liveliness/{node_seg}/{caller_seg}/{key}");
        let tok = mq::declare_liveliness(full_key).await?;
        let id = KERNEL.with(|k| {
            let mut st = k.borrow_mut();
            st.next_liveliness_id += 1;
            let id = st.next_liveliness_id;
            st.liveliness_tokens.insert(id, (instance_id, tok));
            id
        });
        Ok(id)
    }

    async fn drop_liveliness(instance_id: u64, token_id: u64) {
        KERNEL.with(|k| {
            let mut st = k.borrow_mut();
            if st
                .liveliness_tokens
                .get(&token_id)
                .is_some_and(|(owner, _)| *owner == instance_id)
            {
                st.liveliness_tokens.remove(&token_id);
            }
        });
    }

    async fn subscribe_liveliness(
        instance_id: u64,
        pattern: String,
        history: bool,
    ) -> Result<StreamReader<LivelinessEvent>, String> {
        let _ = caller_info(instance_id)?;
        let full_pat = format!("ride/v1/liveliness/*/*/{pattern}");
        mq::subscribe_liveliness(full_pat, history).await
    }
}

impl HttpGuest for Component {
    async fn handle(req: HttpRequest) -> HttpResponse {
        let csp = (
            "content-security-policy".to_string(),
            "default-src 'self'".to_string(),
        );
        let hub = ("x-intercepted-by".to_string(), "ride-kernel".to_string());
        let Some(rest) = req.path.strip_prefix("/api/") else {
            return HttpResponse {
                status: 404,
                headers: vec![csp, hub],
                body: b"not found".to_vec(),
            };
        };
        let authed = req
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-ride-token") && v == "secret");
        if !authed {
            return HttpResponse {
                status: 401,
                headers: vec![csp, hub],
                body: b"unauthorized".to_vec(),
            };
        }
        let module_id = rest.split('/').next().unwrap_or("");
        let seq = KERNEL.with(|k| {
            let mut st = k.borrow_mut();
            st.next_http_seq += 1;
            st.next_http_seq
        });
        let reply_topic = format!("kernel/http/reply/{seq}");
        let (tx, mut rx) = mpsc::unbounded::<Message>();
        let sub_id = KERNEL.with(|k| {
            let mut st = k.borrow_mut();
            st.next_sub_id += 1;
            let id = st.next_sub_id;
            st.local_subs.push(LocalSub {
                sub_id: id,
                instance_id: 0,
                pattern: reply_topic.clone(),
                tx,
            });
            id
        });
        let mq_req = serde_json::to_vec(&serde_json::json!({
            "method": req.method,
            "path": req.path,
            "reply_to": reply_topic,
        }))
        .unwrap();
        if fanout_local(&format!("mod/http/{module_id}"), &mq_req) == 0 {
            KERNEL.with(|k| {
                k.borrow_mut().local_subs.retain(|s| s.sub_id != sub_id);
            });
            return HttpResponse {
                status: 502,
                headers: vec![csp, hub],
                body: b"bad gateway".to_vec(),
            };
        }
        let reply = rx.next().await;
        KERNEL.with(|k| {
            k.borrow_mut().local_subs.retain(|s| s.sub_id != sub_id);
        });
        match reply.and_then(|m| serde_json::from_slice::<ModHttpReply>(&m.payload).ok()) {
            Some(r) => HttpResponse {
                status: r.status,
                headers: vec![csp, hub],
                body: r.body.into_bytes(),
            },
            None => HttpResponse {
                status: 502,
                headers: vec![csp, hub],
                body: b"bad gateway".to_vec(),
            },
        }
    }
}

bindings::export!(Component with_types_in bindings);
