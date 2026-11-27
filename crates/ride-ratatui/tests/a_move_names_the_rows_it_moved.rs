//! What the engine says of a run, as a screen hears it over the wire: a move
//! names the rows it moved and no others, a tool result that landed names the
//! row that asked for it, a token lands in one row — and a row's own stream
//! says nothing while its neighbours are written.

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_stream::stream;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::{Stream, StreamExt};
use ride_kernel::{Daemon, DaemonConfig, RidePaths};
use ride_ratatui::engine::{ConversationMove, DaemonClient, view::RowsMove};
use serde_json::json;
use tokio::sync::{Notify, mpsc};

/// How long a step of the run may take to reach the screen.
const WITHIN: Duration = Duration::from_secs(60);

#[derive(Clone)]
struct Provider {
    turns: Arc<AtomicUsize>,
    /// What the answer waits for: the first turn asks for the machines, and
    /// every one after waits on this, then answers in words a token at a
    /// time — so the screen sees the call and its result land on their own.
    release: Arc<Notify>,
}

async fn completions(
    State(state): State<Provider>,
    _body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let turn = state.turns.fetch_add(1, Ordering::SeqCst);
    let release = state.release.clone();
    let events = stream! {
        match turn {
            0 => {
                yield Ok(Event::default().data(
                    json!({ "choices": [{ "index": 0, "delta": { "tool_calls": [{
                        "index": 0,
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "machines", "arguments": "{}" }
                    }] } }] }).to_string(),
                ));
                yield Ok(Event::default().data(
                    json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] }).to_string(),
                ));
            }
            _ => {
                release.notified().await;
                for word in ["li", "st", "ed"] {
                    // Slower than the window the daemon gathers writes in, so
                    // each token is a move of its own.
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    yield Ok(Event::default().data(
                        json!({ "choices": [{ "index": 0, "delta": { "content": word } }] }).to_string(),
                    ));
                }
                yield Ok(Event::default().data(
                    json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }).to_string(),
                ));
            }
        }
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

/// A run whose answer is held back: a daemon with the stub model behind it,
/// a client with the new conversation selected, and the screen's feed.
struct Held {
    /// Kept: the home the daemon writes to goes when it is dropped.
    _home: tempfile::TempDir,
    client: DaemonClient,
    id: String,
    moves: mpsc::UnboundedReceiver<ConversationMove>,
    provider: Provider,
    _daemon: Daemon,
}

impl Held {
    async fn open() -> Self {
        let home = tempfile::tempdir().unwrap();
        let provider = Provider {
            turns: Arc::default(),
            release: Arc::default(),
        };
        let app = Router::new()
            .route("/chat/completions", post(completions))
            .with_state(provider.clone());
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .unwrap();
        let provider_addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let config = json!({
            "providers": {
                "mock": {
                    "apiType": "openai_chat_complete",
                    "base_url": format!("http://{provider_addr}"),
                    "api_key": "secret-key",
                    "authHeader": "bearer",
                    "models": { "mock-model": {} },
                }
            }
        });
        let daemon = Daemon::new(DaemonConfig {
            home: home.path().to_path_buf(),
            config: Some(config),
            port: 0,
            ..DaemonConfig::default()
        })
        .await
        .expect("daemon boots");

        let url = format!("http://127.0.0.1:{}", daemon.port);
        let client = DaemonClient::with_files(RidePaths::new(home.path()), url);
        let agent = client
            .create_agent("alice", Some("mock-model"), None)
            .await
            .expect("agent");
        let id = agent.id;
        client.select(&id);
        let moves = client.take_moves().expect("the screen's feed");
        Self {
            _home: home,
            client,
            id,
            moves,
            provider,
            _daemon: daemon,
        }
    }

    /// How many records the copy holds.
    fn rows(&self) -> usize {
        self.client
            .conversation()
            .borrow()
            .as_ref()
            .map(|snapshot| snapshot.row_count as usize)
            .unwrap_or(0)
    }

    fn busy(&self) -> bool {
        self.client
            .conversation()
            .borrow()
            .as_ref()
            .is_some_and(|snapshot| snapshot.is_busy)
    }

