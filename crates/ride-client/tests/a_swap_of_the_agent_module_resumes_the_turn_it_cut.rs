//! Swapping the agent module alone, while a run and a compaction wait on it,
//! cuts both turns — and this workspace, still mounted and owning both
//! documents, resumes them itself. The kernel gives the retired module sixty
//! seconds to finish the calls inside it; only when that drain runs out does
//! the module's teardown detach the still-waiting turns, which is why this
//! test takes about a minute. The stub holds both replies past that minute:
//! a turn that ended inside it would simply be finished by the old instance,
//! and there would be nothing left for this one to resume.
//!
//! What has to hold at the end: both turns ran on the replacement, the run's
//! first delta and the compaction's summary are both in the documents, and
//! neither turn was settled as a failure. The wasm under test is this
//! checkout's own build (`target/wasm32-wasip2/release/`), read fresh.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_stream::stream;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_kernel::RidePaths;
use ride_kernel::host::{HostedWasmServer, serve_wasm_daemon};
use serde_json::{Value, json};
use std_client::DaemonClient;

mod common;

#[path = "common/wasm_engine.rs"]
mod wasm_engine;

#[path = "common/swap.rs"]
mod swap;

/// How long the ordinary waits may take before they are called stuck.
const WITHIN: Duration = Duration::from_secs(30);
/// The drain outlasts the kernel's sixty-second allowance for the retired
/// module, so the resume bound has to be longer than that.
const RESUME_WITHIN: Duration = Duration::from_secs(100);

/// The first words the loop appends to a compaction request, from `prompts::COMPACTION`.
const COMPACTION_HEAD: &str = "停在这里，为下一轮 LLM 写一份";

/// Shortens the grace a repaired turn waits, for every test in this binary.
fn shorten_the_grace() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: set once for the whole binary, before any daemon is built,
        // and never written again.
        unsafe { std::env::set_var("RIDE_RECOVERY_DELAY_MS", "100") };
    });
}

fn provider_config(provider: SocketAddr) -> Value {
    json!({
        "providers": {
            "stub": {
                "apiType": "openai_chat_complete",
                "base_url": format!("http://{provider}"),
                "api_key": "stub",
                "authHeader": "x_api_key",
                "models": { "stub-model": {} },
            }
        }
    })
}

/// Boot a daemon on `home` from this checkout's fresh wasm.
async fn start(home: &Path, provider: SocketAddr) -> HostedWasmServer {
    let config = provider_config(provider);
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.json"),
        serde_json::to_string_pretty(&config).unwrap(),
    )
    .unwrap();
    let config_json = json!({
        "home": home,
        "bind": "127.0.0.1",
        "port": 0,
        "config": config,
    })
    .to_string();
    serve_wasm_daemon(
        Some(&wasm_engine::engine_dir()),
        Some(&config_json),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("the daemon boots on this checkout's wasm")
}

async fn version(client: &DaemonClient) -> Value {
    client
        .version()
        .await
        .expect("the daemon answers its version request")
}

/// The stub counts every request, the compactions, and agent A's turns, and
/// says in one flag that it is holding the compaction reply for the retired
/// module to let go. `release` is what the test uses to end both holds at the
/// end.
#[derive(Clone)]
struct Stub {
    served: Arc<AtomicUsize>,
    compacts: Arc<AtomicUsize>,
    turns_a: Arc<AtomicUsize>,
    holding_compact: Arc<AtomicBool>,
    release: tokio::sync::watch::Sender<bool>,
}

