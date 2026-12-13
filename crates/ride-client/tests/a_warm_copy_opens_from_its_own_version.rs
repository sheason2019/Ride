//! A conversation this client already holds a copy of, opened again.
//!
//! The fix under test: `select` seeds `server_vv` from the cached copy before
//! the stream opens, so the subscription asks from the version the client
//! stands at and the daemon answers with the delta — not the whole snapshot.
//!
//! What has to be true: a reader whose cache holds the conversation opens it
//! and draws the same rows a cold reader would, and a second opening after the
//! writer adds a record sees the new record (the delta path converges). The
//! cold path is covered by `a_conversation_never_read_is_drawn`; this is the
//! warm path that fix repairs.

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
use std_client::{ConversationSnapshot, DaemonClient};

const WITHIN: Duration = Duration::from_secs(20);

fn text(delta: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": delta } }] }).to_string()
}

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": json!({}), "finish_reason": reason }] }).to_string()
}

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

async fn start(home: &Path, config: Value) -> (SocketAddr, Daemon) {
    std_client::seed_engine(home);
    let daemon = Daemon::new(DaemonConfig {
        home: home.to_path_buf(),
        config: Some(config),
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("daemon");
    (SocketAddr::from(([127, 0, 0, 1], daemon.port)), daemon)
}

async fn wait_rows(
    history: &mut tokio::sync::watch::Receiver<Option<ConversationSnapshot>>,
    want: usize,
) -> usize {
    tokio::time::timeout(WITHIN, async {
        loop {
            let rows = history
                .borrow()
                .as_ref()
                .map(|snapshot| snapshot.row_count as usize)
                .unwrap_or(0);
            if rows >= want {
                return rows;
            }
            if history.changed().await.is_err() {
                return rows;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("rows did not reach {want} in time"))
}

/// A warm reader — one whose cache already holds the conversation — opens it
/// and draws the rows, then sees a record the writer adds afterwards. The
/// delta path (seeded vv) must converge exactly as the whole-snapshot path.
#[tokio::test]
async fn a_warm_copy_opens_from_its_own_version_and_converges() {
    let home = tempfile::tempdir().unwrap();
    let provider_addr = provider().await;
    let config = config(provider_addr);

    // Writer establishes the conversation and its cache on this home.
    let (addr, _daemon) = start(home.path(), config.clone()).await;
    let writer = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let created = writer.create_agent("alice", None, None).await.unwrap();
    let id = created.id;
    writer.select(&id);
    let mut wh = writer.conversation();
    // A new conversation opens an empty copy to write in; wait for the copy,
    // not for rows (there are none until a message is sent).
    tokio::time::timeout(WITHIN, async {
        loop {
            if wh.borrow().is_some() {
                return;
            }
            if wh.changed().await.is_err() {
                return;
            }
        }
    })
    .await
    .expect("a new conversation opens a copy");
    writer.send_chat(&id, "first", &[]).await.unwrap();
    wait_rows(&mut wh, 2).await;
    writer.send_chat(&id, "second", &[]).await.unwrap();
    wait_rows(&mut wh, 3).await;
    // Let the cache writer flush the snapshot to disk (keep window).
    tokio::time::sleep(Duration::from_secs(2)).await;
    drop(writer);

    // A fresh reader of the same home: its cache holds the conversation the
    // writer left. select must seed server_vv from that copy.
    let reader = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let mut rh = reader.conversation();
    reader.select(&id);
    let rows = wait_rows(&mut rh, 3).await;
    assert!(rows >= 3, "a warm opening draws the rows the cache held");

    // The writer adds one more; the warm reader's delta path must pick it up.
    let writer2 = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    writer2.select(&id);
    let mut w2h = writer2.conversation();
    wait_rows(&mut w2h, 3).await;
    writer2.send_chat(&id, "third", &[]).await.unwrap();
    wait_rows(&mut w2h, 4).await;

    let rows = wait_rows(&mut rh, 4).await;
    assert!(
        rows >= 4,
        "the warm reader converges on the record added after it opened"
    );
}
