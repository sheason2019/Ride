//! `[image]` stand-ins, end to end: what a draft of pictures reads as.
//!
//! A message's pictures travel as `media` URLs; `[image]` is what a screen
//! draws for each. The draft's `text` holds the words its sender wrote, and
//! nothing else, so a picture-only draft is a draft with no words in it —
//! which is what makes one picture read as exactly one stand-in.

#[path = "common/std_client.rs"]
mod std_client;

use std::net::SocketAddr;
use std::path::Path;

use ride_kernel::RidePaths;
use std_client::DaemonClient;
use std_client::view::MessageDraft;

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

/// A one-pixel PNG: the smallest picture that is one.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

/// A picture file to stage, as a client sends one.
fn picture(tag: &str) -> std::path::PathBuf {
    let path =
        std::env::temp_dir().join(format!("ride-pictures-{}-{tag}.png", uuid::Uuid::new_v4()));
    std::fs::write(&path, PNG).expect("the picture is written");
    path
}

/// The inbox this client's copy lists, once the send has landed: what a
/// screen draws its waiting lines from.
async fn waiting(client: &DaemonClient) -> Vec<MessageDraft> {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let held = client.conversation().borrow().clone();
            if let Some(snapshot) = held
                && !snapshot.inbox.is_empty()
            {
                return snapshot.inbox.to_vec();
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the inbox arrives")
}

/// A picture alone is one line on a screen: the draft holds no words, and a
/// screen's reading of it is one `[image]` — not the one its words never had
/// plus the one its picture adds.
#[tokio::test]
async fn a_draft_of_one_picture_reads_as_one_stand_in() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let id = client
        .create_agent("alice", None, None)
        .await
        .expect("create agent")
        .id;
    client.select(&id);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let image = picture("one");
    let sent = client
        .send_chat(&id, "", std::slice::from_ref(&image))
        .await;
    let _ = std::fs::remove_file(&image);
    sent.expect("the message is appended");

    let lines = waiting(&client).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        lines[0].draft_text(),
        "[image]",
        "one picture reads as one stand-in, not two: {lines:?}"
    );
}

/// A message of words alone reads as those words.
#[tokio::test]
async fn a_draft_of_words_alone_reads_as_its_words() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let id = client
        .create_agent("alice", None, None)
        .await
        .expect("create agent")
        .id;
    client.select(&id);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    client
        .send_chat(&id, "看这个", &[])
        .await
        .expect("the message is appended");

    let lines = waiting(&client).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].draft_text(), "看这个", "{lines:?}");
}

/// A send returns once its draft has landed, and a draft of pictures lands
/// like any other. What it is matched against is the entry the inbox lists:
/// the words the sender wrote, which for pictures alone is none — so the
/// send recognized its own entry instead of waiting out the timeout for a
/// draft that never came.
#[tokio::test]
async fn a_send_of_pictures_alone_lands_without_waiting_out_its_timeout() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let id = client
        .create_agent("alice", None, None)
        .await
        .expect("create agent")
        .id;
    client.select(&id);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let image = picture("lands");
    let started = std::time::Instant::now();
    let sent = client
        .send_chat(&id, "", std::slice::from_ref(&image))
        .await;
    let took = started.elapsed();
    let _ = std::fs::remove_file(&image);
    sent.expect("the message is appended");
    // The wait it can fall back on is five seconds; a draft that lands is
    // read off the copy as soon as the write comes back.
    assert!(
        took < std::time::Duration::from_secs(4),
        "a picture's send lands on its own entry, not on the timeout: {took:?}"
    );
}