async fn completions(
    State(stub): State<Stub>,
    body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    stub.served.fetch_add(1, Ordering::SeqCst);
    let compacting = last_user_text(&request).starts_with(COMPACTION_HEAD);
    let whole = request_text(&request);
    let is_a = whole.contains("MARKER-A");
    let is_b = whole.contains("MARKER-B");
    let first_compact = compacting && stub.compacts.fetch_add(1, Ordering::SeqCst) == 0;
    let first_a = is_a && stub.turns_a.fetch_add(1, Ordering::SeqCst) == 0;

    let mut release = stub.release.subscribe();
    let holding_compact = stub.holding_compact.clone();
    Sse::new(stream! {
        if first_compact {
            holding_compact.store(true, Ordering::SeqCst);
            while !*release.borrow_and_update() {
                let _ = release.changed().await;
            }
            yield Ok(Event::default().data(text("SUMMARY-MARKER the hand-off")));
        } else if compacting {
            yield Ok(Event::default().data(text("SUMMARY-MARKER the hand-off")));
        } else if first_a {
            yield Ok(Event::default().data(text("before the swap ")));
            while !*release.borrow_and_update() {
                let _ = release.changed().await;
            }
        } else if is_a {
            yield Ok(Event::default().data(text("resumed and done")));
        } else if is_b {
            yield Ok(Event::default().data(text("history for b")));
        } else {
            yield Ok(Event::default().data(text("unexpected")));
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
        .map(message_text)
        .unwrap_or_default()
}

/// Every message's text, joined: what the stub reads for the markers.
fn request_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|message| {
            let text = message_text(message);
            (!text.is_empty()).then_some(text)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn message_text(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn text(delta: impl AsRef<str>) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": delta.as_ref() } }] }).to_string()
}

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": json!({}), "finish_reason": reason }] }).to_string()
}

async fn wait_for(what: &str, mut probe: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WITHIN;
    while !probe() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The document as the daemon holds it, not the client's cached copy.
async fn doc(home: &Path, url: &str, id: &str) -> Value {
    common::conversation_doc(home, url, id).await
}

/// Whether a document holds a failed notice nobody should have written.
fn holds_failed(doc: &Value) -> bool {
    doc["entries"].as_array().is_some_and(|entries| {
        entries.iter().any(|entry| {
            entry["prompt"]["kind"] == json!("notice")
                && entry["prompt"]["notice"] == json!("failed")
        })
    })
}

#[tokio::test(flavor = "multi_thread")]
#[allow(
    clippy::too_many_lines,
    reason = "a whole scenario end to end, in order"
)]
async fn a_swap_of_the_agent_module_resumes_the_turn_it_cut() {
    shorten_the_grace();
    let stub = Stub {
        served: Arc::new(AtomicUsize::new(0)),
        compacts: Arc::new(AtomicUsize::new(0)),
        turns_a: Arc::new(AtomicUsize::new(0)),
        holding_compact: Arc::new(AtomicBool::new(false)),
        release: tokio::sync::watch::channel(false).0,
    };
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path(), provider).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let a = client
        .create_agent("alice", Some("stub-model"), None)
        .await
        .expect("agent A")
        .id;
    let b = client
        .create_agent("bob", Some("stub-model"), None)
        .await
        .expect("agent B")
        .id;
    // A stream subscribes the agent on the daemon, which is what opens its
    // runtime — and with it the watch that takes its inbox in.
    client.select(&b);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // B's ordinary turn, settled before the fold so there is a history to compact.
    client
        .send_chat(&b, "MARKER-B remember this", &[])
        .await
        .expect("B's turn is sent");
    wait_for("B's turn reached the stub", || {
        stub.served.load(Ordering::SeqCst) >= 1
    })
    .await;
    let deadline = tokio::time::Instant::now() + WITHIN;
    while doc(home.path(), &url, &b).await["state"] != json!("idle") {
        assert!(
            tokio::time::Instant::now() < deadline,
            "B's turn never settled"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // `/compact` is a write into the client's own copy of the document, and
    // the daemon has just written `idle` into the same field. The test saw
    // that on its own socket; the client's copy may not have applied it yet,
    // and two writes that never saw each other are decided by timestamp —
    // the wish can simply lose. Give the copy time to catch up.
    tokio::time::sleep(Duration::from_millis(150)).await;

    // B's compaction, held open by the stub so it is still in flight when the
    // agent module is swapped.
    client
        .run_slash(&b, "/compact")
        .await
        .expect("the compaction is asked for");
    wait_for("the stub is holding the compaction", || {
        stub.holding_compact.load(Ordering::SeqCst)
    })
    .await;
    let deadline = tokio::time::Instant::now() + WITHIN;
    while doc(home.path(), &url, &b).await["state"] != json!("compacting") {
        assert!(
            tokio::time::Instant::now() < deadline,
            "B's document never said compacting"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // A's run, cut off after one delta; the delta stands in A's document.
    client.select(&a);
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .send_chat(&a, "MARKER-A first words", &[])
        .await
        .expect("A's turn is sent");
    let deadline = tokio::time::Instant::now() + WITHIN;
    loop {
        let held = serde_json::to_string(&doc(home.path(), &url, &a).await["entries"])
            .unwrap_or_default()
            .contains("before the swap");
        if held {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "A's delta never reached its document"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Swap the agent module alone. The table entry moves and the call returns
    // at once; the old instance retires in the background.
    hosted
        .orchestrator
        .swap_module(
            "ride-std-agent",
            swap::replacement(home.path(), "ride-std-agent"),
        )
        .await
        .expect("the agent module swap succeeds");

    // Both turns are detached when the old module's drain runs out, then
    // resumed here under the same breaker a restart uses. Wait for both to
    // come back to rest with their resumed words written.
    let deadline = tokio::time::Instant::now() + RESUME_WITHIN;
    let (a_doc, b_doc) = loop {
        let a_doc = doc(home.path(), &url, &a).await;
        let b_doc = doc(home.path(), &url, &b).await;
        let a_done = a_doc["state"] == json!("idle")
            && serde_json::to_string(&a_doc["entries"])
                .unwrap_or_default()
                .contains("resumed and done");
        let b_done = b_doc["state"] == json!("idle")
            && b_doc["entries"].as_array().is_some_and(|entries| {
                entries.iter().any(|entry| {
                    entry["prompt"]["kind"] == json!("compaction")
                        && common::blocks_text(&entry["blocks"]).contains("SUMMARY-MARKER")
                })
            });
        if a_done && b_done {
            break (a_doc, b_doc);
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the detached turns were not resumed: A state={}, B state={}",
            a_doc["state"],
            b_doc["state"]
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    // Five requests: B's turn, its held and resumed compactions, and A's held
    // and resumed turns.
    assert_eq!(
        stub.served.load(Ordering::SeqCst),
        5,
        "exactly five requests"
    );
    assert_eq!(
        stub.compacts.load(Ordering::SeqCst),
        2,
        "two compactions, one cut and one resumed"
    );
    assert_eq!(
        stub.turns_a.load(Ordering::SeqCst),
        2,
        "two of A's turns, one cut and one resumed"
    );
    assert!(
        serde_json::to_string(&a_doc["entries"])
            .unwrap_or_default()
            .contains("before the swap"),
        "the run's first delta still stands"
    );
    assert!(!holds_failed(&a_doc), "A's turn was not settled as failed");
    assert!(!holds_failed(&b_doc), "B's fold was not settled as failed");
    assert_eq!(client.get_agent(&a).await.expect("A is served").id, a);
    assert_eq!(client.get_agent(&b).await.expect("B is served").id, b);
    assert!(
        version(&client).await["mounted"]
            .as_array()
            .is_some_and(|mounted| mounted
                .iter()
                .any(|name| name.as_str() == Some("ride-std-agent"))),
        "the replacement agent module is mounted"
    );

    // Release the held replies so the stub's tasks do not outlive the test.
    stub.release.send_replace(true);
}
