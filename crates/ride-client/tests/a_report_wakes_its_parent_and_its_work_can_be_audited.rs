//! Whether a sub-agent's report reaches the agent that delegated to it, and
//! whether its work can then be listed and audited from that parent.
//!
//! The four tools are the workspace's own now: no optional bundle is installed
//! here. A parent delegates with `sub_agent`, the worker reports with `report`,
//! and the parent lists its sub-agents with `sub_agents` and reads the worker's
//! history with `audit`. When the worker settles, a finish notice wakes the
//! parent once more — the notice that used to be lost when the watcher
//! subscribed after the task had already started. Only a run of the whole path
//! can tell that the report is tagged with the worker, that the audit sees its
//! records, and that the finish notice arrives after the report. The provider
//! is a stub serving replies this test scripts.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_kernel::{Daemon, DaemonConfig, RidePaths};
use serde_json::{Value, json};
use std_client::DaemonClient;
use std_client::view::AgentView;

#[path = "common/mod.rs"]
mod common;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(30);

/// Marks in the prompts the stub routes its replies by.
const PARENT_MARK: &str = "delegate to the worker";
const WORKER_MARK: &str = "WORKER-TASK-MARKER";
const REPORT_MARK: &str = "REPORT-MARKER";
const FINISH_MARK: &str = "sub-agent `worker` task finished";

/// What the stub has been asked, and every tool result it was handed.
#[derive(Default)]
struct Seen {
    parent: usize,
    worker: usize,
    results: Vec<String>,
}

/// The provider this test runs on: replies scripted below, on an address of
/// its own, routed by the mark in the request's last user message.
#[derive(Clone)]
struct Stub {
    seen: Arc<Mutex<Seen>>,
}

