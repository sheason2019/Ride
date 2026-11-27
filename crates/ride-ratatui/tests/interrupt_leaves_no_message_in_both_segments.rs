//! Whether a message the daemon took in around an interrupt ends up in both
//! segments of a client's chat: the inbox its copy still holds and the
//! records its take-in wrote. One message in both is the duplicate a screen
//! draws twice.
//!
//! The reported order is: message, the interrupted notice, the same message
//! again, then a second message shown twice the same way. The flow this test
//! runs is the one behind it: an agent busy on a reply that never ends, two
//! messages appended and consumed while it is busy (handed over under their own
//! ids, their entries marked taken), the interrupt that stops the run and
//! leaves the inbox alone, and the message sent afterwards whose send starts
//! the run that takes the held messages in. From there a client's copy should
//! converge: every take-in removes its entry from the document, and the
//! removal rides the stream the screen watches. What this test watches is
//! that copy — its inbox and its records, the two segments a screen joins —
//! after everything has settled.

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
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
use ride_ratatui::engine::DaemonClient;
use ride_ratatui::engine::view::{AgentView, MessageDraft};
use serde_json::{Value, json};
use tokio::sync::watch;

mod common;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(20);

/// How long the client's copy gets to drop what a take-in removed.
const SETTLE: Duration = Duration::from_secs(10);

/// The provider this test runs on: the first reply it serves is held open —
/// one text increment, then silence — until the test releases it, so a run
/// reading one stays busy as long as the test wants. Every reply after that
/// ends at once, so the run that follows the interrupt rolls through the
/// messages it takes in and settles. How many replies were asked for is
/// counted, for the test to wait on.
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
            yield Ok(Event::default().data(finish("stop")));
        } else {
            yield Ok(Event::default().data(text("done")));
            yield Ok(Event::default().data(finish("stop")));
        }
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

/// The words of one text-only content list.
fn words(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == json!("text"))
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The user prompts the records hold, oldest first.
fn user_words(records: &Value) -> Vec<String> {
    records
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|record| {
            let prompt = &record["prompt"];
            (prompt["kind"] == json!("provider") && prompt["role"] == json!("user"))
                .then(|| words(&prompt["content"]))
        })
        .collect()
}

/// Whether `records` name the interrupted stop.
fn has_interrupted(records: &Value) -> bool {
    records.as_array().into_iter().flatten().any(|record| {
        record["prompt"]["kind"] == json!("notice")
            && record["prompt"]["notice"] == json!("interrupted")
    })
}

/// Reads the whole conversation document of `agent_id` from its daemon.
async fn read_doc(home: &Path, url: &str, agent_id: &str) -> Value {
    common::conversation_doc(home, url, agent_id).await
}

/// The conversation the daemon holds right now, read whole by a pull a
/// client of its own makes: the entries its inbox lists, with their taken
/// marks, and the words of the user prompts its records hold.
async fn daemon_view(home: &Path, url: &str, agent_id: &str) -> (Vec<(String, bool)>, Vec<String>) {
    let doc = read_doc(home, url, agent_id).await;
    let inbox = doc["inbox_entries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            (
                entry["id"].as_str().unwrap_or_default().to_string(),
                entry["taken"].as_bool().unwrap_or(false),
            )
        })
        .collect();
    (inbox, user_words(&doc["entries"]))
}

