//! Whether a message the daemon took in and the client took back ends up
//! waiting in both: the inbox its copy still holds and the entry the
//! document keeps. One message in both is the duplicate a screen draws
//! twice — or, a message gone from the queue but waiting on a screen, the
//! pending line that never goes away.
//!
//! The flow this test runs is the one behind it: an agent busy on a reply
//! that never ends, one message appended and consumed while it is busy
//! (queued under its own id, its entry marked taken), and the take-back the
//! client sends then. The take-back pops the queue's entry; the take-in that
//! would have removed the entry from the document will never come for it —
//! so the removal is the write the observer of the take-back makes, and it
//! rides the stream the screen watches. What this test watches is the
//! client's copy — its inbox and the daemon's document — after the take-back
//! has settled.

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
use ride_ai::{ApiType, ContentBlock, ProviderConfig};
use ride_daemon::prompts::AgentEvent;
use ride_daemon::view::InboxLine;
use ride_daemon::{Daemon, DaemonClient, DaemonConfig, RidePaths};
use ride_runtime::ConversationView;
use ride_runtime::config::{Model, Provider, RideConfig};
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

/// The conversation the daemon holds right now, read whole over its socket
/// by a client of its own: the entries its inbox lists, with their taken
/// marks.
async fn daemon_view(home: &std::path::Path, url: &str, agent_id: &str) -> Vec<(String, bool)> {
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
    view.inbox()
        .iter()
        .map(|entry| (entry.id.to_string(), entry.taken.is_some()))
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

    // One message while the run is busy. It is consumed: queued with the
    // agent under its own id, its entry marked taken in the document.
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
    wait_for(
        || {
            let held = held(home.path(), &url, &main_id);
            async move {
                let inbox = held.await;
                inbox.len() == 1 && inbox.iter().all(|(_, taken)| *taken)
            }
        },
        "the message was consumed and marked",
        WAIT,
    )
    .await;

    // The take-back, the way a client sends it: over the agent's socket.
    // Before it, this client's copy holds the message in its inbox — the
    // pending segment a screen draws — for its take-in has not come.
    {
        let lines = pending(&client, &main_id).await;
        assert!(
            lines.iter().any(|said| said.contains("first")),
            "the client's inbox lost \"first\" before the take-back: {lines:?}"
        );
    }
    // A message the daemon has read is one the agent already holds: taking it
    // back is the queue's own, not the document's, and this client answers
    // nothing rather than pretending it took it. What it must not do is leave
    // the message waiting in two places — the entry it holds and the entry the
    // document keeps — for a screen would draw it twice and wait for it
    // forever.
    let taken_back = client
        .prompts
        .withdraw(&main_id)
        .await
        .expect("the take-back is served");
    assert!(
        taken_back.is_none(),
        "a message the daemon read is not this client's to take: {taken_back:?}"
    );

    // The run the message went to is let go: it settles, the message becomes
    // its record, and nothing is left waiting in either segment.
    let _ = stub.released.send(true);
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
}
