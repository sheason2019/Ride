//! Whether one message a client sent is answered once, not twice.
//!
//! A send lands its entry in the conversation document, and two daemon paths
//! read that inbox: the stream of the client that carries the append (each
//! `DocUpdate` frame is followed by a pass), and the daemon's own pass that
//! keeps every open conversation's inbox moving, on a timer. The two runs of
//! the pass are not serialized against each other: each reads the entries
//! whole, hands the ones it saw to the agent, and marks them taken only
//! after the agent took them. Two passes that both read an entry before
//! either marks it hand it over twice — the agent answers it twice, and the
//! records hold it twice: the same message a screen draws two of.
//!
//! This test sends a stream of messages at a pace that walks them across the
//! timer's pass, then watches the records settle: each message once.
//!
//! A regression test promoted from the diagnosis of that race. Before the fix
//! — the per-agent pass sentinel in `consume_inbox` and the agent's
//! idempotence on the send's id — these runs go red on the unfixed baseline:
//! both passes read the same unmarked entries and the records hold them
//! twice. After it, each message is answered once, sent in a burst or alone.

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
use ride_kernel::{AgentView, Daemon, DaemonClient, DaemonConfig, RidePaths};
use serde_json::{Value, json};

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(30);

/// How many messages the send walks through the timer's pass.
const MESSAGES: usize = 30;

/// The gap between two sends: short enough that several wait in the inbox
/// when a pass comes, long enough that the sends span more than one.
const PACE: Duration = Duration::from_millis(140);

/// The provider: every reply ends at once, so each take-in rolls through and
/// the next message follows. How many replies were asked for is
/// counted, for the test to wait on.
#[derive(Clone)]
struct Stub {
    replies: Arc<AtomicUsize>,
}

async fn completions(
    State(stub): State<Stub>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let _ = stub.replies.fetch_add(1, Ordering::SeqCst);
    let events = stream! {
        yield Ok(Event::default().data(text("done")));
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

/// Reads the whole conversation document of `agent_id` over its stream.
async fn read_doc(home: &Path, url: &str, agent_id: &str) -> Value {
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
    reader
        .command_json(json!({ "type": "inspect_doc", "agent_id": agent_id }))
        .await
        .expect("the document opens")
}

async fn held_inbox(home: &Path, url: &str, agent_id: &str) -> Vec<(String, bool)> {
    let doc = read_doc(home, url, agent_id).await;
    doc["inbox_entries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            (
                entry["id"].as_str().unwrap_or_default().to_string(),
                entry["taken"].as_bool().unwrap_or(false),
            )
        })
        .collect()
}

async fn held_records(home: &Path, url: &str, agent_id: &str) -> Value {
    read_doc(home, url, agent_id).await["entries"].clone()
}

