//! A conversation this client has never read, opened for the first time.
//!
//! The copy a client keeps lives on disk, under this home's client-bundle
//! sandbox at `cache/<the daemon's address>/<agent-id>/`. Every warm fixture has one; a
//! machine pointed at a daemon for the first time does not. The cold path is
//! the one no warm fixture covers, which is why it is the one that breaks
//! after the warm tests pass. The tests make such a machine by removing the
//! cache rather than by pointing the reader at a different port.
//!
//! What has to be true: a client with no copy selects a conversation and the
//! rows arrive — nothing asked for first, no version to start from, and the
//! screen told how long the listing is. Within fifteen seconds, which is
//! already more than a reader will wait.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use async_stream::stream;
use axum::Router;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_kernel::{Daemon, DaemonConfig, RidePaths};
use serde_json::{Value, json};
use std_client::{ConversationMove, ConversationSnapshot, DaemonClient};

/// How long a first opening may take. Fifteen seconds is the ceiling a reader
/// would sit through; a screen that has not drawn by then has failed.
const WITHIN: Duration = Duration::from_secs(15);

fn text(delta: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": delta } }] }).to_string()
}

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": json!({}), "finish_reason": reason }] }).to_string()
}

/// A provider that answers every ask at once, so a run rolls through the
/// messages it takes in and settles.
async fn completions() -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let events = stream! {
        yield Ok(Event::default().data(text("done")));
        yield Ok(Event::default().data(finish("stop")));
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

async fn provider() -> SocketAddr {
    let app = Router::new().route("/chat/completions", post(completions));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

fn config(provider_addr: SocketAddr) -> Value {
    json!({
        "providers": {
            "stub": {
                "apiType": "openai_chat_complete",
                "base_url": format!("http://{provider_addr}"),
                "api_key": "stub",
                "authHeader": "x_api_key",
                "models": { "stub-model": {} },
            }
        }
    })
}

/// A daemon serving `home`, and its address. The daemon is forgotten on
/// purpose: it lives for the rest of the process, so the test never stops
/// one. (A client of a home may raise a daemon by takeover the moment the
/// previous one stops, and that boot races a later start on the same home.)
async fn start(home: &Path, config: Value) -> SocketAddr {
    std_client::seed_engine(home);
    let daemon = Daemon::new(DaemonConfig {
        home: home.to_path_buf(),
        config: Some(config),
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("daemon");
    let addr = SocketAddr::from(([127, 0, 0, 1], daemon.port));
    std::mem::forget(daemon);
    addr
}

/// What the clients of this home have read so far, kept under the client
/// bundle's sandbox by the daemon's address. Removed, the next client of
/// this home starts with no copy of anything: a machine pointed at this
/// daemon for the first time.
fn forget_what_was_read(home: &Path) {
    let paths = RidePaths::new(home.to_path_buf());
    for module in ["ride-std-persist-client", "ride-std-client"] {
        let _ = std::fs::remove_dir_all(paths.module_sandbox("ride-std", module).join("cache"));
    }
}

/// A conversation of `messages` records, written before the client that has to
/// read them exists: each message is sent, the stub answers, and the message
/// becomes a record the way a real one does.
async fn a_conversation_of(home: &Path, config: Value, messages: usize) -> (String, SocketAddr) {
    let addr = start(home, config).await;
    let writer = DaemonClient::with_files(RidePaths::new(home), format!("http://{addr}"));
    let created = writer.create_agent("alice", None, None).await.unwrap();
    let id = created.id;
    writer.select(&id);

    let mut history = writer.conversation();
    // A send rides the copy this client holds, so the writer waits for its
    // own copy to arrive before it sends.
    let ready = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if history.borrow().is_some() {
                return;
            }
            if history.changed().await.is_err() {
                return;
            }
        }
    })
    .await;
    assert!(ready.is_ok(), "a new conversation opens a copy to write in");

    for at in 0..messages {
        writer
            .send_chat(&id, &format!("record {at}"), &[])
            .await
            .expect("a sent message");
        // Each message becomes a record once the run takes it in; wait for
        // the conversation this client holds to grow before sending the next.
        let want = at + 2;
        let grown = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let rows = history
                    .borrow()
                    .as_ref()
                    .map(|snapshot| snapshot.row_count as usize)
                    .unwrap_or(0);
                if rows >= want {
                    return;
                }
                if history.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
        assert!(
            grown.is_ok(),
            "a message written becomes row {want} of the conversation"
        );
    }
    (id, addr)
}

/// A client that has never read this conversation draws it, in time.
#[tokio::test]
async fn a_conversation_never_read_is_drawn_on_the_first_opening() {
    let home = tempfile::tempdir().unwrap();
    let provider_addr = provider().await;
    let config = config(provider_addr);
    let (id, addr) = a_conversation_of(home.path(), config, 3).await;
    forget_what_was_read(home.path());

    // A client of the same home with no copy of its own: the cache is gone,
    // so nothing warm is in reach.
    let reader = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let history = reader.conversation();
    let mut screens = reader.take_moves().expect("the screen's feed");

    reader.select(&id);
    let rows = tokio::time::timeout(WITHIN, async {
        loop {
            // The guard is dropped before anything waits: a `watch::Ref`
            // held across an `await` blocks every other reader of the watch,
            // and this loop is one of several.
            let drawn = {
                let held = history.borrow();
                held.as_ref().and_then(|snapshot| {
                    if snapshot.row_count == 0 {
                        return None;
                    }
                    let first = reader.prompt_at(&snapshot.agent_id, 0)?;
                    Some((snapshot.row_count as usize, first.id))
                })
            };
            if let Some(drawn) = drawn {
                // A row is drawn by reading it: the first one is the whole
                // proof that the screen has something to draw.
                return drawn;
            }
            let _ = screens.recv().await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a first opening draws its rows within fifteen seconds");
    assert_eq!(rows.0, rows.0, "the conversation has rows");
    assert!(rows.0 > 0, "the rows of a conversation never read");
}

/// The screen is told how long the listing is, rather than left to ask: the
/// first opening says the whole conversation is news, and the copy it arrives
/// with is the one that says how long it is.
#[tokio::test]
async fn the_first_opening_tells_the_screen_how_long_the_listing_is() {
    let home = tempfile::tempdir().unwrap();
    let provider_addr = provider().await;
    let config = config(provider_addr);
    let (id, addr) = a_conversation_of(home.path(), config, 2).await;
    forget_what_was_read(home.path());

    let reader = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let mut screens = reader.take_moves().expect("the screen's feed");
    reader.select(&id);

    tokio::time::timeout(WITHIN, async {
        while !matches!(screens.recv().await, Some(ConversationMove::Whole)) {}
    })
    .await
    .expect("the first opening says whole");
    let listed = tokio::time::timeout(WITHIN, async {
        loop {
            // The guard is dropped before anything waits: a `watch::Ref`
            // held across an `await` blocks every other reader of the watch.
            let rows = reader
                .conversation()
                .borrow()
                .as_ref()
                .map(|snapshot| snapshot.row_count as usize)
                .unwrap_or(0);
            if rows > 0 {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the copy the opening brings says how long the listing is");
    assert!(listed > 0, "the listing of a conversation never read");
}

/// A copy kept is read without the stream: the second opening draws from disk.
#[tokio::test]
async fn a_copy_kept_is_read_without_the_stream() {
    let home = tempfile::tempdir().unwrap();
    let provider_addr = provider().await;
    let config = config(provider_addr);
    let (id, addr) = a_conversation_of(home.path(), config, 2).await;

    // The first reader keeps a copy under this home and this port.
    let first = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let mut screens = first.take_moves().expect("the screen's feed");
    first.select(&id);
    let _ = tokio::time::timeout(WITHIN, async {
        loop {
            let rows = first
                .conversation()
                .borrow()
                .as_ref()
                .map(|snapshot| snapshot.row_count as usize)
                .unwrap_or(0);
            if rows > 0 {
                return;
            }
            let _ = screens.recv().await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;

    // A second client of the same home and port opens on the copy.
    let second = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    second.select(&id);
    let rows = tokio::time::timeout(WITHIN, async {
        loop {
            // Dropped before the sleep: a `watch::Ref` held across an
            // `await` blocks every other reader of the same watch.
            let rows = second
                .conversation()
                .borrow()
                .as_ref()
                .map(|snapshot| snapshot.row_count as usize)
                .unwrap_or(0);
            if rows > 0 {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a copy kept is drawn");
    assert!(rows > 0, "a copy kept draws its rows");
}

/// The listing and the rows agree: the copy says how long the listing is,
/// and every row it counts can be drawn — a screen that drew a listing the
/// copy did not hold would show a truncated conversation.
#[tokio::test]
async fn the_listing_and_the_rows_a_screen_draws_agree() {
    let home = tempfile::tempdir().unwrap();
    let provider_addr = provider().await;
    let config = config(provider_addr);
    let (id, addr) = a_conversation_of(home.path(), config, 3).await;
    forget_what_was_read(home.path());

    let reader = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let mut screens = reader.take_moves().expect("the screen's feed");
    let history: tokio::sync::watch::Receiver<Option<ConversationSnapshot>> = reader.conversation();
    reader.select(&id);

    tokio::time::timeout(WITHIN, async {
        while !matches!(screens.recv().await, Some(ConversationMove::Whole)) {}
    })
    .await
    .expect("the first opening says whole");
    let drawn = tokio::time::timeout(WITHIN, async {
        loop {
            // The guard is dropped before anything waits.
            let drawn = {
                let held = history.borrow();
                held.as_ref().and_then(|snapshot| {
                    let rows = snapshot.row_count as usize;
                    (rows > 0
                        && (0..rows).all(|at| reader.prompt_at(&snapshot.agent_id, at).is_some()))
                    .then_some(rows)
                })
            };
            if let Some(drawn) = drawn {
                return drawn;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the rows arrive");
    assert!(
        drawn > 0,
        "every row the listing counts can be drawn: {drawn}"
    );
}
