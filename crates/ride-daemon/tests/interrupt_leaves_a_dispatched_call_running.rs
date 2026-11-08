//! Whether an interrupt reaches the calls a sub-agent holds on a connection.
//!
//! The user's agent delegates real work to a sub-agent and waits; the
//! sub-agent runs that work as a real `bash` call dispatched over a real
//! connection — a child process on the machine the connection serves — while
//! other calls come and go on the same connection, and the user stops the
//! agent they were talking to. The stop ends one agent's run; whether anything
//! beneath that run — the dispatch lease, the connection's feed, the child
//! process itself — leaks the stop to the sub-agent's call is what only a run
//! of the whole path can tell: a daemon whose only model is a stub serving
//! replies this test scripts, a client built the way a real one is (its
//! dispatch feed served in this process, so the long command is a real
//! child), and an interrupt written into the agent's store through a pull,
//! with a second agent's calls placed on the same connection around it.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_ai::{ApiType, ContentBlock, ProviderConfig};
use ride_daemon::{Daemon, DaemonClient, DaemonConfig, RidePaths};
use ride_runtime::Status;
use ride_runtime::config::{Model, Provider, RideConfig};
use serde_json::{Value, json};
use tokio::sync::watch;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(30);

/// How long the worker's dispatched command sleeps: long enough that the
/// interrupt and the assertions around it land well inside its run.
const LONG_SLEEP: u64 = 8;

/// How long the interfering call placed before the interrupt sleeps.
const NOISE_SLEEP: u64 = 4;

/// Marks in the prompts the stub routes its replies by.
const MAIN_MARK: &str = "delegate the work";
const WORKER_MARK: &str = "hold a real dispatch call";
const NOISE_BEFORE_MARK: &str = "noise before";
const NOISE_AFTER_MARK: &str = "noise after";

/// The anchor the worker sets and every dispatched call in the test names.
/// A call says where it runs by naming one, so the run has to set one first.
const ANCHOR: &str = "work";

/// What the stub has been asked, and what the runs told it their tools did.
#[derive(Default)]
struct Seen {
    main: usize,
    worker: usize,
    noise_before: usize,
    noise_after: usize,
    /// The `bash` outcomes the runs reported: the BashOutcome JSON each call
    /// answers with, kept for the test to read.
    worker_bash: Option<String>,
    noise_before_bash: Option<String>,
    noise_after_bash: Option<String>,
}

/// The provider this test runs on: replies scripted below, on an address of
/// its own, routed by the mark in the request's last user message.
#[derive(Clone)]
struct Stub {
    seen: Arc<Mutex<Seen>>,
    released: watch::Sender<bool>,
    /// The command the worker's dispatched call runs, and the two the
    /// interfering agent's calls run.
    long: String,
    noise_before: String,
    noise_after: String,
    /// The directory the anchor is set on: one that exists, so the probe the
    /// anchor is checked by passes.
    anchor_path: String,
}

/// What one request is answered with.
enum Reply {
    /// One tool call, then the end of the round.
    Call {
        id: &'static str,
        name: String,
        arguments: Value,
    },
    /// One text increment, then silence until the test releases it, then the
    /// end of the round.
    Held,
    /// One text increment, then the end of the round.
    Done,
}

/// The daemon-side files the worker's and the first interfering command
/// write, to say they run and by which pid.
struct Marks {
    worker_pid: PathBuf,
    worker_started: PathBuf,
    noise_pid: PathBuf,
    noise_started: PathBuf,
}

