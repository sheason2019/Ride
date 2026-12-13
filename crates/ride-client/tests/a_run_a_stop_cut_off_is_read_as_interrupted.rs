//! What a run reaches is the document's, so a process that stops mid-run
//! leaves the state it was in for the next one to read — and what the next
//! one does with it depends on how it stopped.
//!
//! A daemon that dies mid-answer leaves a turn nobody is writing: the next
//! boot repairs it and resumes it, so the screen reads the answer the process
//! was cut off in rather than waiting for a reply nobody will write. A turn a
//! person stopped is a different thing: the stop is theirs, and a restart
//! must not undo it.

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
use serde_json::json;
use std_client::DaemonClient;
use std_client::view::AgentView;

mod common;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(20);

/// Shortens the grace a repaired turn waits, for every test in this binary.
///
/// Why once, and not per test: an environment variable belongs to the whole
/// process, and these tests run side by side. A test that set its own would
/// be writing what another test's daemon is reading — the race the guards
/// around `set_var` cannot make safe, since the read is in another thread.
fn shorten_the_grace() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: set once for the whole binary, before any daemon is built,
        // and never written again.
        unsafe { std::env::set_var("RIDE_RECOVERY_DELAY_MS", "100") };
    });
}

/// The provider these tests run on: the first reply is held open — one text
/// increment, then silence — so a run reading it stays busy as long as the
/// test wants. Every reply after that ends at once, so a resumed turn rolls
/// through and comes back to rest. How many replies were asked for is
/// counted, which is what says whether a turn was resumed at all.
#[derive(Clone)]
struct Stub {
    replies: Arc<AtomicUsize>,
}

async fn completions(
    State(stub): State<Stub>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let reply = stub.replies.fetch_add(1, Ordering::SeqCst);
    let events = stream! {
        if reply == 0 {
            yield Ok(Event::default().data(text("working")));
            // Never finishes: a run reading this is one nobody ended.
            futures::future::pending::<()>().await;
        } else {
            yield Ok(Event::default().data(text(" and done")));
            yield Ok(Event::default().data(finish("stop")));
            yield Ok(Event::default().data("[DONE]"));
        }
    };
    Sse::new(events)
}

fn text(delta: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": delta } }] }).to_string()
}

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": json!({}), "finish_reason": reason }] }).to_string()
}

/// The provider the grace-period test runs on: the first two replies are held
/// open — one text increment, then silence — so the repaired turn and the
/// turn a person's message starts both stay in flight for as long as the test
/// wants. Every reply after that ends at once.
#[derive(Clone)]
struct Held {
    replies: Arc<AtomicUsize>,
    released: tokio::sync::watch::Sender<bool>,
}

