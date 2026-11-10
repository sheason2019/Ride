//! What the client actually sends.
//!
//! The client's own unit tests assert the strings it builds, which is not
//! the same claim as the server receiving a well-formed request. A helper
//! that takes a path and a caller that hands it a format string look
//! alike, and nothing but a real round trip tells them apart.

use std::net::SocketAddr;
use std::path::Path;

use futures::StreamExt;
use ride_daemon::DaemonClient;
use ride_daemon::RidePaths;
use ride_daemon::agents::AgentChange;
use ride_daemon::credential::TokenIssuer;
use ride_daemon::http::ApiError;
use ride_daemon::prompts::Frame;

async fn start_daemon(home: &Path) -> (SocketAddr, ride_daemon::Daemon) {
    let daemon = ride_daemon::Daemon::new(ride_daemon::DaemonConfig {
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

    let elsewhere = ride_daemon::RidePaths::new(tempfile::tempdir().unwrap().keep());
    TokenIssuer::new(&elsewhere.jwt_key()).unwrap();
    let stranger = DaemonClient::with_files(elsewhere, url.clone());
    let refused = stranger
        .agents
        .create("alice", None, None)
        .await
        .expect_err("another key's token");
    assert_eq!(status(&refused), Some(401), "{refused}");

    let key = ride_daemon::RidePaths::new(home.path()).jwt_key();
    let token = TokenIssuer::load(&key)
        .unwrap()
        .issue_access(std::time::Duration::from_secs(60))
        .unwrap();
    DaemonClient::with_token(url, token)
        .agents
        .create("alice", None, None)
        .await
        .expect("a client with the daemon's token is served");
}

fn status(err: &ApiError) -> Option<u16> {
    match err {
        ApiError::Api { status, .. } => Some(*status),
        _ => None,
    }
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
    let agent = client
        .agents
        .create("alice", None, None)
        .await
        .expect("create agent");
    let id = &agent.record.id;
    client.select(id);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // A one-pixel PNG: the smallest picture that is one.
    let png: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    client
        .prompts
        .chat(
            id,
            &[ride_kernel::ContentBlock::Image {
                source: ride_kernel::ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data,
                },
            }],
        )
        .await
        .expect("the message is appended");

    // The document this client holds names the picture, and holds no bytes:
    // what the queue carries is a reference, and the file behind it is the
    // daemon's.
    let named = client.prompts.inbox_lines(id);
    assert_eq!(named.len(), 1, "{named:?}");
    let relative = ride_runtime::content_path(png);
    let held = named[0].text.clone();
    assert!(held.contains("[image]"), "a picture reads as one: {held:?}");
    // The bytes are the daemon's, under the agent's media directory, by the
    // name the document would give them.
    let kept = home
        .path()
        .join("agents")
        .join(id)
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
    let client = DaemonClient::with_files(
        ride_daemon::RidePaths::new(home.path()),
        format!("http://{addr}"),
    );

    let agent = client
        .agents
        .create("alice", None, None)
        .await
        .expect("create agent");
    let id = &agent.record.id;
    let Some(Ok(AgentChange::Snapshot(listed))) = client.agents.changes().next().await else {
        panic!("the agents' stream opens with every agent");
    };
    assert!(listed.iter().any(|listed| &listed.record.id == id));

    let mut opening = client.prompts.events(id);
    let first = opening
        .next()
        .await
        .expect("a first step")
        .expect("a step that reads");
    let Frame::Update { update: document } = first else {
        panic!("the opening carries the document: {first:?}");
    };
    let second = opening
        .next()
        .await
        .expect("the opening ends")
        .expect("a frame that reads");
    assert!(
        matches!(second, Frame::Ready { .. }),
        "the opening ends with ready: {second:?}"
    );
    drop(opening);
    client
        .prompts
        .apply_update(id, &document)
        .await
        .expect("the document whole");
    client.select(id);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let held = client.prompts.view_of(id).expect("the copy is held");
    assert_eq!(held.row_count(), 0);
    let mut second = client.prompts.events(id);
    let ready = second
        .next()
        .await
        .expect("the second opening ends")
        .expect("a step that reads");
    assert!(
        matches!(ready, Frame::Ready { .. }),
        "a version this copy holds needs no document: {ready:?}"
    );
    client.prompts.interrupt(id).await.expect("interrupt");

    // Everything a client asks for is the document's: the send returns once
    // the write is in this client's copy, before the daemon weighs in. An
    // agent without a model cannot take a turn in, so the message stays in
    // the inbox rather than failing synchronously.
    let text = [ride_kernel::ContentBlock::Text { text: "hi".into() }];
    client
        .prompts
        .chat(id, &text)
        .await
        .expect("an optimistic chat");
    let queued = client.prompts.inbox_lines(id);
    assert_eq!(
        queued.len(),
        1,
        "the optimistic chat waits in the inbox: {queued:?}"
    );
    assert!(queued[0].text.contains("hi"), "{queued:?}");

    // A new agent is a fact of the listing, and the change the daemon pushes
    // names it. Nothing is answered back — the new agent is the one the
    // listing grows with.
    let mut changes = client.agents.changes();
    let created = client
        .agents
        .create("bob", None, None)
        .await
        .expect("create bob")
        .record
        .id;
    // The stream a fresh reader opens carries the listing whole, and the
    // agents after that one at a time: "bob" arrives as either, and the one
    // thing that matters is that it is there.
    loop {
        let Some(Ok(change)) = changes.next().await else {
            panic!("the agents' stream broke off");
        };
        let found = match &change {
            AgentChange::Snapshot(listed) => listed.iter().any(|one| one.record.name == "bob"),
            AgentChange::Changed(made) => made.record.name == "bob",
            _ => false,
        };
        if found {
            break;
        }
    }

    assert_eq!(
        client.agents.delete(&created).await.expect("delete"),
        vec![created.clone()]
    );
    let gone = client
        .prompts
        .events(&created)
        .next()
        .await
        .expect("the stream says why it ends")
        .expect_err("a deleted agent is gone");
    assert_eq!(status(&gone), Some(404), "{gone}");
}

/// When the daemon serving a home stops, a client sharing that home claims
/// `daemon.lock`, brings a new daemon up on the same port and keeps going
/// without reporting a daemon break.
#[tokio::test]
async fn a_client_takes_over_when_the_daemon_hosting_its_home_stops() {
    let home = tempfile::tempdir().unwrap();
    let paths = ride_daemon::RidePaths::new(home.path());
    let (addr, daemon) = start_daemon(home.path()).await;
    let url = format!("http://{addr}");

    let client = DaemonClient::with_files(paths.clone(), url.clone());
    client
        .agents
        .create("alice", None, None)
        .await
        .expect("alice");
    let mut list = client.agent_list();
    list.wait_for(|agents| agents.as_ref().is_some_and(|a| !a.is_empty()))
        .await
        .expect("alice listed");

    drop(daemon);

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if ride_daemon::Daemon::running_url(&paths).as_deref() == Some(url.as_str())
                && client.agents.create("bob", None, None).await.is_ok()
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
    assert_eq!(client.errors().borrow().daemon(), None);
}

#[tokio::test]
async fn daemon_and_client_modules_sync_over_the_single_shared_link_socket() {
    use futures::future::BoxFuture;
    use ride_kernel::{Bus, BusModule, Capability, Frame as KernelFrame, ModuleManifest};
    use std::sync::{Arc, Mutex};

    struct DaemonEchoModule;

    impl BusModule for DaemonEchoModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("daemon-echo")
                .with_capability(Capability::sync("sync.echo"))
                .with_subscription("link.frame:client.ping")
        }

        fn on_event(
            &self,
            bus: &Bus,
            _topic: &str,
            event: KernelFrame,
        ) -> BoxFuture<'_, Result<KernelFrame, String>> {
            let bus = bus.clone();
            Box::pin(async move {
                let mut reply = b"pong:".to_vec();
                reply.extend_from_slice(&event.body);
                let _ = bus.link_send(KernelFrame::new("daemon.pong", reply));
                Ok(event)
            })
        }
    }

    struct ClientPingModule {
        received: Arc<Mutex<Vec<String>>>,
    }

    impl BusModule for ClientPingModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::client("client-ping")
                .with_capability(Capability::sync("sync.echo"))
                .with_subscription("link.frame:daemon.pong")
        }

        fn on_event(
            &self,
            _bus: &Bus,
            _topic: &str,
            event: KernelFrame,
        ) -> BoxFuture<'_, Result<KernelFrame, String>> {
            let text = String::from_utf8_lossy(&event.body).into_owned();
            self.received.lock().unwrap().push(text);
            Box::pin(async move { Ok(event) })
        }
    }

    let home = tempfile::tempdir().unwrap();
    let (addr, daemon) = start_daemon(home.path()).await;
    daemon
        .orchestrator()
        .mount_module(Arc::new(DaemonEchoModule));

    let received = Arc::new(Mutex::new(Vec::new()));
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    client
        .orchestrator()
        .mount_module(Arc::new(ClientPingModule {
            received: received.clone(),
        }));

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if client
                .orchestrator()
                .bus()
                .link_send(KernelFrame::new("client.ping", b"hello".to_vec()))
                .is_ok()
                && !received.lock().unwrap().is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("daemon and client modules synced over /api/link");

    assert_eq!(received.lock().unwrap()[0], "pong:hello");
}
