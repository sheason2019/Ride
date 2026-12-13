//! An overflowing window is folded inside the run: the loop folds its own
//! prompt list and goes on with the summary and the tail it kept. The agent
//! never rests in between — it does not go idle, start a compaction turn or
//! queue a resume. The hand-off the model writes and the record the kept tail
//! starts at are both written into the one document the run is still filling.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Sse};
use axum::routing::post;
use futures::Stream;
use ride_kernel::{Daemon, DaemonConfig, RidePaths};
use serde_json::{Value, json};
use std_client::DaemonClient;

mod common;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(30);

/// The first words the loop appends to a compaction request, from `prompts::COMPACTION`.
const COMPACTION_HEAD: &str = "停在这里，为下一轮 LLM 写一份";
const SUMMARY: &str = "SUMMARY-MARKER";
const OLD: &str = "OLD-HISTORY-MARKER";
const NEW: &str = "SECOND-TURN-MARKER";

/// The stub keeps every request it serves, so the test can read what the loop
/// sent before and after the fold. The fourth answer waits on `release`: the
/// test looks at the agent while that answer is still being written.
#[derive(Clone, Default)]
struct Stub {
    /// Normal turns answered so far.
    normal: Arc<AtomicUsize>,
    /// Every request's messages, joined, in the order the stub served them.
    seen: Arc<Mutex<Vec<String>>>,
    /// Set when the test lets the last answer finish.
    release: Arc<AtomicBool>,
}

async fn completions(State(stub): State<Stub>, body: Bytes) -> impl IntoResponse {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let all = all_text(&request);
    let last = last_user_text(&request);
    stub.seen
        .lock()
        .expect("stub lock poisoned")
        .push(all.clone());

    if last.starts_with(COMPACTION_HEAD) {
        return Sse::new(answer_stream(format!(
            "{SUMMARY} the hand-off keeps what the next turn needs"
        )))
        .into_response();
    }
    // The first turn writes the old history. Once it holds that answer, a
    // request still carrying the old marker no longer fits the window.
    if all.contains(OLD) && !all.contains(SUMMARY) && all.contains("answer one") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": {
                "message": "This model's maximum context length is 128000 tokens",
                "type": "invalid_request_error",
            } })),
        )
            .into_response();
    }

    let n = stub.normal.fetch_add(1, Ordering::SeqCst) + 1;
    let text = if n == 1 { "answer one" } else { "answer two" };
    if n == 2 {
        let deadline = Instant::now() + WAIT;
        while !stub.release.load(Ordering::SeqCst) {
            assert!(
                Instant::now() < deadline,
                "the test never released the last answer"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    Sse::new(answer_stream(text.to_string())).into_response()
}

fn answer_stream(
    answer: String,
) -> impl Stream<Item = Result<axum::response::sse::Event, Infallible>> {
    let parts: Vec<String> = answer.split_inclusive(' ').map(str::to_string).collect();
    stream! {
        for part in parts {
            yield Ok(axum::response::sse::Event::default().data(
                json!({ "choices": [{ "index": 0, "delta": { "content": part } }] }).to_string(),
            ));
        }
        yield Ok(axum::response::sse::Event::default().data(
            json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }).to_string(),
        ));
        yield Ok(axum::response::sse::Event::default().data("[DONE]"));
    }
}

/// All the text of every message in one request, joined in order.
fn all_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|message| match &message["content"] {
            Value::String(text) => text.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join(""),
            _ => String::new(),
        })
        .collect::<Vec<_>>()
        .join("\n")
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

