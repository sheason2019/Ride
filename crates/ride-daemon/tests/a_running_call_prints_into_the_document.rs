//! A tool call's result is a record of the conversation from the moment the
//! call starts, and what the call prints is written into that record as it
//! comes. A screen therefore draws a call that has not answered yet from the
//! document itself: there is no second place the output waits in, and a
//! process that stops mid-call leaves the record where it stood.
//!
//! Proved here against a real daemon: one `bash` call prints and then keeps
//! going, and the record is read back from the document the daemon serves
//! while the call is still running.

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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
use ride_runtime::Prompt;
use ride_runtime::config::{Model, Provider, RideConfig};
use ride_runtime::store::model::prompts;
use serde_json::{Value, json};

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(30);

/// The command the call runs: it prints at once, then keeps going, so the
/// record is read while the call is still working.
const PRINTS_THEN_WAITS: &str = "echo printed; sleep 8";

/// The anchor every dispatched call in the test names: a call says where it
/// runs, so the run has to set one before it can run anything.
const ANCHOR: &str = "work";

#[derive(Clone)]
struct Stub {
    replies: Arc<AtomicUsize>,
    /// The directory the anchor is set on: one that exists, so the probe the
    /// anchor is checked by passes.
    anchor_path: String,
}

async fn completions(
    State(stub): State<Stub>,
    body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let turn = stub.replies.fetch_add(1, Ordering::SeqCst);
    // The machine the daemon reports for itself, read from what its own
    // `connections` call answered: an anchor can only be set on one.
    let machine = tool_results(&request)
        .iter()
        .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
        .find(|value| value.get("connections").is_some())
        .and_then(|listed| listed["server"]["machine"].as_str().map(str::to_string))
        .filter(|machine| !machine.is_empty());
    let anchor_path = stub.anchor_path.clone();
    let events = stream! {
        match turn {
            // Ask where a call may run: the answer names the daemon's own
            // machine, which is one an anchor can be set on.
            0 => {
                yield Ok(Event::default().data(call("call_connections", "connections", json!({}))));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            // Set the anchor, which a call must name to run anywhere.
            1 => {
                let machine = machine.expect("the connections answer names the daemon's machine");
                yield Ok(Event::default().data(call(
                    "call_anchors",
                    "dispatch_anchors",
                    json!({
                        "action": "set",
                        "name": ANCHOR,
                        "machine": machine,
                        "path": anchor_path,
                    }),
                )));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            // The call whose output the test watches.
            2 => {
                yield Ok(Event::default().data(call(
                    "call-1",
                    "bash",
                    json!({
                        "command": PRINTS_THEN_WAITS,
                        "timeout_ms": 60_000,
                        "dispatch_anchor": ANCHOR,
                    }),
                )));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            // What the run answers with once the call has returned.
            _ => {
                yield Ok(Event::default().data(text("done")));
                yield Ok(Event::default().data(finish("stop")));
            }
        }
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

/// The text of every tool result the request carries.
fn tool_results(request: &Value) -> Vec<String> {
    let mut results = Vec::new();
    for message in request["messages"].as_array().into_iter().flatten() {
        if message["role"] == json!("tool")
            && let Some(text) = message["content"].as_str()
        {
            results.push(text.to_string());
            continue;
        }
        for block in message["content"].as_array().into_iter().flatten() {
            if block["type"] == json!("tool_result")
                && let Some(text) = block["content"].as_str()
            {
                results.push(text.to_string());
            }
        }
    }
    results
}

fn text(delta: &str) -> String {
    serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": delta } }] }).to_string()
}

fn finish(reason: &str) -> String {
    serde_json::json!({
        "choices": [{ "index": 0, "delta": serde_json::json!({}), "finish_reason": reason }]
    })
    .to_string()
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    serde_json::json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments.to_string() },
                }]
            }
        }]
    })
    .to_string()
}

fn daemon_config(home: &std::path::Path, provider: &SocketAddr) -> DaemonConfig {
    let provider = Provider {
        endpoint: ProviderConfig {
            api_type: ApiType::OpenAiChatComplete,
            base_url: format!("http://{provider}"),
            api_key: "stub".into(),
            auth_style: ride_ai::AuthStyle::XApiKey,
        },
        models: [("stub-model".into(), Model::default())].into(),
    };
    let mut config = RideConfig::default();
    config.providers.insert("stub".into(), provider);
    DaemonConfig {
        home: home.to_path_buf(),
        config,
        port: 0,
        ..DaemonConfig::default()
    }
}