/// The files the dispatched calls mark their run with, and the commands they
/// run: a long one that leaves its pid and a marker behind and sleeps, for
/// the worker; shorter shapes of the same for the interfering agent's calls.
fn commands(dir: &Path) -> (Marks, String, String, String) {
    let marks = Marks {
        worker_pid: dir.join("worker-pid"),
        worker_started: dir.join("worker-started"),
        noise_pid: dir.join("noise-pid"),
        noise_started: dir.join("noise-started"),
    };
    let writes = |pid: &Path, marker: &Path, text: &str| {
        let (pid, marker) = (pid.display(), marker.display());
        if cfg!(windows) {
            format!(
                "[IO.File]::WriteAllText('{pid}', \"$PID\"); \
                 [IO.File]::WriteAllText('{marker}', '{text}')"
            )
        } else {
            format!("echo $$ > '{pid}'; echo {text} > '{marker}'")
        }
    };
    let long = format!(
        "{}; {}; {}",
        writes(&marks.worker_pid, &marks.worker_started, "started"),
        if cfg!(windows) {
            "Write-Output 'started'"
        } else {
            "echo started"
        },
        if cfg!(windows) {
            format!("Start-Sleep -Seconds {LONG_SLEEP}")
        } else {
            format!("sleep {LONG_SLEEP}")
        },
    );
    let noise_before = format!(
        "{}; {}; {}",
        writes(&marks.noise_pid, &marks.noise_started, "before"),
        if cfg!(windows) {
            "Write-Output 'before ok'"
        } else {
            "echo before ok"
        },
        if cfg!(windows) {
            format!("Start-Sleep -Seconds {NOISE_SLEEP}")
        } else {
            format!("sleep {NOISE_SLEEP}")
        },
    );
    let noise_after = if cfg!(windows) {
        "Write-Output 'after ok'".to_string()
    } else {
        "echo after ok".to_string()
    };
    (marks, long, noise_before, noise_after)
}

