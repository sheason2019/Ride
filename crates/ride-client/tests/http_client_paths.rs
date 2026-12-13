//! What the client actually sends.
//!
//! The client's own unit tests assert the strings it builds, which is not
//! the same claim as the server receiving a well-formed request. A helper
//! that takes a path and a caller that hands it a format string look
//! alike, and nothing but a real round trip tells them apart.

#[path = "common/std_client.rs"]
mod std_client;

use std::net::SocketAddr;
use std::path::Path;

use ride_kernel::RidePaths;

use std_client::DaemonClient;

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

/// A client gets in with a token the daemon's key signed, and with nothing
/// else — from wherever its requests come, loopback included.
#[tokio::test]
async fn a_client_gets_in_only_with_a_token_the_daemon_signed() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let url = format!("http://{addr}");

    let elsewhere = RidePaths::new(tempfile::tempdir().unwrap().keep());
    DaemonClient::token_new(elsewhere.root()).unwrap();
    let stranger = DaemonClient::with_files(elsewhere, url.clone());
    let refused = stranger
        .create_agent("alice", None, None)
        .await
        .expect_err("another key's token");
    assert_eq!(refused.status(), Some(401), "{refused}");

    let paths = RidePaths::new(home.path());
    let token = DaemonClient::token_issue(paths.root(), 60).unwrap();
    DaemonClient::with_token(url, token)
        .create_agent("alice", None, None)
        .await
        .expect("a client with the daemon's token is served");
}

/// A client's paths carry an agent id, so every one of them is a format
/// string that must be interpolated. If a caller hands `url` a literal
/// `{agent_id}`, the server sees an id by that name and answers 404 — which
/// is indistinguishable, from the client, from an agent that is gone.
///
/// This walks the paths rather than asserting on strings: the id here is
/// real, and a request that survives to `200` — or to a refusal only the
/// handler can give — is a request the server matched against a real route.
/// A picture a client sends is kept as a file the daemon holds, and the
/// document names it rather than carrying it: what every side syncs is one
/// line, and the bytes are read once, from the file the line names.
#[tokio::test]
async fn a_picture_is_kept_as_a_file_the_document_names() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    let url = format!("http://{addr}");
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let created = client
        .create_agent("alice", None, None)
        .await
        .expect("create agent");
    let id = created.id;
    client.select(&id);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // A one-pixel PNG: the smallest picture that is one.
    let png: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    let image = std::env::temp_dir().join(format!("ride-http-client-{}.png", uuid::Uuid::new_v4()));
    std::fs::write(&image, png).expect("the picture is written");
    let sent = client
        .send_chat(&id, "", std::slice::from_ref(&image))
        .await;
    let _ = std::fs::remove_file(&image);
    sent.expect("the message is appended");

    // The document this client holds names the picture, and holds no bytes:
    // what the queue carries is a reference, and the file behind it is the
    // daemon's.
    let named = tokio::time::timeout(std::time::Duration::from_secs(5), async {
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
    .expect("the inbox arrives");
    assert_eq!(named.len(), 1, "{named:?}");
    let hex: String = {
        use sha2::Digest;
        sha2::Sha256::digest(png)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    let relative = format!("images/{hex}.png");
    // A picture alone is one line on a screen, and its draft holds no words:
    // the `[image]` is the screen's reading of `media`, so a draft of one
    // picture reads as one stand-in — not one from the words it never had
    // and one from the picture beside them.
    assert_eq!(
        named[0].text, "",
        "a picture alone puts no words in the draft: {named:?}"
    );
    assert_eq!(
        named[0].draft_text(),
        "[image]",
        "one picture reads as one stand-in: {named:?}"
    );
    // The bytes are the daemon's, under the agent's media directory, by the
    // name the document would give them.
    let kept = RidePaths::new(home.path())
        .module_sandbox("ride-std", "ride-std-workspace")
        .join("agents")
        .join(&id)
        .join("media")
        .join(&relative);
    assert!(
        kept.is_file(),
        "the picture is a file the daemon keeps: {}",
        kept.display()
    );
    assert_eq!(std::fs::read(&kept).unwrap(), png);
}

#[tokio::test]
async fn an_id_reaches_the_server_intact_through_every_path() {
    let home = tempfile::tempdir().unwrap();
    let (addr, _daemon) = start_daemon(home.path()).await;
    // This machine's client: it signs its tokens with the daemon's key.
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));

    let created = client
        .create_agent("alice", None, None)
        .await
        .expect("create agent");
    let id = created.id;
    let mut list = client.agent_list();
    list.wait_for(|agents| {
        agents
            .as_ref()
            .is_some_and(|list| list.iter().any(|one| one.id == id))
    })
    .await
    .expect("the listing carries every agent");

    client.select(&id);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if client.conversation().borrow().is_some() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the opening rests a copy");
    let rows = client
        .conversation()
        .borrow()
        .as_ref()
        .map(|snapshot| snapshot.row_count as usize)
        .unwrap_or_default();
    assert_eq!(rows, 0);
    client.interrupt(&id).await.expect("interrupt");

    // Everything a client asks for is the document's: the send returns once
    // the write is in this client's copy, before the daemon weighs in. An
    // agent without a model cannot take a turn in, so the message stays in
    // the inbox rather than failing synchronously.
    client
        .send_chat(&id, "hi", &[])
        .await
        .expect("an optimistic chat");
    let queued = tokio::time::timeout(std::time::Duration::from_secs(5), async {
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
    .expect("the inbox arrives");
    assert_eq!(
        queued.len(),
        1,
        "the optimistic chat waits in the inbox: {queued:?}"
    );
    assert!(queued[0].text.contains("hi"), "{queued:?}");

    // A new agent is a fact of the listing, and the change the daemon pushes
    // names it. Nothing is answered back — the new agent is the one the
    // listing grows with.
    let made = client
        .create_agent("bob", None, None)
        .await
        .expect("create bob");
    let created = made.id;
    list.wait_for(|agents| {
        agents
            .as_ref()
            .is_some_and(|list| list.iter().any(|one| one.id == created))
    })
    .await
    .expect("the listing grows with bob");

    let deleted = client.delete_agent(&created).await.expect("delete");
    assert_eq!(deleted, vec![created.clone()]);
    client.select(&created);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if client
                .errors()
                .borrow()
                .as_ref()
                .is_some_and(|err| err.status() == Some(404))
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a deleted agent is gone");
}

/// When the daemon serving a home stops, a client sharing that home claims
/// `daemon.lock`, brings a new daemon up on the same port and keeps going
/// without reporting a daemon break.
#[tokio::test]
async fn a_client_takes_over_when_the_daemon_hosting_its_home_stops() {
    let home = tempfile::tempdir().unwrap();
    let paths = RidePaths::new(home.path());
    let (addr, daemon) = start_daemon(home.path()).await;
    let url = format!("http://{addr}");

    let client = DaemonClient::with_files(paths.clone(), url.clone());
    client
        .create_agent("alice", None, None)
        .await
        .expect("alice");
    let mut list = client.agent_list();
    list.wait_for(|agents| agents.as_ref().is_some_and(|a| !a.is_empty()))
        .await
        .expect("alice listed");

    drop(daemon);

    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            if ride_kernel::Daemon::running_url(&paths).as_deref() == Some(url.as_str())
                && client.create_agent("bob", None, None).await.is_ok()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("client took over the daemon on the same port");

    list.wait_for(|agents| agents.as_ref().is_some_and(|a| a.len() == 2))
        .await
        .expect("both agents listed by the new daemon");
    assert_eq!(*client.errors().borrow(), None);
}