/// One reply, by the mark of the request and the count of its agent's turns.
enum Reply {
    Call {
        id: &'static str,
        name: &'static str,
        arguments: Value,
    },
    Done(&'static str),
}

async fn completions(
    State(stub): State<Stub>,
    body: axum::body::Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let mark = last_user_text(&request);
    let tools = tool_results(&request);
    // The decision is made under the lock, and no guard crosses an await.
    let reply = route(&stub, &mark, tools);
    let events = stream! {
        match reply {
            Reply::Call { id, name, arguments } => {
                yield Ok(Event::default().data(call(id, name, arguments)));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            Reply::Done(answer) => {
                yield Ok(Event::default().data(text(answer)));
                yield Ok(Event::default().data(finish("stop")));
            }
        }
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

/// Which reply `mark`'s next round gets. Every tool result the run quoted is
/// kept first, so the assertions read the answers rather than guess them.
fn route(stub: &Stub, mark: &str, tools: Vec<String>) -> Reply {
    let mut seen = stub.seen.lock().expect("stub lock poisoned");
    seen.results.extend(tools);
    if mark.contains(FINISH_MARK) {
        return Reply::Done("parent after the end");
    }
    if mark.contains(WORKER_MARK) {
        seen.worker += 1;
        return match seen.worker {
            // Report a result to the parent that assigned the task.
            1 => Reply::Call {
                id: "call_report",
                name: "report",
                arguments: json!({ "text": REPORT_MARK }),
            },
            2 => Reply::Done("worker done"),
            _ => Reply::Done("unexpected"),
        };
    }
    if mark.contains(PARENT_MARK) {
        seen.parent += 1;
        return match seen.parent {
            // Delegate first; the later rounds still carry this same last
            // user message, with the tool results in between.
            1 => Reply::Call {
                id: "call_sub_agent",
                name: "sub_agent",
                arguments: json!({
                    "name": "worker",
                    "prompt": format!("{WORKER_MARK}: do the delegated work"),
                }),
            },
            2 => Reply::Call {
                id: "call_sub_agents",
                name: "sub_agents",
                arguments: json!({}),
            },
            3 => Reply::Call {
                id: "call_audit",
                name: "audit",
                arguments: json!({ "action": "history", "agent": "worker" }),
            },
            4 => Reply::Done("parent after the report"),
            _ => Reply::Done("unexpected"),
        };
    }
    Reply::Done("unexpected")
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

/// The words the parent's document holds, across all of its records.
fn words(doc: &Value) -> String {
    doc["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| common::blocks_text(&entry["blocks"]))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn a_report_wakes_its_parent_and_its_work_can_be_audited() {
    // The provider: replies scripted above, on an address of its own.
    let stub = Stub {
        seen: Arc::new(Mutex::new(Seen::default())),
    };
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

    // The daemon: a workspace of its own whose only model is the stub. No
    // optional bundle is seeded — the four tools are the workspace's own.
    let home = tempfile::tempdir().unwrap();
    std_client::seed_engine(home.path());
    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config: Some(json!({
            "providers": {
                "stub": {
                    "apiType": "openai_chat_complete",
                    "base_url": format!("http://{provider_addr}"),
                    "api_key": "stub",
                    "authHeader": "x_api_key",
                    "models": { "stub-model": {} }
                }
            }
        })),
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    let main: AgentView = client
        .create_agent("main", None, None)
        .await
        .expect("the agent is created");
    let main_id = main.id.clone();
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .send_chat(&main_id, PARENT_MARK, &[])
        .await
        .expect("the prompt is sent");

    // Both answers, and a settled parent: the report's turn and the finish
    // notice have both come and gone.
    let deadline = Instant::now() + WAIT;
    loop {
        let doc = common::conversation_doc(home.path(), &url, &main_id).await;
        let said = words(&doc);
        if doc["state"] == json!("idle")
            && said.contains("parent after the report")
            && said.contains("parent after the end")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the parent never settled with both answers: {said}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // What the tools actually answered, as the runs quoted them back.
    let results = stub
        .seen
        .lock()
        .expect("stub lock poisoned")
        .results
        .clone();
    let delegated = results
        .iter()
        .find(|raw| raw.contains("\"sub_agent\""))
        .expect("the delegation was answered");
    assert!(delegated.contains("worker"), "{delegated}");
    assert!(delegated.contains("started"), "{delegated}");
    let reported = results
        .iter()
        .find(|raw| raw.contains("已汇报"))
        .expect("the report was answered");
    assert!(reported.contains("已汇报。"), "{reported}");
    let listed = results
        .iter()
        .find(|raw| raw.contains("\"sub_agents\""))
        .expect("the listing was answered");
    assert!(listed.contains("worker"), "{listed}");
    let audited = results
        .iter()
        .find(|raw| raw.contains("\"records\""))
        .expect("the audit was answered");
    assert!(audited.contains(WORKER_MARK), "{audited}");

    // The report is a message from the worker in the parent's own document,
    // and the finish notice follows it.
    let doc = common::conversation_doc(home.path(), &url, &main_id).await;
    let entries = doc["entries"].as_array().expect("the entries");
    let report_at = entries
        .iter()
        .position(|entry| common::blocks_text(&entry["blocks"]).contains(REPORT_MARK))
        .expect("the report reached the parent");
    let finish_at = entries
        .iter()
        .position(|entry| common::blocks_text(&entry["blocks"]).contains(FINISH_MARK))
        .expect("the finish notice reached the parent");
    assert!(finish_at > report_at, "the notice follows the report");
    assert_eq!(
        entries[report_at]["source"],
        json!("agent:worker"),
        "the report names the agent that sent it"
    );
    assert_eq!(
        entries[finish_at]["source"],
        json!("agent:worker"),
        "the finish notice names the sub-agent it is about"
    );

    // And the worker is a real sub-agent of the parent in the listing.
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(rows) = client.agent_list().borrow().clone()
            && rows.iter().any(|row| {
                row.name == "worker" && row.parent_id.as_deref() == Some(main_id.as_str())
            })
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the worker never reached the listing"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
