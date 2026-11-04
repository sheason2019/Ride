//! Whether a message a stop left waiting ends up among the records a restart
//! reads, or waits forever behind a mark whose queue is gone.
//!
//! The flow this test runs is the one behind it: an agent busy on a reply
//! that never ends, one message appended and consumed while it is busy
//! (queued under its own id, its entry marked taken), and the daemon that
//! stops there — the queue it held gone with it, the mark on the entry
//! older than the restart. A restart reads each inbox as it stands, so what
//! a stop left waiting is taken in then: the marks no queue holds go back to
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
use base64::Engine;
use futures::{Stream, StreamExt};
use ride_ai::{ApiType, ContentBlock, ProviderConfig, Role};
use ride_daemon::prompts::Frame;
use ride_daemon::{Daemon, DaemonClient, DaemonConfig, RidePaths};
use ride_runtime::ConversationView;
use ride_runtime::config::{Model, Provider, RideConfig};
use ride_runtime::store::model::prompts::Model as Record;
use serde_json::json;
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

/// The conversation the daemon holds right now, read whole over its socket
/// by a client of its own: the entries its inbox lists, with their taken
/// marks, and the words of the user prompts its records hold.
async fn daemon_view(
    home: &std::path::Path,
    url: &str,
    agent_id: &str,
) -> (Vec<(String, bool)>, Vec<String>) {
    let reader = DaemonClient::with_files(RidePaths::new(home.to_path_buf()), url.to_string());
    // The document is pulled by its own request: the stream names a version
    // and the bytes take a request of their own.
    let raw = reader
        .prompts
        .session()
        .bytes(&ride_daemon::prompts::doc_path(agent_id, None))
        .await
        .expect("the document downloads");
    let view = ConversationView::open(&raw).expect("the document opens");
    let inbox: Vec<(String, bool)> = view
        .inbox()
        .iter()
        .map(|entry| (entry.id.to_string(), entry.taken.is_some()))
        .collect();
    (inbox, user_words(&view.entries()))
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
    let daemon_config = || DaemonConfig {
        home: home.path().to_path_buf(),
        config: config.clone(),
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
    // agent under its own id, its entry marked taken in the document — the
    // take-in waits behind the run in flight.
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

    // The daemon stops here: the queue it held — the message with it — is
    // gone with the process, and the mark on the entry is older than any
    // restart.
    drop(daemon);
    drop(client);
    tokio::time::sleep(Duration::from_millis(200)).await;

    // The daemon opens again on the same workspace, and a message sent then
    // is what reads the inbox as it stands: what the stop left waiting is
    // taken in then, the mark no queue holds gone, "first" queued with the
    // rest.
    let daemon = Daemon::new(daemon_config())
        .await
        .expect("the daemon restarts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    client
        .prompts
        .attach_new(&main_id)
        .await
        .expect("the agent is read");
    client.select(&main_id);
    client
        .prompts
        .chat(
            &main_id,
            &[ContentBlock::Text {
                text: "second".into(),
            }],
        )
        .await
        .expect("the message is appended");
    let settled = tokio::time::timeout(WAIT, async {
        loop {
            let page = client
                .prompts
                .history(&main_id, None, 100)
                .await
                .map(|page| page.records)
                .unwrap_or_default();
            if ["kick off", "first", "second"]
                .iter()
                .all(|one| user_words(&page).iter().any(|said| said.contains(one)))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if settled.is_err() {
        let page = client
            .prompts
            .history(&main_id, None, 100)
            .await
            .map(|page| page.records)
            .unwrap_or_default();
        let (inbox, words) = held(home.path(), &url, &main_id).await;
        let copy_vv = client.prompts.version(&main_id);
        let told_vv = client.prompts.told_version(&main_id);
        panic!(
            "copy={:?}\n copy-vv={copy_vv:?}\n told-vv={told_vv:?}\n daemon-inbox={inbox:?}\n daemon={words:?}",
            user_words(&page)
        );
    }

    // What a client of its own reads of the daemon's document, at rest.
    let (inbox, words) = held(home.path(), &url, &main_id).await;
    let said = user_words(
        &client
            .prompts
            .history(&main_id, None, 100)
            .await
            .map(|page| page.records)
            .unwrap_or_default(),
    );
    assert_eq!(
        said.len(),
        words.len(),
        "the copy and the daemon's document hold the same words: copy={said:?} daemon={words:?}"
    );
    assert!(inbox.is_empty(), "the daemon's inbox still holds {inbox:?}");
}