async fn wait_for<F, Fut>(mut check: F, what: &str, within: Duration)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + within;
    while !check().await {
        assert!(Instant::now() < deadline, "never {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The whole conversation the daemon serves, as its document holds it.
async fn records_of(home: &std::path::Path, url: &str, agent_id: &str) -> Vec<prompts::Model> {
    use futures::StreamExt;
    use ride_daemon::prompts::Frame;
    let reader = DaemonClient::with_files(RidePaths::new(home.to_path_buf()), url.to_string());
    let mut opening = reader.prompts.events(agent_id);
    while let Some(Ok(frame)) = opening.next().await {
        match frame {
            Frame::Live { .. } => {}
            Frame::Update { update } => {
                reader
                    .prompts
                    .apply_update(agent_id, &update)
                    .await
                    .unwrap();
            }
            Frame::Ready { .. } => break,
        }
    }
    reader
        .prompts
        .view_of(agent_id)
        .expect("the document opens")
        .entries()
}

/// What the document says of the call `tool_use_id`: what its result printed,
/// and whether the call has yet to answer.
fn result_of(records: &[prompts::Model], tool_use_id: &str) -> Option<(String, bool)> {
    for record in records {
        let Prompt::Provider(prompt) = &record.prompt else {
            continue;
        };
        for block in &prompt.content {
            let ContentBlock::ToolResult(result) = block else {
                continue;
            };
            if result.tool_use_id == tool_use_id {
                let printed = result
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<String>();
                return Some((printed, record.state == ride_runtime::State::Writing));
            }
        }
    }
    None
}

#[tokio::test]
async fn a_call_that_is_still_running_prints_into_the_document() {
    let home = tempfile::tempdir().unwrap();
    let anchor_dir = tempfile::tempdir().unwrap();
    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
        anchor_path: anchor_dir.path().to_string_lossy().into_owned(),
    };
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

    let daemon = Daemon::new(daemon_config(home.path(), &provider))
        .await
        .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    let agent = client
        .agents
        .create("main", None, None)
        .await
        .expect("the agent is created");
    let id = agent.record.id.clone();
    client.select(&id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .prompts
        .chat(
            &id,
            &[ContentBlock::Text {
                text: "run something".into(),
            }],
        )
        .await
        .expect("the message is sent");

    // The call is running: its result is a record already, and the record
    // says the call has not answered.
    wait_for(
        || async {
            result_of(&records_of(home.path(), &url, &id).await, "call-1")
                .is_some_and(|(_, writing)| writing)
        },
        "the running call is a record of the conversation",
        WAIT,
    )
    .await;

    // What it printed arrives in that record while the call still runs.
    wait_for(
        || async {
            result_of(&records_of(home.path(), &url, &id).await, "call-1")
                .is_some_and(|(printed, writing)| writing && printed.contains("printed"))
        },
        "what the running call prints reaches the document, before it answers",
        WAIT,
    )
    .await;

    // The call answers: the record it stood at is settled with the answer it
    // came to — not a second record beside it.
    wait_for(
        || async {
            result_of(&records_of(home.path(), &url, &id).await, "call-1")
                .is_some_and(|(_, writing)| !writing)
        },
        "the answered call settles where it stood",
        WAIT,
    )
    .await;

    let records = records_of(home.path(), &url, &id).await;
    // Three calls ran — where a call may run, the anchor, and the command —
    // so three results stand in the conversation, one apiece, and no call has
    // a second record written beside the one it opened.
    let results: Vec<&prompts::Model> = records
        .iter()
        .filter(|record| {
            matches!(
                &record.prompt,
                Prompt::Provider(prompt) if prompt.role == ride_ai::Role::ToolResult
            )
        })
        .collect();
    assert_eq!(
        results.len(),
        3,
        "a call's result is one record, whether it is running or answered"
    );
    assert!(
        result_of(&records, "call-1").is_some_and(|(printed, _)| printed.contains("printed")),
        "the answered record keeps what the call printed"
    );
}
