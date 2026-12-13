//! A client whose link went quiet and then came back — what a phone does when
//! it is backgrounded and returned to.
//!
//! The bug: a suspend does not break the socket. The app stops reading, the
//! frames the daemon wrote into the link are dropped, and the connection stays
//! open, so nothing on either side reports a failure. The client sits on an
//! await that will not resolve, the daemon goes on believing it is serving a
//! reader, and the conversation is dead until something outside says
//! otherwise. Two things had to be true for a redial to bring it back, and
//! both were false:
//!
//! * The hub ended the link so a redial is a new socket, and the streams it
//!   fed reopened with it. It used to keep its subscriptions across a redial
//!   unless the daemon was gone from disk, leaving every listener on a stream
//!   nothing fed.
//! * The daemon answered a re-subscribe for the conversation it already held
//!   into the stream it held, which is an orphan once its reader is gone: a
//!   subscribe is not a write, so it was swallowed — nothing applied, and
//!   nothing opened to replace the stream that stopped.
//!
//! To reproduce it faithfully there is a proxy in the middle that throws the
//! bytes away while it is stalled, exactly as a suspended process's dropped
//! buffers do, while both sockets stay open and healthy. What has to be true:
//! after the client is told to reconnect, a record written while it was not
//! reading reaches it.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_stream::stream;
use axum::Router;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_kernel::{Daemon, DaemonConfig, RidePaths};
use serde_json::{Value, json};
use std_client::DaemonClient;
use tokio::net::{TcpListener, TcpStream};

/// How long a stream may take to answer after a reconnect. A conversation that
/// is live again answers well inside this; one still hanging never does.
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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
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

/// A link that can be made into a black hole while both ends stay open: a
/// socket whose network path went away, as wifi handing over to cellular does.
///
/// This is the shape a suspend takes that no heartbeat catches. The old path
/// delivers nothing, ever, in either direction — it does not close, so there is
/// no end of stream and no error to read — while a new connection works
/// straight away. A client left on the old one is waiting on a future that will
/// not resolve.
#[derive(Clone)]
struct Stalled {
    /// Bumped by `black_hole`: a pair opened before the current floor is dead.
    floor: Arc<AtomicU64>,
    addr: SocketAddr,
}

