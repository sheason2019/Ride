//! The inbox driver: runs one external source process and speaks the inbox
//! JSON-RPC over its stdio. The source pushes messages in (`inbox/submit`); the
//! agent answers back however the source's tips say to (for Feishu, by running
//! lark-cli through bash). The supervisor in `mod.rs` starts and restarts this.
//! The source exits when its upstream connection is lost, and is restarted.

use crate::agent_runtime::{InboxItem, Sender, SenderInfo};
use crate::config::SourceConfig;
use crate::ride::Ride;
use futures::future::BoxFuture;
use ride_kernel::ContentBlock;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::Weak;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

/// How long a source may take to answer the initialize handshake.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// How many recent inbound ids are remembered so a replay is not re-enqueued.
const DEDUP: usize = 2048;

/// One connection attempt: spawn, handshake, then hand back a future that runs
/// until the connection dies.
pub(super) async fn start(
    root: &Path,
    name: String,
    source: &SourceConfig,
    ride: Weak<Ride>,
) -> Result<BoxFuture<'static, ()>, String> {
    let mut child = Command::new(&source.command)
        .args(&source.args)
        .envs(&source.env)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("spawn `{}`: {error}", source.command))?;
    let mut stdin = child.stdin.take().ok_or("source has no stdin")?;
    let stdout = child.stdout.take().ok_or("source has no stdout")?;
    let stderr = child.stderr.take().ok_or("source has no stderr")?;

    // Drain stderr to the log, prefixed, so the pipe never fills and blocks.
    {
        let name = name.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                eprintln!("source `{name}`: {line}");
            }
        });
    }

    let mut lines = BufReader::new(stdout).lines();

    // Handshake before returning, so a source that cannot initialize fails now.
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocol": 1, "name": name}});
    write_line(&mut stdin, &initialize)
        .await
        .map_err(|error| format!("write initialize: {error}"))?;
    let first = timeout(HANDSHAKE, lines.next_line())
        .await
        .map_err(|_| format!("source `{name}` did not answer initialize"))?
        .map_err(|error| format!("read initialize: {error}"))?
        .ok_or_else(|| format!("source `{name}` closed during initialize"))?;
    let reply: Value =
        serde_json::from_str(&first).map_err(|error| format!("bad initialize reply: {error}"))?;
    if reply.get("error").is_some() || reply.get("result").is_none() {
        return Err(format!("source `{name}` refused initialize"));
    }

    let subscribers = source.subscribers.clone();
    let tips = source.tips.clone();
    let run = run(name, subscribers, tips, ride, child, stdin, lines);
    Ok(Box::pin(run))
}

/// The steady state: read messages until the connection closes.
async fn run(
    name: String,
    subscribers: Vec<String>,
    tips: Option<String>,
    ride: Weak<Ride>,
    mut child: Child,
    mut stdin: ChildStdin,
    mut lines: Lines<BufReader<ChildStdout>>,
) {
    let mut dedup: VecDeque<String> = VecDeque::new();
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(text)) => {
                    on_line(&name, &subscribers, tips.as_deref(), &ride, &mut dedup, &mut stdin, &text).await;
                }
                _ => break,
            },
            _ = child.wait() => break,
        }
    }
}

/// One line from the source: a request for us.
async fn on_line(
    name: &str,
    subscribers: &[String],
    tips: Option<&str>,
    ride: &Weak<Ride>,
    dedup: &mut VecDeque<String>,
    stdin: &mut ChildStdin,
    text: &str,
) {
    let Ok(message): Result<Value, _> = serde_json::from_str(text) else {
        eprintln!("source `{name}`: unreadable line: {text}");
        return;
    };
    let id = message.get("id").cloned();
    match message.get("method").and_then(Value::as_str) {
        Some("inbox/submit") => {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let accepted = deliver(name, subscribers, tips, ride, dedup, params).await;
            if let Some(id) = id {
                let reply = json!({"jsonrpc": "2.0", "id": id, "result": {"accepted": accepted}});
                let _ = write_line(stdin, &reply).await;
            }
        }
        Some(method) => {
            if let Some(id) = id {
                let reply = json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": format!("unknown method `{method}`")},
                });
                let _ = write_line(stdin, &reply).await;
            }
        }
        None => {}
    }
}

/// Enqueues one inbound message into each subscriber. Returns whether any
/// accepted it (a duplicate counts as accepted).
async fn deliver(
    name: &str,
    subscribers: &[String],
    tips: Option<&str>,
    ride: &Weak<Ride>,
    dedup: &mut VecDeque<String>,
    params: Value,
) -> bool {
    if let Some(key) = params.get("dedup").and_then(Value::as_str) {
        if dedup.iter().any(|seen| seen == key) {
            return true;
        }
        dedup.push_back(key.to_string());
        while dedup.len() > DEDUP {
            dedup.pop_front();
        }
    }
    let content: Vec<ContentBlock> = match params.get("content").cloned() {
        Some(value) => serde_json::from_value(value).unwrap_or_default(),
        None => Vec::new(),
    };
    if content.is_empty() {
        return false;
    }
    let Some(ride) = ride.upgrade() else {
        return false;
    };
    let who = params.get("sender").cloned().unwrap_or(Value::Null);
    let conversation = who
        .get("conversation")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let from = who
        .get("from")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let display = who
        .get("display")
        .and_then(Value::as_str)
        .map(str::to_string);
    let sender = SenderInfo::now(Sender::Channel {
        channel: name.to_string(),
        conversation,
        from,
        display,
        tips: tips.map(str::to_string),
    });
    let mut accepted = false;
    for subscriber in subscribers {
        if let Ok(agent) = ride.agent(subscriber).await
            && agent
                .send(InboxItem::Prompt(content.clone()), Some(sender.clone()))
                .await
                .is_ok()
        {
            accepted = true;
        }
    }
    accepted
}

async fn write_line(stdin: &mut ChildStdin, value: &Value) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(value).unwrap_or_default();
    bytes.push(b'\n');
    stdin.write_all(&bytes).await?;
    stdin.flush().await
}
