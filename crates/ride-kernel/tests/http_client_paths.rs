//! What the client actually sends.
//!
//! The client's own unit tests assert the strings it builds, which is not
//! the same claim as the server receiving a well-formed request. A helper
//! that takes a path and a caller that hands it a format string look
//! alike, and nothing but a real round trip tells them apart.

use std::net::SocketAddr;
use std::path::Path;

use futures::StreamExt;
use ride_kernel::{DaemonClient, Frame, RidePaths};
use serde_json::json;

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
        .command_json(json!({ "type": "create_agent", "name": "alice" }))
        .await
        .expect_err("another key's token");
    assert_eq!(refused.status(), Some(401), "{refused}");

    let paths = RidePaths::new(home.path());
    let token = DaemonClient::token_issue(paths.root(), 60).unwrap();
    DaemonClient::with_token(url, token)
        .command_json(json!({ "type": "create_agent", "name": "alice" }))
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
        .command_json(json!({ "type": "create_agent", "name": "alice" }))
        .await
        .expect("create agent");
    let id = created["raw"]["id"].as_str().expect("an id").to_string();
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
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    client
        .command_json(json!({
            "type": "chat",
            "agent_id": id,
            "text": "",
            "attachments": [{ "media_type": "image/png", "data": data }],
        }))
        .await
        .expect("the message is appended");

    // The document this client holds names the picture, and holds no bytes:
    // what the queue carries is a reference, and the file behind it is the
    // daemon's.
    let doc = client
        .command_json(json!({ "type": "inspect_doc", "agent_id": id }))
        .await
        .expect("the document opens");
    let named = doc["inbox_lines"].as_array().cloned().unwrap_or_default();
    assert_eq!(named.len(), 1, "{named:?}");
    let relative = DaemonClient::content_path(png);
    let held = named[0]["text"].as_str().unwrap_or_default();
    assert!(held.contains("[image]"), "a picture reads as one: {held:?}");
    // The bytes are the daemon's, under the agent's media directory, by the
    // name the document would give them.
    let kept = RidePaths::new(home.path())
        .bundle_sandbox("ride-std")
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
        .command_json(json!({ "type": "create_agent", "name": "alice" }))
        .await
        .expect("create agent");
    let id = created["raw"]["id"].as_str().expect("an id").to_string();
    let Some(Ok(listed)) = client.agents_stream().next().await else {
        panic!("the agents' stream opens with every agent");
    };
    assert_eq!(listed["kind"], json!("snapshot"), "{listed:?}");
    assert!(
        listed["data"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|one| one["id"] == json!(id)),
        "{listed:?}"
    );

    let mut opening = client.prompts_stream(&id);
    let first = opening
        .next()
        .await
        .expect("a first step")
        .expect("a step that reads");
    assert_eq!(
        first["type"],
        json!("update"),
        "the opening carries the document: {first:?}"
    );
    let document = first["update"]
        .as_str()
        .expect("the opening carries the document")
        .to_string();
    let second = opening
        .next()
        .await
        .expect("the opening ends")
        .expect("a frame that reads");
    assert_eq!(
        second["type"],
        json!("ready"),
        "the opening ends with ready: {second:?}"
    );
    drop(opening);
    client
        .prompts_apply(&id, &document)
        .await
        .expect("the document whole");
    client.select(&id);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let held = client
        .command_json(json!({ "type": "inspect_doc", "agent_id": id }))
        .await
        .expect("the document opens");
    assert_eq!(held["row_count"], json!(0));
    let mut second = client.prompts_stream(&id);
    let ready = second
        .next()
        .await
        .expect("the second opening ends")
        .expect("a step that reads");
    assert_eq!(
        ready["type"],
        json!("ready"),
        "a version this copy holds needs no document: {ready:?}"
    );
    client
        .command_json(json!({ "type": "interrupt", "agent_id": id }))
        .await
        .expect("interrupt");

    // Everything a client asks for is the document's: the send returns once
    // the write is in this client's copy, before the daemon weighs in. An
    // agent without a model cannot take a turn in, so the message stays in
    // the inbox rather than failing synchronously.
    client
        .command_json(json!({ "type": "chat", "agent_id": id, "text": "hi" }))
        .await
        .expect("an optimistic chat");
    let queued = client
        .command_json(json!({ "type": "inspect_doc", "agent_id": id }))
        .await
        .expect("the document opens");
    let queued = queued["inbox_lines"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        queued.len(),
        1,
        "the optimistic chat waits in the inbox: {queued:?}"
    );
    assert!(
        queued[0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("hi"),
        "{queued:?}"
    );

    // A new agent is a fact of the listing, and the change the daemon pushes
    // names it. Nothing is answered back — the new agent is the one the
    // listing grows with.
    let mut changes = client.agents_stream();
    let made = client
        .command_json(json!({ "type": "create_agent", "name": "bob" }))
        .await
        .expect("create bob");
    let created = made["raw"]["id"].as_str().expect("an id").to_string();
    // The stream a fresh reader opens carries the listing whole, and the
    // agents after that one at a time: "bob" arrives as either, and the one
    // thing that matters is that it is there.
    loop {
        let Some(Ok(change)) = changes.next().await else {
            panic!("the agents' stream broke off");
        };
        let found = match change["kind"].as_str() {
            Some("snapshot") => change["data"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|one| one["name"] == json!("bob")),
            Some("changed") => change["data"]["name"] == json!("bob"),
            _ => false,
        };
        if found {
            break;
        }
    }

    let deleted = client
        .command_json(json!({ "type": "delete_agent", "id": created }))
        .await
        .expect("delete");
    assert_eq!(deleted, json!([created.clone()]));
    let gone = client
        .prompts_stream(&created)
        .next()
        .await
        .expect("the stream says why it ends")
        .expect_err("a deleted agent is gone");
    assert_eq!(gone.status(), Some(404), "{gone}");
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
        .command_json(json!({ "type": "create_agent", "name": "alice" }))
        .await
        .expect("alice");
    let mut list = client.agent_list();
    list.wait_for(|agents| agents.as_ref().is_some_and(|a| !a.is_empty()))
        .await
        .expect("alice listed");

    drop(daemon);

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if ride_kernel::Daemon::running_url(&paths).as_deref() == Some(url.as_str())
                && client
                    .command_json(json!({ "type": "create_agent", "name": "bob" }))
                    .await
                    .is_ok()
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

#[tokio::test]
async fn daemon_and_client_modules_sync_over_the_single_shared_link_socket() {
    use futures::future::BoxFuture;
    use ride_kernel::{Bus, BusModule, CallContext, Capability, ModuleManifest};
    use std::sync::{Arc, Mutex};

    struct DaemonEchoModule;

    impl BusModule for DaemonEchoModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("daemon-echo")
                .with_capability(Capability::sync("sync.echo"))
                .with_accept("link.frame:client.ping")
                .with_emit("link.frame:daemon.pong")
        }

        fn call(
            &self,
            bus: &Bus,
            ctx: CallContext,
            target: &str,
            input: Frame,
        ) -> BoxFuture<'_, Result<Frame, ride_kernel::BusError>> {
            let bus = bus.clone();
            let target = target.to_string();
            Box::pin(async move {
                if target == "link.frame:client.ping" {
                    let mut reply = b"pong:".to_vec();
                    reply.extend_from_slice(&input.body);
                    let _ = bus.link_send(Frame::new("daemon.pong", reply));
                }
                bus.next(ctx, input).await
            })
        }
    }

    let home = tempfile::tempdir().unwrap();
    let (addr, daemon) = start_daemon(home.path()).await;
    daemon
        .orchestrator()
        .mount_module(Arc::new(DaemonEchoModule));

    let received = Arc::new(Mutex::new(Vec::new()));
    let client = DaemonClient::with_files(RidePaths::new(home.path()), format!("http://{addr}"));
    let mut link_rx = client.link_subscribe();
    let recv_clone = received.clone();
    tokio::spawn(async move {
        while let Ok(frame) = link_rx.recv().await {
            if frame.head == "daemon.pong" {
                let text = String::from_utf8_lossy(&frame.body).into_owned();
                recv_clone.lock().unwrap().push(text);
            }
        }
    });

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if client
                .link_send(Frame::new("client.ping", b"hello".to_vec()))
                .await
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