impl Stalled {
    /// Makes every connection open now a black hole, for good. Ones opened
    /// afterwards carry bytes, which is what a fresh path does.
    fn black_hole(&self) {
        self.floor.fetch_add(1, Ordering::SeqCst);
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

/// Puts a proxy in front of `upstream`. A pair born at a generation below the
/// floor carries nothing in either direction while both sockets stay open: the
/// bytes are read and written nowhere, so nothing fails and neither end sees an
/// error. A pair born at or above the floor relays.
async fn proxy(upstream: SocketAddr) -> Stalled {
    let floor = Arc::new(AtomicU64::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let front = Stalled {
        floor: Arc::clone(&floor),
        addr,
    };
    tokio::spawn(async move {
        loop {
            let Ok((downstream, _)) = listener.accept().await else {
                return;
            };
            let Ok(up) = TcpStream::connect(upstream).await else {
                return;
            };
            // The generation this pair was born at: a `black_hole` after this
            // point kills it, one before leaves it alone.
            let generation = floor.load(Ordering::SeqCst);
            let (mut down_read, mut down_write) = downstream.into_split();
            let (mut up_read, mut up_write) = up.into_split();
            let flag = Arc::clone(&floor);
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 64 * 1024];
                loop {
                    let read =
                        match tokio::io::AsyncReadExt::read(&mut down_read, &mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => read,
                        };
                    if flag.load(Ordering::SeqCst) > generation {
                        continue;
                    }
                    if tokio::io::AsyncWriteExt::write_all(&mut up_write, &buffer[..read])
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
            let flag = Arc::clone(&floor);
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 64 * 1024];
                loop {
                    let read = match tokio::io::AsyncReadExt::read(&mut up_read, &mut buffer).await
                    {
                        Ok(0) | Err(_) => return,
                        Ok(read) => read,
                    };
                    if flag.load(Ordering::SeqCst) > generation {
                        continue;
                    }
                    if tokio::io::AsyncWriteExt::write_all(&mut down_write, &buffer[..read])
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    front
}

/// Waits for the copy this client holds to exist: a selection opens a stream,
/// and the stream is what rests the copy.
async fn until_a_copy(client: &DaemonClient) {
    tokio::time::timeout(WITHIN, async {
        loop {
            if client.conversation().borrow().is_some() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the stream rests a copy in time");
}

/// The listing this client draws, as its copy reports it.
fn rows(client: &DaemonClient) -> usize {
    client
        .conversation()
        .borrow()
        .as_ref()
        .map(|snapshot| snapshot.row_count as usize)
        .unwrap_or(0)
}

#[tokio::test]
async fn a_client_that_was_not_reading_reads_again_after_it_reconnects() {
    let provider_addr = provider().await;
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start(home.path(), config(provider_addr)).await;
    let link = proxy(addr).await;

    // The reader takes its copy through the link that will be suspended.
    let reader = DaemonClient::with_files(RidePaths::new(home.path()), link.url());
    let created = reader.create_agent("alice", None, None).await.unwrap();
    let id = created.id;
    reader.select(&id);
    until_a_copy(&reader).await;
    let before = rows(&reader);

    // The writer talks to the daemon directly, so what it writes is real.
    let writer = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    writer.select(&id);
    until_a_copy(&writer).await;

    // The path goes away: the sockets stay open, and what the daemon writes
    // into them is never delivered — the frames this reader would have read
    // are gone, and nothing reports it.
    link.black_hole();
    writer
        .send_chat(&id, "written while the reader was away", &[])
        .await
        .expect("the send");
    tokio::time::sleep(Duration::from_millis(500)).await;

    // In front again: the redial a shell asks for on resume, over a fresh path
    // that works.
    reader.reconnect();

    let grew = tokio::time::timeout(WITHIN, async {
        loop {
            if rows(&reader) > before {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        grew.is_ok(),
        "a client that reconnected reads the record written while it was not reading: \
         {before} rows before, {} after",
        rows(&reader)
    );
}

/// A redial must not take the request/response reader with it.
///
/// `rpc` is not a stream of news: its reader waits for answers by id, and a
/// request in flight when the link drops is still waiting for its answer on
/// the link that replaces it. Ending that reader would leave every such
/// request unanswered for the life of the client.
#[tokio::test]
async fn a_request_asked_across_a_redial_is_still_answered() {
    let provider_addr = provider().await;
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start(home.path(), config(provider_addr)).await;
    let url = format!("http://{addr}");

    let client = DaemonClient::with_files(RidePaths::new(home.path()), url);
    let created = client.create_agent("alice", None, None).await.unwrap();
    let id = created.id;
    client.select(&id);
    until_a_copy(&client).await;

    // Every redial, then an ordinary request — the same rpc path `send` uses.
    for _ in 0..3 {
        client.reconnect();
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let asked = tokio::time::timeout(WITHIN, async {
        client.get_agent(&id).await.map(|agent| agent.id)
    })
    .await
    .expect("a request asked after redials is answered");

    let asked = asked.expect("the daemon answers the request");
    assert_eq!(
        asked, id,
        "the answer found its waiter after the link was redialed"
    );
}

#[tokio::test]
async fn reconnecting_a_live_link_keeps_the_conversation_readable() {
    let provider_addr = provider().await;
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start(home.path(), config(provider_addr)).await;
    let url = format!("http://{addr}");

    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let created = client.create_agent("alice", None, None).await.unwrap();
    let id = created.id;
    client.select(&id);
    until_a_copy(&client).await;

    for _ in 0..3 {
        client.reconnect();
    }
    until_a_copy(&client).await;
    let before = rows(&client);

    let writer = DaemonClient::with_files(RidePaths::new(home.path()), url);
    writer.select(&id);
    until_a_copy(&writer).await;
    writer
        .send_chat(&id, "after repeated redials", &[])
        .await
        .expect("the send");

    let grew = tokio::time::timeout(WITHIN, async {
        loop {
            if rows(&client) > before {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        grew.is_ok(),
        "a link redialed repeatedly still reads what is written: {before} rows before, {} after",
        rows(&client)
    );
}
