//! Swapping the whole `ride-std` module under a live daemon: what P2's guest
//! lifecycle contract has to make true, end to end, with a real daemon and a
//! real client.
//!
//! A swap instantiates a replacement, runs its `init` (the health probe: it
//! reopens the workspace from the sandbox's disk), moves the table entry, and
//! retires the old instance — drain, `teardown`, abort. The claims tested:
//!
//! * the conversation survives on disk and is served again by the
//!   replacement, and a client's `agent-events` stream and `agents` listing
//!   both reopen by themselves and carry what is written after the swap;
//! * the resume is incremental: the replacement answers from the version the
//!   client holds, not with the conversation whole;
//! * a turn in flight finishes on the old instance before it retires;
//! * a replacement whose `init` cannot read the config never mounts: the old
//!   instance goes on serving every door (the reverse check).
//!
//! The wasm under test is this checkout's own build
//! (`target/wasm32-wasip2/release/`, every file the bundle declares), read
//! fresh — never the embedded or cached bytes of another build.

#[path = "common/std_client.rs"]
mod std_client;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_stream::stream;
use axum::Router;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use ride_kernel::RidePaths;
use ride_kernel::host::{HostedWasmServer, serve_wasm_daemon};
use serde_json::{Value, json};
use std_client::DaemonClient;

mod common;

#[path = "common/wasm_engine.rs"]
mod wasm_engine;

#[path = "common/swap.rs"]
mod swap;

/// How long a wait may take before it is called stuck. A swap instantiates a
/// 12 MB component and reopens a workspace; a healthy one settles well inside.
const WITHIN: Duration = Duration::from_secs(30);

fn provider_config(provider: SocketAddr) -> Value {
    json!({
        "providers": {
            "stub": {
                "apiType": "openai_chat_complete",
                "base_url": format!("http://{provider}"),
                "api_key": "stub",
                "authHeader": "x_api_key",
                "models": { "stub-model": {} },
            }
        }
    })
}

/// Boot a daemon on `home` from this checkout's fresh wasm. The config is
/// written to `<home>/config.json` — the same file the guest's `init` reads
/// to rebuild itself after a swap.
async fn start(home: &Path, provider: SocketAddr) -> HostedWasmServer {
    let config = provider_config(provider);
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.json"),
        serde_json::to_string_pretty(&config).unwrap(),
    )
    .unwrap();
    let config_json = json!({
        "home": home,
        "bind": "127.0.0.1",
        "port": 0,
        "config": config,
    })
    .to_string();
    serve_wasm_daemon(
        Some(&wasm_engine::engine_dir()),
        Some(&config_json),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("the daemon boots on this checkout's wasm")
}

async fn eventually(what: &str, mut probe: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WITHIN;
    while !probe() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The listing this client holds, as ids.
fn listed(client: &DaemonClient) -> Vec<String> {
    client
        .agent_list()
        .borrow()
        .as_ref()
        .map(|agents| agents.iter().map(|a| a.id.clone()).collect())
        .unwrap_or_default()
}

fn rows(client: &DaemonClient) -> usize {
    client
        .conversation()
        .borrow()
        .as_ref()
        .map(|snapshot| snapshot.row_count as usize)
        .unwrap_or(0)
}

/// The words the copy this client holds carries at `index`, joined.
fn row_text(client: &DaemonClient, id: &str, index: usize) -> String {
    let Some(view) = client.prompt_at(id, index) else {
        return String::new();
    };
    format!("{view:?}")
}

fn text(delta: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": delta } }] }).to_string()
}

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": json!({}), "finish_reason": reason }] }).to_string()
}