/// One reply, by the mark of the request and what its run has told the stub.
async fn completions(
    State(stub): State<Stub>,
    body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let mark = last_user_text(&request);
    let tools = tool_results(&request);
    // The decision is made under the lock, and no guard crosses an await.
    let reply = {
        let mut seen = stub.seen.lock().expect("stub lock poisoned");
        route(&stub, &mut seen, &mark, tools)
    };
    let mut released = stub.released.subscribe();
    let events = stream! {
        match reply {
            Reply::Call { id, name, arguments } => {
                yield Ok(Event::default().data(call(id, &name, arguments)));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            Reply::Held => {
                yield Ok(Event::default().data(text("working")));
                while !*released.borrow_and_update() {
                    let _ = released.changed().await;
                }
                yield Ok(Event::default().data(text(" and done")));
                yield Ok(Event::default().data(finish("stop")));
            }
            Reply::Done => {
                yield Ok(Event::default().data(text("done")));
                yield Ok(Event::default().data(finish("stop")));
            }
        }
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

/// Which reply `mark`'s next round gets. The `bash` outcomes each round
/// carried are noted first: a run takes in what waited while its tools ran,
/// so one request can answer two rounds and carry two outcomes — what each
/// command printed says which call it came from.
fn route(stub: &Stub, seen: &mut Seen, mark: &str, tools: Vec<String>) -> Reply {
    for raw in &tools {
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let stdout = value["stdout"].as_str().unwrap_or_default();
        if !stdout.contains("ok") && !stdout.contains("started") {
            continue;
        }
        let kept = &mut [
            (stdout.contains("started"), &mut seen.worker_bash),
            (stdout.contains("before ok"), &mut seen.noise_before_bash),
            (stdout.contains("after ok"), &mut seen.noise_after_bash),
        ];
        for (this, slot) in kept {
            if *this && slot.is_none() {
                **slot = Some(raw.clone());
            }
        }
    }
    if mark.contains(MAIN_MARK) {
        seen.main += 1;
        return if seen.main == 1 {
            Reply::Call {
                id: "call_delegate",
                name: "sub_agent".into(),
                arguments: json!({
                    "name": "worker",
                    "prompt": format!("{WORKER_MARK}: run the long command where you are")
                }),
            }
        } else {
            Reply::Held
        };
    }
    if mark.contains(WORKER_MARK) {
        seen.worker += 1;
        return match seen.worker {
            // Ask where the calls can run: the answer names the daemon's own
            // machine, which is one an anchor can be set on.
            1 => Reply::Call {
                id: "call_connections",
                name: "connections".into(),
                arguments: json!({}),
            },
            // Set the anchor: a call names where it runs, so the run has to
            // write one down before it can dispatch anything.
            2 => {
                let machine = tools
                    .iter()
                    .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
                    .find(|value| value.get("connections").is_some())
                    .and_then(|listed| listed["server"]["machine"].as_str().map(str::to_string))
                    .filter(|machine| !machine.is_empty())
                    .expect("the connections answer names the daemon's machine");
                Reply::Call {
                    id: "call_anchors",
                    name: "dispatch_anchors".into(),
                    arguments: json!({
                        "action": "set",
                        "name": ANCHOR,
                        "machine": machine,
                        "path": stub.anchor_path,
                    }),
                }
            }
            // The dispatched call itself: the long command, through the anchor.
            3 => Reply::Call {
                id: "call_bash",
                name: "bash".into(),
                arguments: json!({
                    "command": stub.long,
                    "timeout_ms": 60_000,
                    "dispatch_anchor": ANCHOR,
                }),
            },
            // The dispatched call has come back — its outcome was noted with
            // the others — and the round is held.
            _ => Reply::Held,
        };
    }
    if mark.contains(NOISE_BEFORE_MARK) {
        seen.noise_before += 1;
        return match seen.noise_before {
            1 => Reply::Call {
                id: "call_noise_before",
                name: "bash".into(),
                arguments: json!({
                    "command": stub.noise_before,
                    "timeout_ms": 60_000,
                    "dispatch_anchor": ANCHOR,
                }),
            },
            _ => Reply::Done,
        };
    }
    if mark.contains(NOISE_AFTER_MARK) {
        seen.noise_after += 1;
        return match seen.noise_after {
            1 => Reply::Call {
                id: "call_noise_after",
                name: "bash".into(),
                arguments: json!({
                    "command": stub.noise_after,
                    "timeout_ms": 60_000,
                    "dispatch_anchor": ANCHOR,
                }),
            },
            _ => Reply::Done,
        };
    }
    Reply::Done
}

/// The text of the last user message, whatever shape its content takes.
fn last_user_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|message| message["role"] == json!("user"))
        .map(|message| match &message["content"] {
            Value::String(text) => text.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join(""),
            _ => String::new(),
        })
        .unwrap_or_default()
}

/// The results of the tool calls the run made, in order.
fn tool_results(request: &Value) -> Vec<String> {
    request["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message["role"] == json!("tool"))
        .filter_map(|message| message["content"].as_str().map(str::to_string))
        .collect()
}

fn text(delta: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": delta } }] }).to_string()
}

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": json!({}), "finish_reason": reason }] }).to_string()
}

/// One tool call, in the same wire shape a real endpoint streams one.
fn call(id: &str, name: &str, arguments: Value) -> String {
    json!({
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments.to_string() }
                }]
            }
        }]
    })
    .to_string()
}

/// Whether the process `pid` is still running, as the platform names it.
fn alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .map(|listed| String::from_utf8_lossy(&listed.stdout).contains(&format!("\"{pid}\"")))
            .unwrap_or(false)
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

/// The pid a dispatched command left in `path`, once it has written one.
fn pid_at(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path)
        .ok()?
        .trim_matches(|c: char| c == '\u{feff}' || c == '\0')
        .trim()
        .parse()
        .ok()
}

/// The id of agent `name` among `parent`'s sub-agents, from the workspace on
/// disk.
fn sub_agent_id(home: &Path, parent: &str, name: &str) -> Option<String> {
    let sub_agents = home.join("agents").join(parent).join("sub-agent");
    let rows = std::fs::read_dir(sub_agents).ok()?;
    rows.flatten()
        .map(|row| row.path().join("agent.json"))
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
        .find(|row| row["name"] == json!(name))
        .and_then(|row| row["id"].as_str().map(str::to_string))
}

/// Waits until `until` holds, polling every 50 ms, or names what it waited
/// for and fails.
async fn wait_for(what: &str, mut until: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        if until() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what} never happened within {}s",
            WAIT.as_secs()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The outcome a dispatched `bash` call answered with, from the tool result