/// The prompt lines the client's copy of the inbox lists, oldest first.
fn pending_words(lines: &[MessageDraft]) -> Vec<String> {
    lines.iter().map(|line| line.text.clone()).collect()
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

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "a whole scenario end to end, in order"
)]
async fn an_interrupt_leaves_no_consumed_message_in_both_segments() {
    // The provider: replies scripted above, on an address of its own.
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

    // The daemon: a workspace of its own whose only model is the stub.
    let home = tempfile::tempdir().unwrap();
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

    // The user's agent, read into this client's own copy of the document,
    // and selected, so the stream a screen watches keeps that copy current.
    let main: AgentView = client
        .create_agent("main", None, None)
        .await
        .expect("the agent is created");
    let main_id = main.id.clone();
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // The records the client's copy holds, read from the document it stands
    // on.
    let records = |client: &DaemonClient, main: &str| {
        let client = client.clone();
        let main = main.to_string();
        async move {
            client.select(&main);
            let held = client.conversation().borrow().clone();
            let Some(snapshot) = held else {
                return json!([]);
            };
            let entries: Vec<Value> = (0..snapshot.row_count as usize)
                .filter_map(|index| client.prompt_at(&snapshot.agent_id, index))
                .map(|row| match row.role {
                    ride_ratatui::engine::view::PromptRole::Notice
                        if row.parts.iter().any(|part| {
                            matches!(
                                part,
                                ride_ratatui::engine::view::ChatPart::Notice(
                                    ride_ratatui::engine::view::NoticePart::Interrupted
                                )
                            )
                        }) =>
                    {
                        json!({ "prompt": { "kind": "notice", "notice": "interrupted" } })
                    }
                    ride_ratatui::engine::view::PromptRole::User => {
                        let text = row
                            .parts
                            .iter()
                            .filter_map(|part| match part {
                                ride_ratatui::engine::view::ChatPart::Content(content) => {
                                    Some(content.text.as_str())
                                }
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        json!({
                            "prompt": {
                                "kind": "provider",
                                "role": "user",
                                "content": [{ "type": "text", "text": text }],
                            }
                        })
                    }
                    _ => json!({}),
                })
                .collect();
            Value::Array(entries)
        }
    };
    // The words the client's copy of the inbox lists.
    let pending = |client: &DaemonClient, main: &str| {
        let client = client.clone();
        let main = main.to_string();
        async move {
            client.select(&main);
            let held = client.conversation().borrow().clone();
            pending_words(
                held.as_ref()
                    .map(|snapshot| snapshot.inbox.as_slice())
                    .unwrap_or(&[]),
            )
        }
    };
    // The document the daemon holds, read whole each time.
    let held = |home: &Path, url: &str, main: &str| {
        let home = home.to_path_buf();
        let url = url.to_string();
        let main = main.to_string();
        async move { daemon_view(&home, &url, &main).await }
    };

    // A run starts and settles on the held reply: busy until the test says.
    client
        .send_chat(&main_id, "kick off", &[])
        .await
        .expect("the message is appended");
    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reached the stub",
        WAIT,
    )
    .await;

    // Two messages while the run is busy. Each is consumed: the run holds
    // both, and neither waits in the document's inbox any more — a take-in
    // that lands as it goes is taken out where it lands, so no entry stays
    // behind carrying a taken mark. What the test watches is what that
    // leaves: a client's copy converging on the same thing.
    for words in ["first", "second"] {
        client
            .send_chat(&main_id, words, &[])
            .await
            .expect("the message is appended");
    }
    wait_for(
        || {
            let held = held(home.path(), &url, &main_id);
            async move {
                let (inbox, _) = held.await;
                inbox.len() == 2 && inbox.iter().all(|(_, taken)| *taken)
            }
        },
        "both messages were consumed and marked",
        WAIT,
    )
    .await;

    // The stop, the way a client sends it: an action in the document. That a
    // run was in flight is what the status says it settled from.
    client
        .interrupt(&main_id)
        .await
        .expect("the interrupt is asked for");
    wait_for(
        || {
            let client = client.clone();
            let main_id = main_id.clone();
            async move {
                client
                    .get_agent(&main_id)
                    .await
                    .is_ok_and(|agent| agent.state_label() == "interrupted")
            }
        },
        "the stop settles",
        WAIT,
    )
    .await;

    // What the stop wrote reached this client's copy: the notice stands
    // among the records the screen lists.
    wait_for(
        || {
            let records = records(&client, &main_id);
            async move { has_interrupted(&records.await) }
        },
        "the interrupted notice reached the client's copy",
        WAIT,
    )
    .await;

    // The message sent after the stop. Its send starts the run again, and
    // that run takes in what waited: "first" and "second" among it.
    client
        .send_chat(&main_id, "third", &[])
        .await
        .expect("the message is appended");
    wait_for(
        || {
            let records = records(&client, &main_id);
            async move {
                let said = user_words(&records.await);
                ["first", "second", "third"]
                    .iter()
                    .all(|one| said.iter().any(|said| said.contains(one)))
            }
        },
        "every message stands among the records of the client's copy",
        WAIT,
    )
    .await;

    // The verdict: a take-in removes its entry from the document, and the
    // removal rides the stream. When both segments hold one message, a
    // screen draws it twice — what this waits never to see.
    let deadline = Instant::now() + SETTLE;
    let duplicate = loop {
        let lines = pending(&client, &main_id).await;
        let left: Vec<String> = ["first", "second", "third"]
            .iter()
            .filter(|one| lines.iter().any(|said| said.contains(*one)))
            .map(|one| one.to_string())
            .collect();
        if left.is_empty() {
            break None;
        }
        if Instant::now() >= deadline {
            let (_, records) = held(home.path(), &url, &main_id).await;
            let in_records: Vec<String> = ["first", "second", "third"]
                .iter()
                .filter(|one| records.iter().any(|said| said.contains(*one)))
                .map(|one| one.to_string())
                .collect();
            break Some((left, in_records));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        duplicate.is_none(),
        "a message the records hold still waits in the client's inbox — both segments hold it: {duplicate:?}"
    );

    // And the document the daemon holds agrees: no entry left behind.
    let (inbox, _) = held(home.path(), &url, &main_id).await;
    assert!(inbox.is_empty(), "the daemon's inbox still holds {inbox:?}");
}
