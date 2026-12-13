//! The screen the app draws, as the app listens: a client connects, takes
//! the screen's feed, then selects a conversation — and from then on every
//! frame of the selected agent's stream reaches that feed and the history a
//! row reads, without anyone first saying they read either. What a screen
//! draws is the selected agent's, and nothing else decides whether it is
//! drawn.

#[path = "common/std_client.rs"]
mod std_client;

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use ride_kernel::RidePaths;

use std_client::{ConversationMove, ConversationSnapshot, DaemonClient};

async fn start_daemon(home: &Path) -> (SocketAddr, ride_kernel::Daemon) {
    std_client::seed_engine(home);
    let daemon = ride_kernel::Daemon::new(ride_kernel::DaemonConfig {
        home: home.to_path_buf(),
        port: 0,
        ..Default::default()
    })
    .await
    .expect("daemon");
    (SocketAddr::from(([127, 0, 0, 1], daemon.port)), daemon)
}

async fn next_part(
    screens: &mut tokio::sync::mpsc::UnboundedReceiver<ConversationMove>,
) -> ConversationMove {
    tokio::time::timeout(Duration::from_secs(5), screens.recv())
        .await
        .expect("a part in time")
        .expect("the feed is open")
}

async fn until_history_moves(history: &tokio::sync::watch::Receiver<Option<ConversationSnapshot>>) {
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

/// The selection opens the stream, and the screen is told the whole
/// conversation; a message the app sends comes back on the stream, and the
/// screen is told the inbox it landed in — the feed the app took carries the
/// frames, which it does however late it was taken.
#[tokio::test]
async fn the_selected_stream_reaches_the_screen_as_the_app_listens() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));

    let agent = client.create_agent("alice", None, None).await.unwrap();
    let id = agent.id;

    // The app connects, and its events take the screen's feed before any
    // conversation is selected.
    let mut screens = client.take_moves().expect("the screen's feed");
    client.select(&id);

    // The selection opens the stream: the screen is told the whole
    // conversation is news, empty as it is. Nothing joined, so no listing
    // is named on its own.
    let mut saw_whole = false;
    for _ in 0..32 {
        let part = next_part(&mut screens).await;
        if matches!(&part, ConversationMove::Whole) {
            saw_whole = true;
            break;
        }
    }
    assert!(saw_whole, "the selection tells the screen");

    // A message the app sends: the inbox of the document takes it, the
    // daemon hears of the write, and the stream says so. The screen draws
    // the inbox from the live part.
    client
        .send_chat(&id, "where does the stream go", &[])
        .await
        .expect("the send");

    // The live part says only that the state beside the rows moved: what it
    // comes to is read from the history, which is where a screen asks. No
    // row is named for it: a message in the inbox moves no row and no
    // listing.
    let mut saw_live = false;
    for _ in 0..32 {
        let part = next_part(&mut screens).await;
        assert!(
            !matches!(&part, ConversationMove::Rows(_)),
            "a message that only landed in the inbox moved rows: {part:?}"
        );
        if matches!(part, ConversationMove::Live) {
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

    let agent = client.create_agent("alice", None, None).await.unwrap();
    let id = agent.id;

    let mut history = client.conversation();
    client.select(&id);

    // The stream opens, and the copy it rests is one a row reads. The watch
    // moved once already — the selection starts the history over — so what
    // this waits for is the copy, not the news.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if client.conversation().borrow().is_some() {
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
        .conversation()
        .borrow()
        .as_ref()
        .map(|snapshot| snapshot.inbox.len());
    client.send_chat(&id, "hi", &[]).await.expect("the send");

    until_history_moves(&history).await;
    let after = client
        .conversation()
        .borrow()
        .as_ref()
        .map(|snapshot| snapshot.inbox.len());
    assert!(
        after.is_some_and(|after| after > before.unwrap_or(0)),
        "the write the daemon heard moved the copy it answered: {before:?} then {after:?}"
    );
}

/// A screen that only looks at the history when it draws — borrowing the
/// receiver and dropping it each time — still sees the copy the stream
/// rested.
#[tokio::test]
async fn a_reader_that_only_peeks_sees_the_copy() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));

    let agent = client.create_agent("alice", None, None).await.unwrap();
    client.select(&agent.id);

    // No receiver is held across the wait: each look is a fresh `history()`.
    tokio::time::timeout(Duration::from_secs(5), async {
        while client.conversation().borrow().is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the copy reaches a reader that only peeks");
}

/// A send returns with the message already in the copy a screen reads: the
/// engine answers with the conversation, and the caller takes it as it is.
#[tokio::test]
async fn a_send_returns_with_its_message_in_the_history() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));

    let agent = client.create_agent("alice", None, None).await.unwrap();
    client.select(&agent.id);
    // The selected conversation's copy is open.
    tokio::time::timeout(Duration::from_secs(5), async {
        while client.conversation().borrow().is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the copy is open");

    client
        .send_chat(&agent.id, "already here", &[])
        .await
        .expect("the send");

    let held = client
        .conversation()
        .borrow()
        .as_ref()
        .map(|snapshot| snapshot.inbox.to_vec());
    assert_eq!(
        held.as_deref().map(<[_]>::len),
        Some(1),
        "the sent message is in the copy the moment the send returns: {held:?}"
    );
}