    /// Waits until the copy holds `rows` records, then until what they made
    /// of the feed has arrived.
    async fn until_rows(&self, rows: usize) {
        tokio::time::timeout(WITHIN, async {
            while self.rows() < rows {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the records reach the copy");
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    /// Lets the answer start.
    fn release(&self) {
        self.provider.release.notify_one();
    }

    /// Every `rows` move the feed holds, in the order they came.
    fn rows_moved(&mut self) -> Vec<RowsMove> {
        let mut rows = Vec::new();
        while let Ok(moved) = self.moves.try_recv() {
            if let ConversationMove::Rows(moved) = moved {
                rows.push(moved);
            }
        }
        rows
    }
}

/// The rows these moves name.
fn named<'a>(rows: impl IntoIterator<Item = &'a RowsMove>) -> BTreeSet<u64> {
    rows.into_iter()
        .flat_map(|moved| moved.changed.iter().copied())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_names_the_rows_it_moved() {
    let mut held = Held::open().await;
    // The selection of an empty conversation says whole, and nothing after
    // that: a listing nothing joined has nothing to say.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let opening: Vec<ConversationMove> =
        std::iter::from_fn(|| held.moves.try_recv().ok()).collect();
    assert!(opening.contains(&ConversationMove::Whole), "{opening:?}");
    assert!(
        opening
            .iter()
            .all(|moved| !matches!(moved, ConversationMove::Rows(_))),
        "{opening:?}"
    );

    held.client
        .send_chat(&held.id, "list the machines", &[])
        .await
        .expect("the send");
    // The ask, the call and its result land; the answer waits.
    held.until_rows(3).await;
    let asked = held.rows_moved();
    assert!(!asked.is_empty(), "the call and its result are news");
    let last = asked.last().expect("a move");
    assert_eq!(last.listing, Some(3), "{asked:?}");
    assert!(
        last.changed.contains(&1),
        "the row that asked is named by the move its result landed in: {asked:?}"
    );
    assert_eq!(named(&asked), BTreeSet::from([0, 1, 2]), "{asked:?}");

    held.release();
    tokio::time::timeout(WITHIN, async {
        while held.rows() < 4 || held.busy() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run settles");
    tokio::time::sleep(Duration::from_millis(400)).await;
    let answered = held.rows_moved();
    assert!(
        answered
            .iter()
            .any(|moved| moved.listing == Some(4) && moved.changed.contains(&3)),
        "the answer joins as the fourth record, and is named: {answered:?}"
    );
    assert!(
        answered.iter().any(|moved| moved.listing.is_none()),
        "a token lands in one row and names no listing: {answered:?}"
    );
    // Every move of the run names rows the listing holds, each once.
    let run: Vec<&RowsMove> = asked.iter().chain(&answered).collect();
    for moved in &run {
        let listed = moved.listing.unwrap_or(4);
        assert!(listed <= 4 && !moved.changed.is_empty(), "{moved:?}");
        assert!(
            moved.changed.windows(2).all(|pair| pair[0] < pair[1]),
            "{moved:?}"
        );
    }
    assert_eq!(named(run), BTreeSet::from([0, 1, 2, 3]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_is_told_only_when_it_itself_moved() {
    let mut held = Held::open().await;
    held.client
        .send_chat(&held.id, "list the machines", &[])
        .await
        .expect("the send");
    held.until_rows(3).await;
    let _ = held.rows_moved();

    // Two rows watch themselves: the ask, which is settled, and the place
    // the answer will be written into.
    let mut ask = held.client.watch_row(&held.id, 0);
    let mut answer = held.client.watch_row(&held.id, 3);
    // A stream may say once that it is open. That is no row's news.
    let _ = tokio::time::timeout(Duration::from_millis(300), ask.next()).await;
    let _ = tokio::time::timeout(Duration::from_millis(300), answer.next()).await;

    held.release();
    tokio::time::timeout(WITHIN, async {
        while held.rows() < 4 || held.busy() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run settles");
    // The answer is written into its own row: that row is told, and the ask
    // beside it is not.
    let told = tokio::time::timeout(WITHIN, answer.next()).await;
    assert!(
        matches!(told, Ok(Some(()))),
        "the row being written is told"
    );
    let quiet = tokio::time::timeout(Duration::from_millis(500), ask.next()).await;
    assert!(quiet.is_err(), "a row that did not move was told it had");
}
