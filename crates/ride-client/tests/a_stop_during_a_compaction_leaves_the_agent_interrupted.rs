//! A person's stop reaches a fold by the run's id, not by the agent's: the
//! `/compact` the driver sent to the agent module is cancelled by the same
//! interrupt that stops a turn. The stub holds the summary open, so the stop
//! lands while the fold is still waiting; the answer that arrives afterwards
//! is ignored and must not write a compaction the person already cancelled.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

/// The stub answers turns at once and holds the one compaction answer behind
/// a flag, saying so in another flag the test can wait on.
#[derive(Clone)]
struct Stub {
    normal: Arc<AtomicUsize>,
    compacts: Arc<AtomicUsize>,
    holding: Arc<AtomicBool>,
    release: tokio::sync::watch::Sender<bool>,
}

async fn completions(
    State(stub): State<Stub>,
    body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let compacting = last_user_text(&request).starts_with(COMPACTION_HEAD);
    if compacting {
        stub.compacts.fetch_add(1, Ordering::SeqCst);
        stub.holding.store(true, Ordering::SeqCst);
    }
    let n = if compacting {
        0
    } else {
        stub.normal.fetch_add(1, Ordering::SeqCst) + 1
    };
    let mut release = stub.release.subscribe();
    Sse::new(stream! {
        if compacting {
            while !*release.borrow_and_update() {
                let _ = release.changed().await;
            }
            yield Ok(Event::default().data(text("SUMMARY-MARKER the held hand-off")));
        } else {
            yield Ok(Event::default().data(text(format!("answer {n}"))));
        }
        yield Ok(Event::default().data(finish("stop")));
        yield Ok(Event::default().data("[DONE]"));
    })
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

fn text(delta: impl AsRef<str>) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": delta.as_ref() } }] }).to_string()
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

/// What the document says the agent is doing, read from the daemon itself —
/// the client's cached listing need not have caught up with a fast stub.
async fn state_of(home: &Path, url: &str, id: &str) -> Option<String> {
    common::conversation_doc(home, url, id).await["state"]
        .as_str()
        .map(str::to_string)
}

async fn wait_for_state(home: &Path, url: &str, id: &str, want: &str, what: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let state = state_of(home, url, id).await;
        if state.as_deref() == Some(want) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what} never happened within {}s: {state:?}",
            WAIT.as_secs()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The client's interrupt writes the state itself, so the state alone cannot
/// say the daemon heard the stop: the interrupted notice is the agent's own
/// settling of the fold, and it only appears once the cancel reached it.
async fn wait_for_interruption(home: &Path, url: &str, id: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let doc = common::conversation_doc(home, url, id).await;
        let settled = doc["state"].as_str() == Some("interrupted")
            && doc["entries"].as_array().is_some_and(|entries| {
                entries.iter().any(|entry| {
                    entry["prompt"]["kind"] == json!("notice")
                        && entry["prompt"]["notice"] == json!("interrupted")
                })
            });
        if settled {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the stopped fold leaves the agent interrupted never happened within {}s: {doc}",
            WAIT.as_secs()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "a whole scenario end to end, in order"
)]
async fn a_stop_during_a_compaction_leaves_the_agent_interrupted() {
    let stub = Stub {
        normal: Arc::new(AtomicUsize::new(0)),
        compacts: Arc::new(AtomicUsize::new(0)),
        holding: Arc::new(AtomicBool::new(false)),
        release: tokio::sync::watch::channel(false).0,
    };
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

    // One turn, settled before the fold, so there is a history to compact.
    client
        .send_chat(&id, TURN_ONE, &[])
        .await
        .expect("the turn is sent");
    wait_for("the turn reached the stub", || {
        stub.normal.load(Ordering::SeqCst) >= 1
    })
    .await;
    wait_for_state(home.path(), &url, &id, "idle", "the turn settled").await;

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
    wait_for("the stub is holding the compaction answer", || {
        stub.holding.load(Ordering::SeqCst)
    })
    .await;
    wait_for_state(home.path(), &url, &id, "compacting", "the fold started").await;

    client.interrupt(&id).await.expect("the stop is sent");
    // Still holding: only the run's cancel key can end this fold.
    wait_for_interruption(home.path(), &url, &id).await;

    // The cancelled fold dropped its receiver; `send_replace` releases the
    // held answer even when nobody is left to read it.
    stub.release.send_replace(true);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        state_of(home.path(), &url, &id).await.as_deref(),
        Some("interrupted"),
        "the held summary must not undo the person's stop"
    );
    let doc = common::conversation_doc(home.path(), &url, &id).await;
    let entries = doc["entries"].as_array().expect("the entries");
    assert!(
        !entries
            .iter()
            .any(|entry| entry["prompt"]["kind"] == json!("compaction")),
        "a cancelled fold wrote no summary: {doc}"
    );
    assert_eq!(
        stub.compacts.load(Ordering::SeqCst),
        1,
        "exactly one fold was asked for"
    );
}
