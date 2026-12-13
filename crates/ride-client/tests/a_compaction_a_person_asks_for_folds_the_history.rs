//! A person's `/compact` folds the history they can see, and the hand-off the
//! model writes is what the very next turn reads. How much of the tail a fold
//! keeps verbatim is a decision of the loop over prompts, so it is only proved
//! by asking a real daemon to compact a real conversation and then speaking to
//! it again: the first turn's words must be gone, the second turn's must still
//! be there, and the summary the model wrote must lead the next request.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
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

const TURN_ONE: &str = "TURN-ONE-MARKER please remember this first turn";
const TURN_TWO: &str = "TURN-TWO-MARKER please remember this second turn";
const AFTER: &str = "after the fold, what was said?";

/// The stub keeps every request it serves, so the test can read what the loop
/// sent before and after the fold.
#[derive(Clone, Default)]
struct Stub {
    /// Normal turns answered so far, for `answer one`, `answer two`, ...
    normal: Arc<AtomicUsize>,
    /// Compaction requests served so far.
    compacts: Arc<AtomicUsize>,
    /// Every request's messages, joined, in the order the stub served them.
    seen: Arc<Mutex<Vec<String>>>,
}

async fn completions(
    State(stub): State<Stub>,
    body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let all = all_text(&request);
    let last = last_user_text(&request);
    stub.seen.lock().expect("stub lock poisoned").push(all);

    let answer = if last.starts_with(COMPACTION_HEAD) {
        stub.compacts.fetch_add(1, Ordering::SeqCst);
        "SUMMARY-MARKER the hand-off keeps the essential work".to_string()
    } else {
        let n = stub.normal.fetch_add(1, Ordering::SeqCst) + 1;
        format!("answer {}", ["one", "two", "three", "more"][(n - 1).min(3)])
    };
    // A few deltas, so the answer is streamed the way a turn's is.
    let parts: Vec<String> = answer.split_inclusive(' ').map(str::to_string).collect();
    let events = stream! {
        for part in parts {
            yield Ok(Event::default().data(
                json!({ "choices": [{ "index": 0, "delta": { "content": part } }] }).to_string(),
            ));
        }
        yield Ok(Event::default().data(finish("stop")));
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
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

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }] }).to_string()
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
    // The stub has already answered by the time the caller gets here; give the
    // run a moment to settle its document before reading the state.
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
async fn a_compaction_a_person_asks_for_folds_the_history() {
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

    // Two turns, each settled before the next: they are what the fold sees.
    client
        .send_chat(&id, TURN_ONE, &[])
        .await
        .expect("the first turn is sent");
    wait_for("the first turn reached the stub", || {
        !stub.seen.lock().expect("stub lock poisoned").is_empty()
    })
    .await;
    until_idle(home.path(), &url, &id).await;
    client
        .send_chat(&id, TURN_TWO, &[])
        .await
        .expect("the second turn is sent");
    wait_for("the second turn reached the stub", || {
        stub.seen.lock().expect("stub lock poisoned").len() >= 2
    })
    .await;
    until_idle(home.path(), &url, &id).await;
    {
        let seen = stub.seen.lock().expect("stub lock poisoned");
        assert_eq!(seen.len(), 2, "one request per turn: {seen:?}");
        assert!(seen[0].contains("TURN-ONE-MARKER"));
        assert!(seen[1].contains("TURN-TWO-MARKER"));
    }

    // `/compact` is a write into the client's own copy of the document, and
    // the daemon has just written `idle` into the same field. The test saw
    // that on its own socket; the client's copy may not have applied it yet,
    // and two writes that never saw each other are decided by timestamp —
    // the wish can simply lose. Give the copy time to catch up.
    tokio::time::sleep(Duration::from_millis(150)).await;
    client
        .run_slash(&id, "/compact")
        .await
        .expect("the compaction is asked for");
    wait_for("the stub served one compaction request", || {
        stub.compacts.load(Ordering::SeqCst) >= 1
    })
    .await;
    until_idle(home.path(), &url, &id).await;

    {
        let seen = stub.seen.lock().expect("stub lock poisoned");
        let compaction = seen.last().expect("the compaction request");
        assert!(
            compaction.contains("TURN-ONE-MARKER"),
            "the fast path summarised the whole context: {compaction}"
        );
        assert!(compaction.contains("TURN-TWO-MARKER"));
        assert!(compaction.contains(COMPACTION_HEAD));
    }

    // The hand-off is a compaction record in the document, not an ordinary
    // message the next turn would read as a fresh instruction.
    let doc = common::conversation_doc(home.path(), &url, &id).await;
    let entries = doc["entries"].as_array().expect("the entries");
    assert!(
        entries.iter().any(|entry| {
            entry["prompt"]["kind"] == json!("compaction")
                && common::blocks_text(&entry["blocks"]).contains("SUMMARY-MARKER")
        }),
        "a compaction holding the hand-off was written: {doc}"
    );

    // A third turn: the summary leads, the recent turn stays verbatim, and the
    // turn the fold replaced is gone from what the model sees.
    client
        .send_chat(&id, AFTER, &[])
        .await
        .expect("the third turn is sent");
    wait_for("the third turn reached the stub", || {
        stub.seen.lock().expect("stub lock poisoned").len() >= 4
    })
    .await;
    until_idle(home.path(), &url, &id).await;

    let seen = stub.seen.lock().expect("stub lock poisoned");
    let third = seen.last().expect("the third turn's request");
    assert!(
        third.contains("SUMMARY-MARKER"),
        "the hand-off leads the context: {third}"
    );
    assert!(
        third.contains("TURN-TWO-MARKER"),
        "the kept tail is verbatim: {third}"
    );
    assert!(
        !third.contains("TURN-ONE-MARKER"),
        "the folded prefix is gone: {third}"
    );
    assert_eq!(
        stub.compacts.load(Ordering::SeqCst),
        1,
        "exactly one fold was asked for"
    );
    assert_eq!(
        stub.normal.load(Ordering::SeqCst),
        3,
        "exactly three normal turns were served"
    );
}
