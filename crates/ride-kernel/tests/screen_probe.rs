//! The screen the app draws, as the app listens: a client connects, takes
//! the screen's feed, then selects a conversation — and from then on every
//! frame of the selected agent's stream reaches that feed and the history a
//! row reads, without anyone first saying they read either. What a screen
//! draws is the selected agent's, and nothing else decides whether it is
//! drawn.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use ride_kernel::{DaemonClient, ReplicaHandle, RidePaths};
use serde_json::{Value, json};

async fn start_daemon(home: &Path) -> (SocketAddr, ride_kernel::Daemon) {
    let daemon = ride_kernel::Daemon::new(ride_kernel::DaemonConfig {
        home: home.to_path_buf(),
        port: 0,
        ..Default::default()
    })
    .await
    .expect("daemon");
    (SocketAddr::from(([127, 0, 0, 1], daemon.port)), daemon)
}

async fn next_part(screens: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Value {
    tokio::time::timeout(Duration::from_secs(5), screens.recv())
        .await
        .expect("a part in time")
        .expect("the feed is open")
}

async fn until_history_moves(history: &tokio::sync::watch::Receiver<Option<ReplicaHandle>>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if history.has_changed().unwrap_or(false) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the history moves in time");
}

/// The selection opens the stream, and the screen is told the listing; a
/// message the app sends comes back on the stream, and the screen is told
/// the inbox it landed in — the feed the app took carries the frames, which
/// it does however late it was taken.
#[tokio::test]
async fn the_selected_stream_reaches_the_screen_as_the_app_listens() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));

    let agent = client
        .command_json(json!({ "type": "create_agent", "name": "alice" }))
        .await
        .unwrap();
    let id = agent["raw"]["id"].as_str().unwrap().to_string();

    // The app connects, and its events take the screen's feed before any
    // conversation is selected.
    let mut screens = client.take_screens().expect("the screen's feed");
    client.select(&id);

    // The selection opens the stream: the snapshot's progress, then the
    // screen is told the listing moved.
    let mut saw_listing = false;
    for _ in 0..32 {
        let part = next_part(&mut screens).await;
        if part["kind"] == json!("moved") && part["data"]["listing"].as_u64().is_some() {
            saw_listing = true;
            break;
        }
    }
    assert!(saw_listing, "the selection tells the screen the listing");

    // A message the app sends: the inbox of the document takes it, the
    // daemon hears of the write, and the stream says so. The screen draws
    // the inbox from the live part.
    client
        .command_json(json!({
            "type": "chat",
            "agent_id": id,
            "text": "where does the stream go",
        }))
        .await
        .expect("the send");

    // The live part says only that the state beside the rows moved: what it
    // comes to is read from the history, which is where a screen asks.
    let mut saw_live = false;
    for _ in 0..32 {
        let part = next_part(&mut screens).await;
        if part["kind"] == json!("live") {
            saw_live = true;
            break;
        }
    }
    assert!(
        saw_live,
        "the screen is told the state beside the rows moved"
    );
}

/// The same frames rest in the history a row reads, though the only thing
/// that ever subscribed did so before any of it arrived — a reader is never
/// asked whether it reads before the history is kept current for it.
#[tokio::test]
async fn the_selected_stream_moves_the_history_a_reader_reads() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));

    let agent = client
        .command_json(json!({ "type": "create_agent", "name": "alice" }))
        .await
        .unwrap();
    let id = agent["raw"]["id"].as_str().unwrap().to_string();

    let mut history = client.history();
    client.select(&id);

    // The stream opens, and the copy it rests is one a row reads. The watch
    // moved once already — the selection starts the history over — so what
    // this waits for is the copy, not the news.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if client.history().borrow().is_some() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the stream rests the copy in time");
    history.borrow_and_update();

    // A message sent comes back as a frame of the stream: the watch moves
    // with it, and the copy this client holds comes to hold the turn. A
    // turn is the document's inbox at first — this agent has no model to run
    // on, so nothing takes it in and it stays where it landed — and what the
    // stream has to carry is that arrival.
    let before = client
        .history()
        .borrow()
        .as_ref()
        .map(|replica| replica.inbox().len());
    client
        .command_json(json!({ "type": "chat", "agent_id": id, "text": "hi" }))
        .await
        .expect("the send");

    until_history_moves(&history).await;
    let after = client
        .history()
        .borrow()
        .as_ref()
        .map(|replica| replica.inbox().len());
    assert!(
        after.is_some_and(|after| after > before.unwrap_or(0)),
        "the write the daemon heard moved the copy it answered: {before:?} then {after:?}"
    );
}