/// Creates the agent `name`, as a client does, and reads its view.
async fn create(client: &DaemonClient, name: &str) -> AgentView {
    serde_json::from_value(
        client
            .command_json(json!({ "type": "create_agent", "name": name }))
            .await
            .expect("the agent is created")["view"]
            .clone(),
    )
    .expect("the agent view decodes")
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

#[tokio::test(flavor = "multi_thread")]
async fn a_message_walked_across_the_timer_pass_is_answered_once() {
    // The provider: replies that end at once.
    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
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
        config: json!({
            "providers": {
                "stub": {
                    "apiType": "openai_chat_complete",
                    "base_url": format!("http://{provider_addr}"),
                    "api_key": "stub",
                    "authHeader": "x_api_key",
                    "models": { "stub-model": {} }
                }
            }
        }),
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    let main = create(&client, "main").await;
    let main_id = main.id.clone();
    client.select(&main_id);

    let mut sides = Vec::new();
    for index in 0..3 {
        let side = create(&client, &format!("side-{index}")).await;
        sides.push(side.id);
    }

    // The words the records of the client's copy hold.
    let records = |home: &Path, url: &str, main: &str| {
        let home = home.to_path_buf();
        let url = url.to_string();
        let main = main.to_string();
        async move { held_records(&home, &url, &main).await }
    };

    // The walk: one message every so often, so the sends and the timer's
    // passes overlap — a pass in the middle of its walk while the stream's
    // pass of a fresh append runs beside it.
    let sent: Vec<String> = (0..MESSAGES)
        .map(|index| format!("message-{index:02}"))
        .collect();
    for words in &sent {
        client
            .command_json(json!({ "type": "chat", "agent_id": main_id, "text": words }))
            .await
            .expect("the message is appended");
        tokio::time::sleep(PACE).await;
    }

    // Every message answered: the records of the client's copy hold each
    // one, and the inbox the daemon holds has emptied.
    wait_for(
        || {
            let records = records(home.path(), &url, &main_id);
            let url = url.clone();
            let home = home.path().to_path_buf();
            let main_id = main_id.clone();
            let sent = sent.clone();
            async move {
                let said = user_words(&records.await);
                let all_in = sent
                    .iter()
                    .all(|one| said.iter().any(|said| said.contains(one)));
                let empty = held_inbox(&home, &url, &main_id).await.is_empty();
                all_in && empty
            }
        },
        "every message was answered and the inbox emptied",
        WAIT,
    )
    .await;

    // The verdict: each message stands once among the records. One read
    // twice is one a screen draws two of.
    let said = user_words(&records(home.path(), &url, &main_id).await);
    let mut doubles: Vec<(String, usize)> = Vec::new();
    for one in &sent {
        let count = said.iter().filter(|held| held.contains(one)).count();
        if count != 1 {
            doubles.push((one.clone(), count));
        }
    }
    assert!(
        doubles.is_empty(),
        "messages the agent answered the wrong number of times: {doubles:?}"
    );

    // And the side agents never took any of this in.
    for side in &sides {
        let held = records(home.path(), &url, side).await;
        assert!(
            user_words(&held).is_empty(),
            "a side agent took a message of main's in: {}",
            side
        );
    }
}

/// The send a user makes: one message, sent alone, waited out before the
/// next. The two passes still race — the stream's pass follows the append's
/// frame, and the daemon's own pass walks the open conversations on its
/// timer and on every change. Each message answered twice is one the screen
/// draws two of.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_alone_is_answered_once() {
    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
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
    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config: json!({
            "providers": {
                "stub": {
                    "apiType": "openai_chat_complete",
                    "base_url": format!("http://{provider_addr}"),
                    "api_key": "stub",
                    "authHeader": "x_api_key",
                    "models": { "stub-model": {} }
                }
            }
        }),
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    let main = create(&client, "main").await;
    let main_id = main.id.clone();
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let records = |home: &Path, url: &str, main: &str| {
        let home = home.to_path_buf();
        let url = url.to_string();
        let main = main.to_string();
        async move { held_records(&home, &url, &main).await }
    };

    // The sends: one at a time, each waited out whole before the next —
    // the pace a person types at.
    let mut doubles: Vec<(String, usize)> = Vec::new();
    for index in 0..12 {
        let word = format!("alone-{index:02}");
        client
            .command_json(json!({ "type": "chat", "agent_id": main_id, "text": word }))
            .await
            .expect("the message is appended");
        wait_for(
            || {
                let landing = records(home.path(), &url, &main_id);
                let word = word.clone();
                async move {
                    user_words(&landing.await)
                        .iter()
                        .any(|said| said.contains(&word))
                }
            },
            &format!("{word} was answered"),
            WAIT,
        )
        .await;
        let said = user_words(&records(home.path(), &url, &main_id).await);
        let count = said.iter().filter(|held| held.contains(&word)).count();
        if count != 1 {
            doubles.push((word, count));
        }
    }
    assert!(
        doubles.is_empty(),
        "singly sent messages the agent answered twice: {doubles:?}"
    );
}
