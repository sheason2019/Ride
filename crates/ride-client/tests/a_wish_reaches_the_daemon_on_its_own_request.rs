//! What a client wants said of its agent reaches the daemon, and the store
//! that carries it is not the document.
//!
//! Loro keeps the ephemeral store out of every export, so a wish — the run
//! stopped, the context summarised — cannot ride the document's path: it
//! takes a request of its own. What this holds is that the request is there
//! and that what it carries lands, which is proved by an effect only the
//! daemon can produce: a run stopped where nothing else would stop it.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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
use tokio::sync::watch;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(20);

/// The provider this test runs on: every reply is held open — one text
/// increment, then silence — until the test releases it, so a run reading one
/// stays busy as long as the test wants.
#[derive(Clone)]
struct Stub {
    replies: Arc<AtomicUsize>,
    released: watch::Sender<bool>,
}

async fn completions(
    State(stub): State<Stub>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let reply = stub.replies.fetch_add(1, Ordering::SeqCst);
    let mut released = stub.released.subscribe();
    let events = stream! {
        if reply == 0 {
            yield Ok(Event::default().data(text("working")));
            while !*released.borrow_and_update() {
                let _ = released.changed().await;
            }
            yield Ok(Event::default().data(text(" cut short")));
        } else {
            yield Ok(Event::default().data(text("answered")));
        }
        yield Ok(Event::default().data(finish("stop")));
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

fn text(delta: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": delta } }] }).to_string()
}

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": json!({}), "finish_reason": reason }] }).to_string()
}

/// Whether `records` name the interrupted stop: the notice only a run the
/// daemon settled writes.
fn has_interrupted(records: &Value) -> bool {
    records.as_array().into_iter().flatten().any(|record| {
        record["prompt"]["kind"] == json!("notice")
            && record["prompt"]["notice"] == json!("interrupted")
    })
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

/// A wish a client writes is one the daemon reads, and the proof is a run
/// stopped: the client writes `interrupted` on its own store, the store
/// travels on its own request, the daemon reads it as an import — somebody
/// else's write — and settles the run, which writes the notice only a
/// settled run leaves.
///
/// Nothing else stops this run: the provider holds its reply open until the
/// test releases it, and the test never does.
#[tokio::test]
async fn a_wish_a_client_writes_stops_the_run() {
    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
        released: watch::channel(false).0,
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
                    "models": { "stub-model": {} },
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

    let main = client
        .create_agent("main", None, None)
        .await
        .expect("the agent is created");

    let main_id = main.id.clone();
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // A message the agent answers, and a reply the provider holds open: from
    // here a run is in flight and only a stop ends it.
    client
        .send_chat(&main_id, "start", &[])
        .await
        .expect("the message is sent");
    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reaches the provider",
        WAIT,
    )
    .await;

    // The wish, and nothing else: no document write, no message, no request
    // of any other kind.
    client
        .interrupt(&main_id)
        .await
        .expect("the wish is written");

    let records = || {
        let client = client.clone();
        let main_id = main_id.clone();
        async move { client_records(&client, &main_id) }
    };
    wait_for(
        || async { has_interrupted(&records().await) },
        "the daemon settles the run the wish named",
        WAIT,
    )
    .await;
    assert!(
        !*stub.released.borrow(),
        "the reply was never released: only the wish ended the run"
    );
}

fn client_records(client: &DaemonClient, agent_id: &str) -> Value {
    client.select(agent_id);
    let held = client.conversation().borrow().clone();
    let Some(snapshot) = held else {
        return json!([]);
    };
    Value::Array(
        (0..snapshot.row_count as usize)
            .filter_map(|index| client.prompt_at(&snapshot.agent_id, index))
            .map(|row| match row.role {
                std_client::view::PromptRole::Notice
                    if row.parts.iter().any(|part| {
                        matches!(
                            part,
                            std_client::view::ChatPart::Notice(
                                std_client::view::NoticePart::Interrupted
                            )
                        )
                    }) =>
                {
                    json!({ "prompt": { "kind": "notice", "notice": "interrupted" } })
                }
                std_client::view::PromptRole::Assistant => {
                    let content: Vec<Value> = row
                        .parts
                        .iter()
                        .filter_map(|part| match part {
                            std_client::view::ChatPart::Content(c) => {
                                Some(json!({ "type": "text", "text": c.text }))
                            }
                            _ => None,
                        })
                        .collect();
                    json!({ "prompt": { "kind": "provider", "role": "assistant", "content": content } })
                }
                _ => json!({}),
            })
            .collect(),
    )
}

/// The wish a stop wrote must not outlive the message that comes after it:
/// one message, answered in one run. A stop leaves `interrupted` standing in
/// the document, and a late reader of it — the state's own subscriber, or the
/// stop's write-back arriving after the next run began — would end that run
/// before it answers, which is the message the user has to send twice.
///
/// What this holds: the first run is stopped mid-flight, and the very next
/// message is answered by its own run, with no second message to clear the
/// way.
#[tokio::test]
async fn the_message_after_a_stopped_run_is_answered_by_one_run_of_its_own() {
    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
        released: watch::channel(false).0,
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
                    "models": { "stub-model": {} },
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

    let main = client
        .create_agent("main", None, None)
        .await
        .expect("the agent is created");

    let main_id = main.id.clone();
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // A held run, stopped by a wish, settles as interrupted.
    client
        .send_chat(&main_id, "start", &[])
        .await
        .expect("the message is sent");
    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reaches the provider",
        WAIT,
    )
    .await;
    client
        .interrupt(&main_id)
        .await
        .expect("the wish is written");
    let records = || {
        let client = client.clone();
        let main_id = main_id.clone();
        async move { client_records(&client, &main_id) }
    };
    wait_for(
        || async { has_interrupted(&records().await) },
        "the run the wish named settles",
        WAIT,
    )
    .await;

    // The next message: answered by its own run, with no second message to
    // clear the way.
    client
        .send_chat(&main_id, "after the stop", &[])
        .await
        .expect("the message is sent");
    wait_for(
        || async {
            records()
                .await
                .as_array()
                .into_iter()
                .flatten()
                .any(|record| {
                    let prompt = &record["prompt"];
                    prompt["kind"] == json!("provider")
                        && prompt["role"] == json!("assistant")
                        && prompt_content_says(prompt, "answered")
                })
        },
        "the message after the stop is answered",
        WAIT,
    )
    .await;
    assert_eq!(
        stub.replies.load(Ordering::SeqCst),
        2,
        "no third call: the answer stands, nothing restarts it"
    );
}

/// Whether `prompt`'s words contain `said`.
fn prompt_content_says(prompt: &Value, said: &str) -> bool {
    prompt["content"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|block| {
            block["type"] == json!("text")
                && block["text"]
                    .as_str()
                    .is_some_and(|text| text.contains(said))
        })
}