/// Wait for the document to read idle, as the other end-to-end tests do — the
/// client's cached listing need not have caught up with a fast stub yet.
async fn until_idle(home: &Path, url: &str, id: &str) {
    tokio::time::sleep(Duration::from_millis(200)).await;
    let deadline = Instant::now() + WAIT;
    loop {
        let doc = common::conversation_doc(home, url, id).await;
        if doc["state"].as_str() == Some("idle") {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the run never went idle within {}s: {}",
            WAIT.as_secs(),
            doc["state"]
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "a whole scenario end to end, in order"
)]
async fn an_overflowing_window_is_folded_inside_the_run() {
    let stub = Stub::default();
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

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
    .expect("the daemon boots");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let agent = client
        .create_agent("alice", Some("stub-model"), None)
        .await
        .expect("the agent");
    let id = agent.id;
    client.select(&id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // The first turn writes the history that will later overflow the window.
    client
        .send_chat(&id, &format!("{OLD} what did I tell you"), &[])
        .await
        .expect("the first turn is sent");
    wait_for("the first turn reached the stub", || {
        !stub.seen.lock().expect("stub lock poisoned").is_empty()
    })
    .await;
    until_idle(home.path(), &url, &id).await;
    assert!(
        !stub.seen.lock().expect("stub lock poisoned").is_empty(),
        "the first turn reached the stub"
    );

    // Sample the listing while the second run folds itself. No rest may show
    // up in between: the fold belongs to the run that is still answering.
    let sampled = Arc::new(Mutex::new(Vec::new()));
    let watching = Arc::new(AtomicBool::new(true));
    {
        let (sampled, watching) = (sampled.clone(), watching.clone());
        let client = client.clone();
        let id = id.clone();
        tokio::spawn(async move {
            let mut started = false;
            while watching.load(Ordering::SeqCst) {
                if let Ok(agent) = client.get_agent(&id).await {
                    let label = agent.state_label();
                    if label == "answering" {
                        started = true;
                    }
                    if started {
                        sampled
                            .lock()
                            .expect("sample lock poisoned")
                            .push(label.to_string());
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
    }

    client
        .send_chat(&id, &format!("{NEW} and again"), &[])
        .await
        .expect("the second turn is sent");
    wait_for("the stub served four requests", || {
        stub.seen.lock().expect("stub lock poisoned").len() >= 4
    })
    .await;
    // The last answer is held: the agent is still writing it.
    assert_eq!(
        client
            .get_agent(&id)
            .await
            .expect("the agent is listed")
            .state_label(),
        "answering"
    );

    stub.release.store(true, Ordering::SeqCst);
    watching.store(false, Ordering::SeqCst);
    until_idle(home.path(), &url, &id).await;

    let seen = stub.seen.lock().expect("stub lock poisoned").clone();
    assert_eq!(seen.len(), 4, "four requests, in order: {seen:?}");
    assert!(seen[0].contains(OLD), "the first turn is the old history");
    assert!(
        seen[1].contains(OLD) && !seen[1].contains(SUMMARY),
        "the second turn overflows: {}",
        seen[1]
    );
    assert!(
        seen[2].contains(COMPACTION_HEAD) && seen[2].contains(OLD),
        "the compacting request folds the overflowing list: {}",
        seen[2]
    );
    assert!(
        seen[3].contains(SUMMARY)
            && seen[3].contains(NEW)
            && seen[3].contains("answer one")
            && !seen[3].contains(OLD),
        "the run goes on with the hand-off and the tail it kept: {}",
        seen[3]
    );
    assert_eq!(
        stub.normal.load(Ordering::SeqCst),
        2,
        "exactly two normal turns were served"
    );

    // The fold wrote its own summary record, naming the record that held
    // `answer one` as the start of the tail the run went on with.
    let doc = common::conversation_doc(home.path(), &url, &id).await;
    assert_eq!(doc["state"], json!("idle"), "the run settled idle: {doc}");
    let entries = doc["entries"].as_array().expect("the entries");
    let answer_id = entries
        .iter()
        .find(|entry| common::blocks_text(&entry["blocks"]).contains("answer one"))
        .and_then(|entry| entry["id"].as_str())
        .expect("the record holding answer one");
    let fold = entries
        .iter()
        .find(|entry| {
            entry["prompt"]["kind"] == json!("compaction")
                && common::blocks_text(&entry["blocks"]).contains(SUMMARY)
        })
        .expect("the summary record");
    assert_eq!(
        fold["prompt"]["kept_from"],
        json!(answer_id),
        "the kept tail starts at the answer from before the fold: {fold}"
    );
    assert!(
        entries
            .iter()
            .any(|entry| common::blocks_text(&entry["blocks"]).contains("answer two")),
        "the held answer was written: {doc}"
    );

    let labels = sampled.lock().expect("sample lock poisoned");
    assert!(!labels.is_empty(), "the state was sampled");
    for rest in ["idle", "compacting", "failed", "interrupted"] {
        assert!(
            !labels.iter().any(|label| label == rest),
            "the run rested as {rest} while folding: {labels:?}"
        );
    }
}
