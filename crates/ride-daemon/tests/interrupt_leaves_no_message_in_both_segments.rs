//! Whether a message the daemon took in around an interrupt ends up in both
//! segments of a client's chat: the inbox its copy still holds and the
//! records its take-in wrote. One message in both is the duplicate a screen
//! draws twice.
//!
//! The reported order is: message, the interrupted notice, the same message
//! again, then a second message shown twice the same way. The flow this test
//! runs is the one behind it: an agent busy on a reply that never ends, two
//! messages appended and consumed while it is busy (queued under their own
//! ids, their entries marked taken), the interrupt that stops the run and
//! leaves the queue alone, and the message sent afterwards whose send starts
//! the run that takes the held messages in. From there a client's copy should
//! converge: every take-in removes its entry from the document, and the
//! removal rides the stream the screen watches. What this test watches is
//! that copy — its inbox and its records, the two segments a screen joins —
//! after everything has settled.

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
use base64::Engine;
use futures::{Stream, StreamExt};
use ride_ai::{ApiType, ContentBlock, ProviderConfig, Role};
use ride_daemon::prompts::AgentEvent;
use ride_daemon::view::InboxLine;
use ride_daemon::{Daemon, DaemonClient, DaemonConfig, RidePaths};
use ride_runtime::ConversationView;
use ride_runtime::Status;
use ride_runtime::config::{Model, Provider, RideConfig};
use ride_runtime::store::model::prompts::Model as Record;
use serde_json::json;
use tokio::sync::watch;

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
fn words(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The user prompts the records hold, oldest first.
fn user_words(records: &[Record]) -> Vec<String> {
    records
        .iter()
        .filter_map(|record| match &record.prompt {
            ride_runtime::Prompt::Provider(prompt) if prompt.role == Role::User => {
                Some(words(&prompt.content))
            }
            _ => None,
        })
        .collect()
}

/// Whether `records` name the interrupted stop.
fn has_interrupted(records: &[Record]) -> bool {
    records.iter().any(|record| {
        matches!(
            record.prompt,
            ride_runtime::Prompt::Notice(ride_runtime::Notice::Interrupted)
        )
    })
}

/// The conversation the daemon holds right now, read whole over its socket
/// by a client of its own: the entries its inbox lists, with their taken
/// marks, and the words of the user prompts its records hold.
async fn daemon_view(
    home: &std::path::Path,
    url: &str,
    agent_id: &str,
) -> (Vec<(String, bool)>, Vec<String>) {
    let reader = DaemonClient::with_files(RidePaths::new(home.to_path_buf()), url.to_string());
    let mut opening = reader.prompts.events(agent_id);
    let AgentEvent::Snapshot { bytes, .. } = opening
        .next()
        .await
        .expect("an opening")
        .expect("an opening that reads")
    else {
        panic!("a stream opens with the live state");
    };
    let bytes = bytes.expect("a conversation not held is carried whole");
    let mut document = String::with_capacity(bytes);
    while document.len() < bytes {
        let AgentEvent::Part { data } = opening
            .next()
            .await
            .expect("the document continues")
            .expect("a part that reads")
        else {
            panic!("the document stops short at {} of {bytes}", document.len());
        };
        document.push_str(&data);
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(document)
        .expect("the document decodes");
    let view = ConversationView::open(&raw).expect("the document opens");
    let inbox = view
        .inbox()
        .iter()
        .map(|entry| (entry.id.to_string(), entry.taken.is_some()))
        .collect();
    (inbox, user_words(&view.entries()))
}

/// The prompt lines the client's copy of the inbox lists, oldest first.
fn pending_words(lines: &[InboxLine]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line.kind == "prompt")
        .map(|line| line.text.clone())
        .collect()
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
    let provider = Provider {
        endpoint: ProviderConfig {
            api_type: ApiType::OpenAiChatComplete,
            base_url: format!("http://{provider_addr}"),
            api_key: "stub".into(),
            auth_style: ride_ai::AuthStyle::XApiKey,
        },
        models: [("stub-model".into(), Model::default())].into(),
    };
    let mut config = RideConfig::default();
    config.providers.insert("stub".into(), provider);
    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config,
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    // The user's agent, read into this client's own copy of the document,
    // and selected, so the stream a screen watches keeps that copy current.
    let main = client
        .agents
        .create("main", None, None)
        .await
        .expect("the agent is created");
    let main_id = main.record.id.clone();
    client
        .prompts
        .attach_new(&main_id)
        .await
        .expect("the agent is read");
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // The records the client's copy holds.
    let records = |client: &DaemonClient, main: &str| {
        let client = client.clone();
        let main = main.to_string();
        async move {
            client
                .prompts
                .history(&main, None, 100)
                .await
                .map(|page| page.records)
                .unwrap_or_default()
        }
    };
    // The words the client's copy of the inbox lists.
    let pending = |client: &DaemonClient, main: &str| {
        let client = client.clone();
        let main = main.to_string();
        async move { pending_words(&client.prompts.inbox_lines(&main)) }
    };
    // The document the daemon holds, read whole each time.
    let held = |home: &std::path::Path, url: &str, main: &str| {
        let home = home.to_path_buf();
        let url = url.to_string();
        let main = main.to_string();
        async move { daemon_view(&home, &url, &main).await }
    };

    // A run starts and settles on the held reply: busy until the test says.
    client
        .prompts
        .chat(
            &main_id,
            &[ContentBlock::Text {
                text: "kick off".into(),
            }],
        )
        .await
        .expect("the message is appended");
    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reached the stub",
        WAIT,
    )
    .await;

    // Two messages while the run is busy. Each is consumed: queued with the
    // agent under its own id, its entry marked taken in the document.
    for words in ["first", "second"] {
        client
            .prompts
            .chat(&main_id, &[ContentBlock::Text { text: words.into() }])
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

    // The stop, the way a client sends it: over the agent's socket.
    // Before it, this client's copy holds both messages in its inbox — the
    // pending segment a screen draws — for their take-ins have not come.
    {
        let lines = pending(&client, &main_id).await;
        for words in ["first", "second"] {
            assert!(
                lines.iter().any(|said| said.contains(words)),
                "the client's inbox lost {words} before the interrupt: {lines:?}"
            );
        }
    }
    // The stop, the way a client sends it: an action in the document. That a
    // run was in flight is what the status says it settled from.
    client
        .prompts
        .interrupt(&main_id)
        .await
        .expect("the interrupt is asked for");
    wait_for(
        || {
            let client = client.clone();
            let main_id = main_id.clone();
            async move {
                client
                    .agents
                    .get(&main_id)
                    .await
                    .is_ok_and(|info| info.status == Status::Interrupted)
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
    // that run takes in what the queue held: "first" and "second" among it.
    client
        .prompts
        .chat(
            &main_id,
            &[ContentBlock::Text {
                text: "third".into(),
            }],
        )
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
