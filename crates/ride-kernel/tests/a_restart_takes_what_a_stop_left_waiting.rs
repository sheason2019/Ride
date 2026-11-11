//! Whether a message a stop left waiting ends up among the records a restart
//! reads, or waits forever behind a mark nothing will clear.
//!
//! The flow this test runs is the one behind it: an agent busy on a reply
//! that never ends, one message appended and consumed while it is busy
//! (handed over under its own id, its entry marked taken), and the daemon
//! that stops there — the take-in gone with it, the mark on the entry
//! older than the restart. A restart reads each inbox as it stands, so what
//! a stop left waiting is taken in then: the marks the take-in never cleared
//! go back to
//! be sent, and the next pass takes the messages in. What this test watches
//! is the conversation after the restart has settled — the records and the
//! inbox the daemon holds.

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
use ride_kernel::{AgentView, Daemon, DaemonClient, DaemonConfig, RidePaths};
use serde_json::{Value, json};
use tokio::sync::watch;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(20);

/// The provider this test runs on: the first reply it serves is held open —
/// one text increment, then silence — so a run reading one stays busy as
/// long as the test wants. Every reply after that ends at once, so the run
/// the restart starts rolls through the messages it takes in and settles.
/// How many replies were asked for is counted, for the test to wait on.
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

/// The conversation the daemon holds right now, read whole by a pull a
/// client of its own makes: the entries its inbox lists, with their taken
/// marks, and the words of the user prompts its records hold.
async fn daemon_view(
    home: &std::path::Path,
    url: &str,
    agent_id: &str,
) -> (Vec<(String, bool)>, Vec<String>) {
    use futures::StreamExt;
    let reader = DaemonClient::with_files(RidePaths::new(home.to_path_buf()), url.to_string());
    let mut opening = reader.prompts_stream(agent_id);
    while let Some(Ok(frame)) = opening.next().await {
        match frame["type"].as_str() {
            Some("update") => {
                reader
                    .prompts_apply(agent_id, frame["update"].as_str().unwrap_or_default())
                    .await
                    .expect("the update applies");
            }
            Some("ready") => break,
            _ => {}
        }
    }
    let view = reader
        .command_json(json!({ "type": "inspect_doc", "agent_id": agent_id }))
        .await
        .expect("the document opens");
    let inbox: Vec<(String, bool)> = view["inbox_entries"]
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
    (inbox, user_words(&view["entries"]))
}

/// The user prompts the client's own copy of the document holds.
async fn copy_words(client: &DaemonClient, agent_id: &str) -> Vec<String> {
    let view = client
        .command_json(json!({ "type": "inspect_doc", "agent_id": agent_id }))
        .await
        .expect("the document opens");
    user_words(&view["entries"])
}

async fn wait_for<F, Fut>(mut check: F, what: &str, within: Duration)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + within;
    while !check().await {
        if Instant::now() >= deadline {
            panic!("never {what}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_restart_takes_what_a_stop_left_waiting() {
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
    let daemon_config = || DaemonConfig {
        home: home.path().to_path_buf(),
        config: json!({
            "providers": {
                "stub": {
                    "apiType": "openai_chat_complete",
                    "base_url": format!("http://{provider_addr}"),
                    "api_key": "stub",
                    "authHeader": "x_api_key",
                    "models": { "stub-model": {} },
                }
            }
        }),
        port: 0,
        ..DaemonConfig::default()
    };
    let daemon = Daemon::new(daemon_config())
        .await
        .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    // The user's agent, read into this client's own copy of the document,
    // and selected, so the stream a screen watches keeps that copy current.
    let main = client
        .command_json(json!({ "type": "create_agent", "name": "main" }))
        .await
        .expect("the agent is created");
    let main: AgentView =
        serde_json::from_value(main["view"].clone()).expect("the agent view decodes");
    let main_id = main.id.clone();
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // The document the daemon holds, read whole each time.
    let held = |home: &std::path::Path, url: &str, main: &str| {
        let home = home.to_path_buf();
        let url = url.to_string();
        let main = main.to_string();
        async move { daemon_view(&home, &url, &main).await }
    };

    // A run starts and settles on the held reply: busy until the test says.
    client
        .command_json(json!({ "type": "chat", "agent_id": main_id, "text": "kick off" }))
        .await
        .expect("the message is appended");
    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reached the stub",
        WAIT,
    )
    .await;

    // One message while the run is busy. It is consumed: handed to the
    // agent under its own id, its entry marked taken in the document — the
    // take-in waits behind the run in flight.
    client
        .command_json(json!({ "type": "chat", "agent_id": main_id, "text": "first" }))
        .await
        .expect("the message is appended");
    // A message while the run is busy is taken in behind it: its entry is
    // marked in the document, and the pass that takes it removes it once the
    // run it waits behind settles. Either state says the consume reached it;
    // the empty inbox is the settled one, and no window between the mark and
    // the removal is promised to a reader that asks over its own request.
    wait_for(
        || {
            let held = held(home.path(), &url, &main_id);
            async move {
                let (inbox, _) = held.await;
                inbox.is_empty() || inbox.iter().all(|(_, taken)| *taken)
            }
        },
        "the message was consumed and marked",
        WAIT,
    )
    .await;

    // The daemon stops here: the turn it was taking in — the message — is
    // gone with the process, and the mark on the entry is older than any
    // restart.
    drop(daemon);
    drop(client);
    tokio::time::sleep(Duration::from_millis(200)).await;

    // The daemon opens again on the same workspace, and a message sent then
    // is what reads the inbox as it stands: what the stop left waiting is
    // taken in then, the mark cleared, "first" handed to the
    // rest.
    let daemon = Daemon::new(daemon_config())
        .await
        .expect("the daemon restarts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .command_json(json!({ "type": "chat", "agent_id": main_id, "text": "second" }))
        .await
        .expect("the message is appended");
    let settled = tokio::time::timeout(WAIT, async {
        loop {
            let page = copy_words(&client, &main_id).await;
            if ["kick off", "first", "second"]
                .iter()
                .all(|one| page.iter().any(|said| said.contains(one)))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if settled.is_err() {
        let page = copy_words(&client, &main_id).await;
        let (inbox, words) = held(home.path(), &url, &main_id).await;
        panic!("copy={page:?}\n daemon-inbox={inbox:?}\n daemon={words:?}");
    }

    // What a client of its own reads of the daemon's document, at rest.
    let (inbox, words) = held(home.path(), &url, &main_id).await;
    let said = copy_words(&client, &main_id).await;
    assert_eq!(
        said.len(),
        words.len(),
        "the copy and the daemon's document hold the same words: copy={said:?} daemon={words:?}"
    );
    assert!(inbox.is_empty(), "the daemon's inbox still holds {inbox:?}");
}
