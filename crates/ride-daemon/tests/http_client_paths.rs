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
use ride_daemon::agents::AgentChange;
use ride_daemon::credential::TokenIssuer;
use ride_daemon::http::ApiError;
use ride_daemon::prompts::AgentEvent;
use ride_runtime::slash::Slashed;
use uuid::Uuid;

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

    // The conversation itself is the daemon's: a stream opened with no
    // version held is answered the document whole, in parts after a snapshot
    // that says how many bytes follow, and one opened with the version it
    // left is answered only what it lacks.
    let mut opening = client.prompts.events(id);
    let first = opening
        .next()
        .await
        .expect("a first step")
        .expect("a step that reads");
    let AgentEvent::Snapshot {
        bytes, ephemeral, ..
    } = first
    else {
        panic!("a stream opens with the live state: {first:?}");
    };
    assert!(!ephemeral.is_empty(), "the live state is carried whole");
    let bytes = bytes.expect("the document's size is announced");
    let mut document = String::with_capacity(bytes);
    while document.len() < bytes {
        let Some(Ok(AgentEvent::Part { data })) = opening.next().await else {
            panic!("the document stops short at {} of {bytes}", document.len());
        };
        document.push_str(&data);
    }
    drop(opening);
    let (ids, _) = client
        .prompts
        .attach(id, &document)
        .await
        .expect("the document whole");
    assert!(ids.is_empty(), "a new conversation is empty");
    // Commands ride the stream this client keeps: select the agent so one is
    // open, as an app does, then let it carry them.
    client.select(id);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // History is read from the copy this client now holds, so an empty
    // conversation is an empty page without another request; a cursor that
    // is not in it is refused here, not by the server.
    assert!(
        client
            .prompts
            .history(id, None, 50)
            .await
            .expect("history")
            .records
            .is_empty()
    );
    assert!(
        client
            .prompts
            .history(id, Some(Uuid::from_u128(1)), 50)
            .await
            .is_err()
    );
    let second = client
        .prompts
        .events(id)
        .next()
        .await
        .expect("a second opening")
        .expect("a step that reads");
    assert!(
        matches!(second, AgentEvent::Snapshot { bytes: None, .. }),
        "a version the daemon went through needs no document: {second:?}"
    );
    assert!(!client.prompts.interrupt(id).await.expect("interrupt"));

    // Chat is optimistic: the message lands in the document's inbox and the
    // send returns before the daemon weighs in — a daemon without a model
    // cannot take it in, so the entry stays queued there instead of failing
    // synchronously. /compact still rides the command channel and is
    // refused the agent's way there.
    let text = [ride_ai::ContentBlock::Text { text: "hi".into() }];
    client
        .prompts
        .chat(id, &text)
        .await
        .expect("an optimistic chat");
    let refused = client.prompts.slash(id, "/compact").await.map(|_| ());
    let err = refused.expect_err("an agent without a model is refused");
    assert_eq!(status(&err), Some(400), "{err}");
    assert!(err.to_string().contains("no model"), "{err}");
    let queued = client.prompts.inbox_lines(id);
    assert_eq!(
        queued.len(),
        1,
        "the optimistic chat waits in the inbox: {queued:?}"
    );
    assert!(queued[0].text.contains("hi"), "{queued:?}");

    // A built-in that makes something answers what it made.
    let Slashed::Created(created) = client.prompts.slash(id, "/new bob").await.expect("/new")
    else {
        panic!("/new creates an agent");
    };
    // The commands ride the agent's live state: the menu is read from it.
    assert!(
        client
            .menu()
            .borrow()
            .items
            .iter()
            .any(|command| command.name == "new")
    );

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
