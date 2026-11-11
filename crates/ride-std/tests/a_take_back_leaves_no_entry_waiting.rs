//! Whether a message the daemon took in and the client took back ends up
//! waiting in both: the inbox its copy still holds and the entry the
//! document keeps. One message in both is the duplicate a screen draws
//! twice — or, a message taken in but still waiting on a screen, the
//! pending line that never goes away.
//!
//! The flow this test runs is the one behind it: a message a client appends
//! while the agent is busy on a reply, handed by the pass to the agent's
//! queue and marked taken where it stands, and then thought better of. What
//! the take-back takes is the entry waiting in the document's inbox — the
//! mark on it only guards a second take-in — and the removal is the write
//! the take-back makes, riding the stream a screen watches. What this test
//! watches is that copy: the message is gone from the inbox it lists, gone
//! from the document the daemon holds, and the agent's queue drops it too,
//! for the model is never asked about the words the composer got back.
//!
//! A message the agent has already read is not this: it is a record from
//! then on, and there is nothing left in the inbox to take back.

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
use ride_std::config::{Model, Provider, RideConfig};
use ride_std::view::InboxLine;
use ride_std::{ApiType, ContentBlock, ProviderConfig};
use ride_std::{Daemon, DaemonClient, DaemonConfig, RidePaths};
use serde_json::json;
use tokio::sync::watch;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(20);

/// How long the client's copy gets to drop what a take-back removed.
const SETTLE: Duration = Duration::from_secs(10);

/// The provider this test runs on: the first reply it serves is held open —
/// one text increment, then silence — so a run reading one stays busy as
/// long as the test wants.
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

/// Reads the whole conversation document of `agent_id` over its stream.
async fn read_conversation(
    home: &std::path::Path,
    url: &str,
    agent_id: &str,
) -> ride_std::Conversation {
    use futures::StreamExt;
    use ride_std::prompts::Frame;
    let reader = DaemonClient::with_files(RidePaths::new(home.to_path_buf()), url.to_string());
    let mut opening = reader.prompts.events(agent_id);
    while let Some(Ok(frame)) = opening.next().await {
        match frame {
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
}

/// The conversation the daemon holds right now, read whole by a pull a
/// client of its own makes: the entries its inbox lists, with their taken
/// marks.
async fn daemon_view(home: &std::path::Path, url: &str, agent_id: &str) -> Vec<(String, bool)> {
    read_conversation(home, url, agent_id)
        .await
        .inbox()
        .iter()
        .map(|entry| (entry.id.to_string(), entry.taken.is_some()))
        .collect()
}

/// The words the conversation's records hold, prompts and answers alike.
async fn held_words(home: &std::path::Path, url: &str, agent_id: &str) -> Vec<String> {
    read_conversation(home, url, agent_id)
        .await
        .entries()
        .iter()
        .filter_map(|record| match &record.prompt {
            ride_std::Prompt::Provider(prompt) => Some(
                prompt
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            _ => None,
        })
        .collect()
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
async fn a_take_back_leaves_no_consumed_message_waiting_in_both_segments() {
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
            auth_style: ride_std::AuthStyle::XApiKey,
        },
        models: [("stub-model".into(), Model::default())].into(),
    };
    let mut config = RideConfig::default();
    config.providers.insert("stub".into(), provider);
    ride_std::install_kernel_host!();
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
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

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

    // A message appended while the run is busy: the daemon's pass hands it
    // to the agent's queue and marks the entry taken where it stands. The
    // entry still waits in the document — the mark only guards a second
    // take-in — and that is the window this test holds open.
    client
        .prompts
        .chat(
            &main_id,
            &[ContentBlock::Text {
                text: "first".into(),
            }],
        )
        .await
        .expect("the message is appended");
    {
        let lines = pending(&client, &main_id).await;
        assert!(
            lines.iter().any(|said| said.contains("first")),
            "the message waits in the inbox it was appended to: {lines:?}"
        );
    }
    wait_for(
        || {
            let held = held(home.path(), &url, &main_id);
            async move { held.await.iter().any(|(_, taken)| *taken) }
        },
        "the pass marks the message taken",
        WAIT,
    )
    .await;

    // The take-back: the entry is the composer's again, marked or not, and
    // it leaves the inbox it was waiting in. The removal is this client's
    // own write, riding the stream a screen watches.
    let taken_back = client
        .prompts
        .withdraw(&main_id)
        .await
        .expect("the take-back is served");
    let taken_back = taken_back.expect("a message still in the document is the composer's");
    let said: String = match &taken_back {
        ride_std::InboxItem::Prompt(content) => content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect(),
        other => panic!("a prompt came back: {other:?}"),
    };
    assert_eq!(said, "first", "the words come back to the draft");

    // Nothing waits in either segment: not the copy the screen lists, and
    // not the document the daemon holds.
    let deadline = Instant::now() + SETTLE;
    loop {
        let lines = pending(&client, &main_id).await;
        let inbox = held(home.path(), &url, &main_id).await;
        if lines.is_empty() && inbox.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the message still waits: inbox {lines:?}, document {inbox:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The held reply is let go, the run settles, and the turn that was
    // taken back must not be answered behind it: the document's removal
    // reached the agent's queue, or the model would be asked a second time
    // and the records would hold the words the composer got back.
    stub.released.send_replace(true);
    wait_for(
        || {
            let words = held_words(home.path(), &url, &main_id);
            async move { words.await.iter().any(|said| said.contains("cut short")) }
        },
        "the held reply settles",
        WAIT,
    )
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        stub.replies.load(Ordering::SeqCst),
        1,
        "the model is not asked about what was taken back"
    );
    let said = held_words(home.path(), &url, &main_id).await;
    assert!(
        said.iter().any(|words| words.contains("kick off")),
        "the first turn's records stand: {said:?}"
    );
    assert!(
        !said.iter().any(|words| words.contains("first")),
        "the taken-back turn is never a record: {said:?}"
    );
}