/// the run quoted back: its exit code, whether it was cut, and its stdout.
fn outcome(raw: &str) -> (i64, bool, String) {
    let outcome: Value = serde_json::from_str(raw).expect("the bash answer is BashOutcome JSON");
    (
        outcome["exit_code"].as_i64().unwrap_or(-1),
        outcome["cut"].as_bool().unwrap_or(false),
        outcome["stdout"].as_str().unwrap_or_default().to_string(),
    )
}

#[tokio::test]
async fn an_interrupted_agent_leaves_its_sub_agents_dispatched_call_running() {
    // The commands the dispatched calls run, and the files they mark their
    // run with.
    let home = tempfile::tempdir().unwrap();
    let run = tempfile::tempdir().unwrap();
    let (marks, long, noise_before, noise_after) = commands(run.path());

    // The provider: replies scripted above, on an address of its own.
    let stub = Stub {
        seen: Arc::new(Mutex::new(Seen::default())),
        released: watch::channel(false).0,
        long,
        noise_before,
        noise_after,
        // The run writes its marks into this directory, so an anchor is set
        // on it and the commands find the paths they write.
        anchor_path: run.path().display().to_string(),
    };
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

    // The daemon: a workspace of its own whose only model is the stub.
    let provider = Provider {
        endpoint: ProviderConfig {
            api_type: ApiType::OpenAiChatComplete,
            base_url: format!("http://{provider_addr}"),
            api_key: "stub".into(),
            auth_style: ride_ai::AuthStyle::XApiKey,
        },
        models: [("stub-model".into(), Model::default())].into(),
    };
    let mut config = RideConfig::default();
    config.providers.insert("stub".into(), provider);
    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config,
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    // A client built the way a real one is: it serves the daemon's dispatch
    // feed from this process, so the worker's dispatched command runs here,
    // as a real child of this process.
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url);

    // The user's agent delegates; the worker's run holds a dispatched call.
    let main = client
        .agents
        .create("main", None, None)
        .await
        .expect("the agent is created");
    let main_id = main.record.id.clone();
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .prompts
        .chat(
            &main_id,
            &[ContentBlock::Text {
                text: MAIN_MARK.into(),
            }],
        )
        .await
        .expect("the prompt is sent");

    // The caller is held on its own reply, and the worker's dispatched call
    // is a running child: it has written its pid and its marker.
    wait_for("the caller reached its held reply", || {
        stub.seen.lock().expect("stub lock poisoned").main >= 2
    })
    .await;
    wait_for("the worker's dispatched command started", || {
        marks.worker_started.exists() && pid_at(&marks.worker_pid).is_some()
    })
    .await;
    let worker_id = {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(id) = sub_agent_id(home.path(), &main_id, "worker") {
                break id;
            }
            assert!(
                Instant::now() < deadline,
                "the sub-agent never appeared in the workspace"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let worker_pid = pid_at(&marks.worker_pid).expect("the worker's child pid");
    let busy = |status: Status| matches!(status, Status::Answering | Status::Compacting);
    assert!(
        busy(
            client
                .agents
                .get(&main_id)
                .await
                .expect("main answers")
                .status
        ),
        "main is busy"
    );
    assert!(
        busy(
            client
                .agents
                .get(&worker_id)
                .await
                .expect("the worker answers")
                .status
        ),
        "the worker is busy"
    );

    // The interfering call, on the same connection, before the stop.
    let noise_client = DaemonClient::with_files(
        RidePaths::new(home.path()),
        format!("http://127.0.0.1:{}", daemon.port),
    );
    let noise = noise_client
        .agents
        .create("noise", None, None)
        .await
        .expect("the agent is created");
    let noise_id = noise.record.id.clone();
    noise_client.select(&noise_id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    noise_client
        .prompts
        .chat(
            &noise_id,
            &[ContentBlock::Text {
                text: format!("{NOISE_BEFORE_MARK}: run the short command"),
            }],
        )
        .await
        .expect("the prompt is sent");
    wait_for("the interfering command started", || {
        marks.noise_started.exists() && pid_at(&marks.noise_pid).is_some()
    })
    .await;
    let noise_pid = pid_at(&marks.noise_pid).expect("the interfering child pid");

    // The stop, the way a client sends it: an action written into the copy
    // and pushed, while the worker's dispatched call and the interfering one
    // are both running. That a run was in flight is what the status says it
    // settled from.
    client
        .prompts
        .interrupt(&main_id)
        .await
        .expect("the interrupt is asked for");
    let deadline = Instant::now() + WAIT;
    loop {
        let status = client
            .agents
            .get(&main_id)
            .await
            .expect("main answers")
            .status;
        if status == Status::Interrupted {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the stop never settled: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        busy(
            client
                .agents
                .get(&worker_id)
                .await
                .expect("the worker answers")
                .status
        ),
        "the worker keeps running after its parent was interrupted"
    );
    // The stop had a moment to travel, and neither child died of it.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        alive(worker_pid),
        "the worker's dispatched child {worker_pid} died with the interrupt"
    );
    assert!(
        alive(noise_pid),
        "the interfering child {noise_pid} died with the interrupt"
    );

    // A new call on the same connection, after the stop: it runs and answers
    // whole, not cut, not dropped with the connection's calls.
    noise_client
        .prompts
        .chat(
            &noise_id,
            &[ContentBlock::Text {
                text: format!("{NOISE_AFTER_MARK}: run the short command"),
            }],
        )
        .await
        .expect("the prompt is sent");
    wait_for("the call placed after the stop answered", || {
        stub.seen
            .lock()
            .expect("stub lock poisoned")
            .noise_after_bash
            .is_some()
    })
    .await;
    let after = stub
        .seen
        .lock()
        .expect("stub lock poisoned")
        .noise_after_bash
        .clone()
        .expect("just waited for it");
    let (code, cut, stdout) = outcome(&after);
    assert_eq!(code, 0, "the call after the stop ran whole: {after}");
    assert!(!cut, "the call after the stop was cut: {after}");
    assert!(
        stdout.contains("after ok"),
        "the call after the stop answered its output: {after}"
    );

    // The interfering call placed before the stop ends whole as well.
    wait_for("the call placed before the stop answered", || {
        stub.seen
            .lock()
            .expect("stub lock poisoned")
            .noise_before_bash
            .is_some()
    })
    .await;
    let before = stub
        .seen
        .lock()
        .expect("stub lock poisoned")
        .noise_before_bash
        .clone()
        .expect("just waited for it");
    let (code, cut, _) = outcome(&before);
    assert_eq!(code, 0, "the call around the stop ran whole: {before}");
    assert!(!cut, "the call around the stop was cut: {before}");

    // The worker's own dispatched call ends as a whole outcome, not cut, with
    // the marker it wrote; the run reading it is still held, and finishes
    // only once the test lets it — while the stopped caller stays stopped.
    wait_for("the worker's dispatched call answered", || {
        stub.seen
            .lock()
            .expect("stub lock poisoned")
            .worker_bash
            .is_some()
    })
    .await;
    let held = stub
        .seen
        .lock()
        .expect("stub lock poisoned")
        .worker_bash
        .clone()
        .expect("just waited for it");
    let (code, cut, stdout) = outcome(&held);
    assert_eq!(code, 0, "the worker's dispatched call ran whole: {held}");
    assert!(!cut, "the worker's dispatched call was cut: {held}");
    assert!(
        stdout.contains("started"),
        "the worker's dispatched call answered its output: {held}"
    );
    stub.released.send(true).expect("the stub is released");
    let deadline = Instant::now() + WAIT;
    loop {
        let worker = client
            .agents
            .get(&worker_id)
            .await
            .expect("the worker answers");
        if worker.status == Status::Idle {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the worker never finished: {:?}",
            worker.status
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        client
            .agents
            .get(&main_id)
            .await
            .expect("main answers")
            .status,
        Status::Interrupted,
        "the interrupted agent does not restart"
    );
}