async fn held_completions(
    State(stub): State<Held>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let reply = stub.replies.fetch_add(1, Ordering::SeqCst);
    let mut released = stub.released.subscribe();
    let events = stream! {
        if reply < 2 {
            yield Ok(Event::default().data(text("working")));
            while !*released.borrow_and_update() {
                let _ = released.changed().await;
            }
            yield Ok(Event::default().data(text(" and done")));
        } else {
            yield Ok(Event::default().data(text("done")));
        }
        yield Ok(Event::default().data(finish("stop")));
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

fn daemon_config(home: &std::path::Path, provider: &SocketAddr) -> DaemonConfig {
    DaemonConfig {
        home: home.to_path_buf(),
        config: Some(json!({
            "providers": {
                "stub": {
                    "apiType": "openai_chat_complete",
                    "base_url": format!("http://{provider}"),
                    "api_key": "stub",
                    "authHeader": "x_api_key",
                    "models": { "stub-model": {} },
                }
            }
        })),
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
async fn state_of(home: &std::path::Path, url: &str, agent_id: &str) -> Option<String> {
    let doc = common::conversation_doc(home, url, agent_id).await;
    doc["state"].as_str().map(str::to_string)
}

/// The words the conversation holds, in order: what a reader sees.
async fn said(home: &std::path::Path, url: &str, agent_id: &str) -> String {
    let doc = common::conversation_doc(home, url, agent_id).await;
    let entries = doc["entries"].as_array().cloned().unwrap_or_default();
    entries
        .iter()
        .map(|entry| common::blocks_text(&entry["blocks"]))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A stub provider on a port of its own, counting the replies it was asked
/// for.
async fn serve_stub() -> (Stub, SocketAddr) {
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
    (stub, provider)
}

/// The held stub on a port of its own.
async fn serve_held() -> (Held, SocketAddr) {
    let held = Held {
        replies: Arc::new(AtomicUsize::new(0)),
        released: tokio::sync::watch::channel(false).0,
    };
    let app = Router::new()
        .route("/chat/completions", post(held_completions))
        .with_state(held.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });
    (held, provider)
}

/// A daemon over `home`, and the agent `main` with a run in flight: busy, at
/// the provider, and not finished.
async fn daemon_with_a_run(
    home: &std::path::Path,
    provider: &SocketAddr,
) -> (Daemon, DaemonClient, String) {
    std_client::seed_engine(home);
    let daemon = Daemon::new(daemon_config(home, provider))
        .await
        .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home), url);
    let agent: AgentView = client
        .create_agent("main", None, None)
        .await
        .expect("the agent is created");
    let id = agent.id.clone();
    client.select(&id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .send_chat(&id, "work", &[])
        .await
        .expect("the message is sent");
    (daemon, client, id)
}

/// The daemon stopped where it stands, with its claim let go: how a process
/// that was killed leaves the disk.
async fn stop(home: &std::path::Path, daemon: Daemon) {
    drop(daemon);
    // The claim is released as the daemon's fields unwind, and a runtime the
    // run still holds keeps it — so the wait is on the claim, not on a clock.
    let claim = RidePaths::new(home).daemon_lock();
    let deadline = Instant::now() + WAIT;
    loop {
        let free = std::fs::File::open(&claim)
            .map(|file| file.try_lock().is_ok())
            .unwrap_or(true);
        if free {
            return;
        }
        assert!(Instant::now() < deadline, "the daemon's claim never let go");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A run a dead daemon left answering is repaired and resumed: the turn goes
/// on from where it stopped, and the agent comes back to rest.
#[tokio::test]
async fn a_run_a_dead_daemon_left_answering_is_resumed() {
    shorten_the_grace();
    let (stub, provider) = serve_stub().await;
    let home = tempfile::tempdir().unwrap();
    let (daemon, _client, id) = daemon_with_a_run(home.path(), &provider).await;

    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reaches the provider",
        WAIT,
    )
    .await;
    wait_for(
        || async {
            state_of(
                home.path(),
                &format!("http://127.0.0.1:{}", daemon.port),
                &id,
            )
            .await
            .as_deref()
                == Some("answering")
        },
        "the document says the run is answering",
        WAIT,
    )
    .await;

    stop(home.path(), daemon).await;
    let daemon = Daemon::new(daemon_config(home.path(), &provider))
        .await
        .expect("the daemon restarts");
    let url = format!("http://127.0.0.1:{}", daemon.port);

    // The turn the repair left owes an answer, and the boot asks for it.
    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 2 },
        "the resumed turn reaches the provider",
        WAIT,
    )
    .await;
    // And it runs to its end: the resumed answer is written, and the agent
    // comes back to rest rather than waiting for a reply nobody will write.
    wait_for(
        || async { state_of(home.path(), &url, &id).await.as_deref() == Some("idle") },
        "the resumed turn comes back to rest",
        WAIT,
    )
    .await;
    let words = said(home.path(), &url, &id).await;
    assert!(words.contains("working"), "the cut answer stands: {words}");
    assert!(
        words.contains("and done"),
        "the resumed answer is written after it: {words}"
    );
}

/// A message a person sends while the repaired turn waits to go on is the
/// person's, not the recovery's: their turn runs on undisturbed, and the
/// grace period does not cut it short.
#[tokio::test]
async fn a_message_sent_in_the_grace_period_is_answered_whole() {
    shorten_the_grace();
    let (held, provider) = serve_held().await;
    let home = tempfile::tempdir().unwrap();
    std_client::seed_engine(home.path());
    let daemon = Daemon::new(daemon_config(home.path(), &provider))
        .await
        .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let agent: AgentView = client
        .create_agent("main", None, None)
        .await
        .expect("the agent is created");
    let id = agent.id.clone();
    client.select(&id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .send_chat(&id, "first", &[])
        .await
        .expect("the message is sent");
    wait_for(
        || async { held.replies.load(Ordering::SeqCst) >= 1 },
        "the run reaches the provider",
        WAIT,
    )
    .await;
    wait_for(
        || async { state_of(home.path(), &url, &id).await.as_deref() == Some("answering") },
        "the document says the run is answering",
        WAIT,
    )
    .await;
    stop(home.path(), daemon).await;

    let daemon = Daemon::new(daemon_config(home.path(), &provider))
        .await
        .expect("the daemon restarts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    client.select(&id);

    // The person speaks while the repaired turn is still waiting, and their
    // own turn is in flight when the grace period runs out.
    client
        .send_chat(&id, "second", &[])
        .await
        .expect("the message is sent");
    wait_for(
        || async { held.replies.load(Ordering::SeqCst) >= 2 },
        "the person's own turn reaches the provider",
        WAIT,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(1800)).await;

    // The turn the grace period would have resumed is gone for good, and the
    // person's is still going: no stop was written over it.
    assert_eq!(
        state_of(home.path(), &url, &id).await.as_deref(),
        Some("answering"),
        "the person's turn is not cut short by the grace period"
    );
    assert_eq!(
        held.replies.load(Ordering::SeqCst),
        2,
        "and no repaired turn was started beside it"
    );

    // It runs to its end once the provider answers.
    held.released.send(true).expect("the provider lets go");
    wait_for(
        || async { state_of(home.path(), &url, &id).await.as_deref() == Some("idle") },
        "the person's turn comes back to rest",
        WAIT,
    )
    .await;
    let words = said(home.path(), &url, &id).await;
    assert!(
        words.contains("second"),
        "the person's message stands: {words}"
    );
    assert!(
        words.contains("and done"),
        "their turn is answered whole: {words}"
    );
}

/// A document that says a run is going, with nothing left to resume — an
/// answer that never streamed a word, or a turn whose calls all answered —
/// comes back to rest on the boot that reads it. Left saying `answering`, the
/// screen would wait for a reply nobody is writing, and every restart would
/// count an attempt against the breaker for a turn there is nothing to resume.
#[tokio::test]
async fn a_busy_document_with_nothing_to_resume_comes_back_to_rest() {
    shorten_the_grace();
    let (stub, provider) = serve_stub().await;
    let home = tempfile::tempdir().unwrap();
    std_client::seed_engine(home.path());
    let daemon = Daemon::new(daemon_config(home.path(), &provider))
        .await
        .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let agent: AgentView = client
        .create_agent("main", None, None)
        .await
        .expect("the agent is created");
    let id = agent.id.clone();
    client.select(&id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    stop(home.path(), daemon).await;

    // What a process killed the instant a turn was taken in leaves: a
    // document that says a run is answering, and a history with no record of
    // it at all.
    let root = RidePaths::new(home.path()).module_sandbox("ride-std", "ride-std-persist-server");
    let path = root
        .join("agents")
        .join(&id)
        .join("conversation/conversation.db");
    {
        let conn = rusqlite::Connection::open(&path).expect("the db");
        conn.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES('state', ?1)",
            [r#""Answering""#],
        )
        .expect("mark state answering");
    }

    let daemon = Daemon::new(daemon_config(home.path(), &provider))
        .await
        .expect("the daemon restarts");
    let url = format!("http://127.0.0.1:{}", daemon.port);

    // Nothing was resumed — there was nothing to resume — and the document
    // says so rather than waiting forever.
    wait_for(
        || async { state_of(home.path(), &url, &id).await.as_deref() == Some("idle") },
        "the empty busy document comes back to rest",
        WAIT,
    )
    .await;
    assert_eq!(
        stub.replies.load(Ordering::SeqCst),
        0,
        "no turn was asked of the provider"
    );
}

/// A turn a person stopped stays stopped: the restart reads the stop, and
/// no turn is resumed over it.
#[tokio::test]
async fn a_run_a_person_stopped_is_not_resumed() {
    shorten_the_grace();
    let (stub, provider) = serve_stub().await;
    let home = tempfile::tempdir().unwrap();
    let (daemon, client, id) = daemon_with_a_run(home.path(), &provider).await;
    let url = format!("http://127.0.0.1:{}", daemon.port);

    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reaches the provider",
        WAIT,
    )
    .await;
    client.interrupt(&id).await.expect("the stop is written");
    wait_for(
        || async { state_of(home.path(), &url, &id).await.as_deref() == Some("interrupted") },
        "the document says the run was stopped",
        WAIT,
    )
    .await;

    stop(home.path(), daemon).await;

    let daemon = Daemon::new(daemon_config(home.path(), &provider))
        .await
        .expect("the daemon restarts");
    let url = format!("http://127.0.0.1:{}", daemon.port);

    // The reopened agent says the run is over, and says it in the document —
    // the same one every side reads, so a screen waiting for a reply nobody
    // will write is told.
    wait_for(
        || async { state_of(home.path(), &url, &id).await.as_deref() == Some("interrupted") },
        "the reopened agent says the run was cut off",
        WAIT,
    )
    .await;
    // A resumed turn would be a second reply; a stop nobody undoes makes none.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        stub.replies.load(Ordering::SeqCst),
        1,
        "a turn a person stopped is not resumed"
    );
}