async fn bind(app: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

/// A provider that answers every turn with one short reply, counting turns.
async fn plain_provider() -> (SocketAddr, Arc<AtomicUsize>) {
    let turns = Arc::new(AtomicUsize::new(0));
    let counting = turns.clone();
    let app = Router::new().route(
        "/chat/completions",
        post(move || {
            let counting = counting.clone();
            async move {
                counting.fetch_add(1, Ordering::SeqCst);
                let events = stream! {
                    yield Ok::<_, std::convert::Infallible>(Event::default().data(text("noted")));
                    yield Ok(Event::default().data(finish("stop")));
                    yield Ok(Event::default().data("[DONE]"));
                };
                Sse::new(events)
            }
        }),
    );
    (bind(app).await, turns)
}

/// A raw websocket peer on the daemon: subscribes to one agent's conversation
/// and accumulates what it is sent, so the frames themselves (not a client's
/// copy) are the evidence of what the resume answered with.
struct RawPeer {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    uid: String,
    epoch: Option<String>,
    seq: u64,
    records: Vec<Value>,
    held_text: String,
    /// Every inner frame, in arrival order, across re-subscribes.
    seen: Arc<Mutex<Vec<Value>>>,
}

async fn raw_peer(home: &Path, port: u16, uid: &str) -> RawPeer {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::HeaderValue;
    let token = ride_kernel::ClientCredential::key(&RidePaths::new(home))
        .expect("this home's signing key")
        .token()
        .expect("a token");
    let url = format!("ws://127.0.0.1:{port}/api/agents/events");
    let mut request = url.into_client_request().expect("a websocket request");
    request.headers_mut().insert(
        "cookie",
        HeaderValue::from_str(&format!("ride_session={token}")).unwrap(),
    );
    request
        .headers_mut()
        .insert("x-ride-connect-uid", HeaderValue::from_str(uid).unwrap());
    let (socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("a signed-in upgrade opens");
    RawPeer {
        socket,
        uid: uid.to_string(),
        epoch: None,
        seq: 0,
        records: Vec::new(),
        held_text: String::new(),
        seen: Arc::default(),
    }
}

impl RawPeer {
    async fn subscribe(&mut self, agent: &str, version: Option<(String, u64)>) {
        use futures::SinkExt;
        let query = match version {
            Some((epoch, seq)) => format!("epoch={epoch}&seq={seq}&chunks=1"),
            None => "chunks=1".to_string(),
        };
        let frame = json!({
            "channel": "agent-events",
            "source": self.uid,
            "value": json!({ "id": agent, "query": query }).to_string(),
        });
        self.socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                frame.to_string().into(),
            ))
            .await
            .expect("the subscribe is written");
    }

    fn version(&self) -> Option<(String, u64)> {
        self.epoch.clone().map(|epoch| (epoch, self.seq))
    }

    /// The next inner frame, applying any snapshot/patch/event it carries; `None` when closed.
    async fn next_frame(&mut self) -> Option<Value> {
        use futures::StreamExt;
        loop {
            let frame = self.socket.next().await?;
            let text = match frame {
                Ok(tokio_tungstenite::tungstenite::Message::Text(text)) => text.to_string(),
                Ok(tokio_tungstenite::tungstenite::Message::Close(_)) | Err(_) => return None,
                Ok(_) => continue,
            };
            let outer: Value = serde_json::from_str(&text).ok()?;
            let inner: Value = serde_json::from_str(outer["value"].as_str()?).ok()?;
            if inner.get("type").is_some() {
                self.seen.lock().unwrap().push(inner.clone());
                self.held_text.push_str(&inner.to_string());
            }
            match inner["type"].as_str() {
                Some("snapshot") => {
                    self.epoch = inner["data"]["epoch"].as_str().map(str::to_string);
                    self.seq = inner["data"]["seq"].as_u64().unwrap_or(0);
                    self.records = inner["data"]["records"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                }
                Some("patch") => {
                    self.epoch = inner["patch"]["epoch"].as_str().map(str::to_string);
                    self.seq = inner["patch"]["seq"].as_u64().unwrap_or(self.seq);
                    if let Some(items) = inner["patch"]["records"].as_array() {
                        for pair in items {
                            if let (Some(idx), Some(rec)) = (pair[0].as_u64(), pair.get(1)) {
                                let at = idx as usize;
                                if at < self.records.len() {
                                    self.records[at] = rec.clone();
                                } else if at == self.records.len() {
                                    self.records.push(rec.clone());
                                }
                            }
                        }
                    }
                    if let Some(len) = inner["patch"]["len"].as_u64() {
                        self.records.truncate(len as usize);
                    }
                }
                Some("event") => {
                    self.seq = inner["seq"].as_u64().unwrap_or(self.seq);
                    for key in [
                        "UserPrompt",
                        "AssistantStarted",
                        "ToolStarted",
                        "Compacted",
                        "NoticeAppended",
                        "OwedToolResults",
                        "RecoveryPrompted",
                    ] {
                        if let Some(ev) = inner["event"].get(key) {
                            self.records.push(ev.clone());
                            break;
                        }
                    }
                }
                Some("ready") => {
                    if let Some(ep) = inner["epoch"].as_str() {
                        self.epoch = Some(ep.to_string());
                    }
                    if let Some(s) = inner["seq"].as_u64() {
                        self.seq = s;
                    }
                }
                _ => {}
            }
            return Some(inner);
        }
    }

    async fn until_ready(&mut self) -> bool {
        tokio::time::timeout(WITHIN, async {
            while let Some(frame) = self.next_frame().await {
                if frame["type"] == "ready" {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    }

    fn holds(&self, needle: &str) -> bool {
        self.held_text.contains(needle)
    }

    async fn until_holds(&mut self, needle: &str) -> bool {
        if self.holds(needle) {
            return true;
        }
        tokio::time::timeout(WITHIN, async {
            while let Some(_frame) = self.next_frame().await {
                if self.holds(needle) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    }
}

/// The core acceptance: a real client's conversation stream and agent listing
/// both keep working across a swap of the whole `ride-std` module; the
/// conversation is flushed to disk by teardown and reopened by init.
#[tokio::test(flavor = "multi_thread")]
async fn a_swapped_std_serves_the_conversation_and_the_streams_again() {
    let (provider, _turns) = plain_provider().await;
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path(), provider).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);

    // A real client writes a conversation and holds its streams.
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let created = client.create_agent("alice", None, None).await.unwrap();
    let id = created.id;
    client.select(&id);
    eventually("the client holds a copy", || {
        client.conversation().borrow().is_some()
    })
    .await;
    client
        .send_chat(&id, "written before the swap", &[])
        .await
        .expect("the send");
    eventually("the listing holds alice", || listed(&client).contains(&id)).await;
    eventually("the user record lands in the copy", || rows(&client) > 0).await;
    eventually("the copy carries the reply", || rows(&client) >= 2).await;
    let held = rows(&client);

    // Swap the whole module: init must reopen the workspace from disk.
    let replacement = swap::replacement(home.path(), "ride-std-workspace");
    hosted
        .orchestrator
        .swap_module("ride-std-workspace", replacement.clone())
        .await
        .expect("the swap succeeds: init reopened the workspace from disk");

    // Teardown flushed what the conversation held: `conversation.db` on disk holds
    // the words the client wrote, without anyone asking for a save.
    let db_path = RidePaths::new(home.path())
        .module_sandbox("ride-std", "ride-std-persist-server")
        .join("agents")
        .join(&id)
        .join("conversation/conversation.db");
    eventually("teardown flushed the conversation to disk", || {
        let Ok(conn) = rusqlite::Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        ) else {
            return false;
        };
        let Ok(mut stmt) = conn.prepare("SELECT payload FROM records") else {
            return false;
        };
        stmt.query_map([], |row| row.get::<_, String>(0))
            .ok()
            .is_some_and(|rows| {
                rows.flatten()
                    .any(|p| p.contains("written before the swap"))
            })
    })
    .await;

    // The rpc door is the new instance's, serving the agent from disk.
    let read = tokio::time::timeout(WITHIN, client.get_agent(&id))
        .await
        .expect("the new instance answers in time")
        .expect("the agent is readable after the swap");
    assert_eq!(read.id, id, "the same agent, rebuilt from disk");

    // The conversation stream reopened by itself and carries increments.
    client
        .send_chat(&id, "written after the swap", &[])
        .await
        .expect("the post-swap send");
    eventually(
        "the conversation stream resumed and carried the increment",
        || rows(&client) > held,
    )
    .await;

    // The listing stream reopened by itself: an agent created after the swap
    // reaches the client's listing without any reconnect being asked.
    let second = client.create_agent("bob", None, None).await.unwrap();
    eventually("the listing stream carries the post-swap agent", || {
        listed(&client).contains(&second.id)
    })
    .await;
    let mut found = false;
    for at in 0..rows(&client) {
        if row_text(&client, &id, at).contains("written after the swap") {
            found = true;
        }
    }
    assert!(found, "the resumed stream carried the new record itself");
}

/// The resume is incremental, proven on the frames themselves: a raw peer
/// that holds a version asks from it after the swap, and the replacement
/// answers with the ops it lacks — not the conversation whole — then keeps
/// feeding it live.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_version_is_resumed_incrementally_across_the_swap() {
    let (provider, _turns) = plain_provider().await;
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path(), provider).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);

    let writer = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let created = writer.create_agent("carol", None, None).await.unwrap();
    let id = created.id;
    writer.select(&id);
    eventually("the writer holds a copy", || {
        writer.conversation().borrow().is_some()
    })
    .await;

    // The raw peer opens the conversation and holds its version.
    let mut peer = raw_peer(home.path(), hosted.port, "swap@reader").await;
    peer.subscribe(&id, None).await;
    assert!(peer.until_ready().await, "the first subscribe is served");
    writer
        .send_chat(&id, "held before the swap", &[])
        .await
        .expect("the send");
    assert!(
        peer.until_holds("held before the swap").await,
        "the peer holds the conversation before the swap"
    );
    // Wait for the turn to finish, not just for the words that started it:
    // the version below must name the whole pre-swap conversation, or the
    // resume rightfully carries the tail of that turn as well.
    assert!(
        peer.until_holds("noted").await,
        "the peer holds the whole turn before it names a version"
    );
    let version = peer.version().expect("the peer holds a version");
    let rows_before = peer.records.len();

    // The swap. The old instance's teardown says goodbye on this peer's
    // stream; the socket itself stays open — the host owns it.
    hosted
        .orchestrator
        .swap_module(
            "ride-std-workspace",
            swap::replacement(home.path(), "ride-std-workspace"),
        )
        .await
        .expect("the swap succeeds");

    // A write made after the swap, before the peer asks again: the resume
    // must carry exactly this delta. Wait for it to reach the daemon's own
    // document — the send only promises the writer's copy holds it.
    writer
        .send_chat(&id, "missed across the swap", &[])
        .await
        .expect("the post-swap send");
    let deadline = tokio::time::Instant::now() + WITHIN;
    loop {
        let doc = common::conversation_doc(home.path(), &url, &id).await;
        if serde_json::to_string(&doc["entries"])
            .unwrap()
            .contains("missed across the swap")
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the post-swap write never reached the daemon"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // The peer names the conversation again from the version it holds — what
    // a client's retrying does. The answer is the ops since that version.
    peer.seen.lock().unwrap().clear();
    peer.subscribe(&id, Some(version)).await;
    assert!(
        peer.until_ready().await,
        "the replacement serves the re-subscribe"
    );
    assert!(
        peer.holds("missed across the swap"),
        "the resume carried what the peer missed"
    );
    let rows_after = peer.records.len();
    assert!(
        rows_after > rows_before,
        "the resume grew the conversation: {rows_before} -> {rows_after}"
    );
    // Incremental, not whole: check every frame the opening carried before `ready`.
    let opening = {
        let seen = peer.seen.lock().unwrap();
        let ready_at = seen
            .iter()
            .position(|frame| frame["type"] == "ready")
            .expect("the opening ended with ready");
        seen[..ready_at].to_vec()
    };
    assert!(
        !opening.is_empty(),
        "the resume answered with the patch the peer missed"
    );
    let delta_text = serde_json::to_string(&opening).unwrap();
    assert!(
        delta_text.contains("missed across the swap"),
        "the delta carries the missed record"
    );
    assert!(
        !delta_text.contains("held before the swap"),
        "the resume is incremental: the patch since the held version carries no old records"
    );

    // And the stream is live: a further write arrives without asking again.
    writer
        .send_chat(&id, "live after the resume", &[])
        .await
        .expect("the live send");
    assert!(
        peer.until_holds("live after the resume").await,
        "the resumed stream keeps feeding the peer"
    );
}

/// A turn in flight finishes on the old instance before it retires, and what
/// it wrote is the replacement's to read.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_in_flight_finishes_before_the_old_instance_retires() {
    // The provider holds the first turn's reply open until the test releases
    // it: the turn is provably still running when the swap happens.
    let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let turns = Arc::new(AtomicUsize::new(0));
    let gate = release.clone();
    let counting = turns.clone();
    let app = Router::new().route(
        "/chat/completions",
        post(move || {
            let gate = gate.clone();
            let counting = counting.clone();
            async move {
                let turn = counting.fetch_add(1, Ordering::SeqCst);
                // The hold is in the handler, before the response starts:
                // the request reached the provider (the turn is in flight),
                // and the reply arrives whole once released. The provider's
                // runtime is its own thread, so the hold stalls nothing else.
                if turn == 0 {
                    eprintln!("PROVIDER: turn 0 held");
                    while !gate.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    eprintln!("PROVIDER: turn 0 released");
                }
                let events = stream! {
                    yield Ok::<_, std::convert::Infallible>(Event::default().data(text("working")));
                    yield Ok(Event::default().data(text(" done")));
                    yield Ok(Event::default().data(finish("stop")));
                    yield Ok(Event::default().data("[DONE]"));
                    eprintln!("PROVIDER: turn {turn} done");
                };
                Sse::new(events)
            }
        }),
    );
    // The provider serves on the test's own runtime: the guest's HTTP I/O
    // tasks run on the wasm executor, and the response they wait for must
    // be driven by a runtime that is certainly alive and polled.
    let provider = bind(app).await;
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path(), provider).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);
    eprintln!("TEST: daemon up");

    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let created = client.create_agent("runner", None, None).await.unwrap();
    let id = created.id;
    client.select(&id);
    eventually("the client holds a copy", || {
        client.conversation().borrow().is_some()
    })
    .await;
    client
        .send_chat(&id, "run me", &[])
        .await
        .expect("the send");
    eventually("the turn reaches the provider", || {
        turns.load(Ordering::SeqCst) >= 1
    })
    .await;
    let doc = common::conversation_doc(home.path(), &url, &id).await;
    assert_eq!(doc["state"], json!("answering"), "the turn is running");

    // Swap while the turn is held open. The swap runs on its own task: the
    // old instance's retirement waits for the turn, and the test must go on
    // to release the reply while that wait stands.
    let orchestrator = hosted.orchestrator.clone();
    let swap_home = home.path().to_path_buf();
    eprintln!("TEST: spawning swap");
    let swapping = tokio::spawn(async move {
        let out = orchestrator
            .swap_module(
                "ride-std-workspace",
                swap::replacement(&swap_home, "ride-std-workspace"),
            )
            .await;
        eprintln!("TEST: swap returned");
        out
    });
    // Let the swap reach its table move (init is quick; the drain is what
    // takes long). The turn is still held: the reply has not been released.
    tokio::time::sleep(Duration::from_millis(500)).await;
    eprintln!("TEST: swap should be draining now");

    // Retirement must wait for the turn: while the reply is held, the old
    // instance's store is still driving it. A snapshot taken now would show
    // the run cut; the disk must not hold one. (Reading the live document
    // through the new instance would open the agent there and mark the
    // abandoned run interrupted — the restart semantics — so the evidence
    // is the disk, not a read.)
    let db_path = RidePaths::new(home.path())
        .module_sandbox("ride-std", "ride-std-persist-server")
        .join("agents")
        .join(&id)
        .join("conversation/conversation.db");
    let db_payloads = || -> Option<Vec<String>> {
        let conn = rusqlite::Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok()?;
        let mut stmt = conn.prepare("SELECT payload FROM records").ok()?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0)).ok()?;
        Some(rows.flatten().collect())
    };
    if let Some(entries) = db_payloads() {
        assert!(
            !entries.iter().any(|p| p.contains("working done")),
            "the turn has not finished, so its answer cannot be on disk yet"
        );
    }

    // Release the reply: the turn finishes on the OLD instance — its words
    // reach the disk through the old instance's own persisting, which only
    // a live store can do. The drain waited; the teardown flushed.
    eprintln!("TEST: releasing the reply");
    release.store(true, Ordering::SeqCst);
    eprintln!("TEST: release stored={}", release.load(Ordering::SeqCst));
    let deadline = tokio::time::Instant::now() + WITHIN;
    let mut last = String::new();
    loop {
        let on_disk = db_payloads();
        if let Some(entries) = &on_disk {
            last = entries.join("\n");
        }
        if on_disk.is_some_and(|entries| entries.iter().any(|p| p.contains("working done"))) {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "the turn's answer never reached the disk: the old instance did not finish it; last entries: {last}"
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    swapping
        .await
        .expect("the swap task lives")
        .expect("the swap succeeds mid-turn");
    let read = client
        .get_agent(&id)
        .await
        .expect("readable after the swap");
    assert_eq!(read.id, id);
}

/// The reverse check: a replacement whose `init` cannot read the config never
/// mounts, and the old instance goes on serving every door.
#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_with_a_broken_config_never_mounts() {
    let (provider, _turns) = plain_provider().await;
    let home = tempfile::tempdir().unwrap();
    let hosted = start(home.path(), provider).await;
    let url = format!("http://127.0.0.1:{}", hosted.port);

    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let created = client.create_agent("keeper", None, None).await.unwrap();
    let id = created.id;
    client.select(&id);
    eventually("the client holds a copy", || {
        client.conversation().borrow().is_some()
    })
    .await;
    client
        .send_chat(&id, "kept through a refused swap", &[])
        .await
        .expect("the send");

    // Break the config the replacement's init would read.
    std::fs::write(home.path().join("config.json"), "{ not json").unwrap();
    let bad = swap::replacement(home.path(), "ride-std-workspace");
    let err = hosted
        .orchestrator
        .swap_module("ride-std-workspace", bad.clone())
        .await
        .expect_err("init refuses the replacement");
    assert!(err.contains("init"), "the error names the probe: {err}");

    // The old instance still serves: reads, writes, and the live stream.
    let read = client
        .get_agent(&id)
        .await
        .expect("the old instance answers");
    assert_eq!(read.id, id);
    let held = rows(&client);
    client
        .send_chat(&id, "still serving after the refusal", &[])
        .await
        .expect("the old instance takes the write");
    eventually("the old stream still carries increments", || {
        rows(&client) > held
    })
    .await;

    // Mend the config and swap again: now it mounts, from the same disk.
    std::fs::write(
        home.path().join("config.json"),
        serde_json::to_string_pretty(&provider_config(provider)).unwrap(),
    )
    .unwrap();
    hosted
        .orchestrator
        .swap_module(
            "ride-std-workspace",
            swap::replacement(home.path(), "ride-std-workspace"),
        )
        .await
        .expect("the mended replacement mounts");
    let read = client
        .get_agent(&id)
        .await
        .expect("readable after the swap");
    assert_eq!(read.id, id);
}
