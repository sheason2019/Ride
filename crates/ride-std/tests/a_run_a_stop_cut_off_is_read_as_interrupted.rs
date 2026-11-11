//! What a run reaches is the document's, so a process that stops mid-run
//! leaves the state it was in for the next one to read — and the next one
//! says the run is over, since nothing is doing it.
//!
//! This is the whole reason the state is kept rather than held in memory: a
//! conversation that says `answering` when no process is answering is a
//! screen that waits for a reply nobody will write. The first thing a
//! reopened agent does is say so.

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
use ride_std::Status;
use ride_std::config::{Model, Provider, RideConfig};
use ride_std::{ApiType, ContentBlock, ProviderConfig};
use ride_std::{Daemon, DaemonClient, DaemonConfig, RidePaths};

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(20);

/// The provider this test runs on: every reply is held open — one text
/// increment, then silence — so a run reading one stays busy as long as the
/// test wants.
#[derive(Clone)]
struct Stub {
    replies: Arc<AtomicUsize>,
}

async fn completions(
    State(stub): State<Stub>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    stub.replies.fetch_add(1, Ordering::SeqCst);
    let events = stream! {
        yield Ok(Event::default().data(text("working")));
        // Never finishes: a run reading this is one nobody ended.
        futures::future::pending::<()>().await;
    };
    Sse::new(events)
}

fn text(delta: &str) -> String {
    serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": delta } }] }).to_string()
}

fn daemon_config(home: &std::path::Path, provider: &SocketAddr) -> DaemonConfig {
    let provider = Provider {
        endpoint: ProviderConfig {
            api_type: ApiType::OpenAiChatComplete,
            base_url: format!("http://{provider}"),
            api_key: "stub".into(),
            auth_style: ride_std::AuthStyle::XApiKey,
        },
        models: [("stub-model".into(), Model::default())].into(),
    };
    let mut config = RideConfig::default();
    config.providers.insert("stub".into(), provider);
    DaemonConfig {
        home: home.to_path_buf(),
        config,
        port: 0,
        ..DaemonConfig::default()
    }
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

/// What the document a daemon serves says the agent is doing.
async fn state_of(home: &std::path::Path, url: &str, agent_id: &str) -> Option<Status> {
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
        .state()
}

#[tokio::test]
async fn a_run_a_stop_cut_off_is_read_as_interrupted() {
    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

    let home = tempfile::tempdir().unwrap();
    ride_std::install_kernel_host!();
    let daemon = Daemon::new(daemon_config(home.path(), &provider))
        .await
        .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    let agent = client
        .agents
        .create("main", None, None)
        .await
        .expect("the agent is created");
    let id = agent.record.id.clone();
    client.select(&id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .prompts
        .chat(
            &id,
            &[ContentBlock::Text {
                text: "work".into(),
            }],
        )
        .await
        .expect("the message is sent");

    // The run is going: the document says so, which is what a restart reads.
    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reaches the provider",
        WAIT,
    )
    .await;
    wait_for(
        || async { state_of(home.path(), &url, &id).await == Some(Status::Answering) },
        "the document says the run is answering",
        WAIT,
    )
    .await;

    // The process stops where it stands, mid-run: the document still says a
    // run is going, and nothing is doing it.
    drop(daemon);
    // The claim is released as the daemon's fields unwind, and a runtime the
    // run still holds keeps it — so the wait is on the claim, not on a clock.
    let claim = ride_std::RidePaths::new(home.path()).daemon_lock();
    let deadline = Instant::now() + WAIT;
    loop {
        let free = std::fs::File::open(&claim)
            .map(|file| file.try_lock().is_ok())
            .unwrap_or(true);
        if free {
            break;
        }
        assert!(Instant::now() < deadline, "the daemon's claim never let go");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    ride_std::install_kernel_host!();
    let daemon = Daemon::new(daemon_config(home.path(), &provider))
        .await
        .expect("the daemon restarts");
    let url = format!("http://127.0.0.1:{}", daemon.port);

    // The reopened agent says the run is over, and says it in the document —
    // the same one every side reads, so a screen waiting for a reply nobody
    // will write is told.
    wait_for(
        || async { state_of(home.path(), &url, &id).await == Some(Status::Interrupted) },
        "the reopened agent says the run was cut off",
        WAIT,
    )
    .await;
}
