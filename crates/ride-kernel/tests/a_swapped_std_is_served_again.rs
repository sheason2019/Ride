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

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_stream::stream;
use axum::Router;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use base64::Engine;
use ride_kernel::AuthGate;
use ride_kernel::host::{HostedWasmServer, serve_wasm_daemon};
use ride_kernel::{
    BundleContext, BundleManifest, DaemonClient, ModuleManifest, ModuleTarget, RidePaths,
    WasmRuntime,
};
use serde_json::{Value, json};

mod common;

#[path = "common/wasm_engine.rs"]
mod wasm_engine;

/// How long a wait may take before it is called stuck. A swap instantiates a
/// 12 MB component and reopens a workspace; a healthy one settles well inside.
const WITHIN: Duration = Duration::from_secs(30);

fn bundle() -> BundleManifest {
    let raw = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../ride-std/bundle.json"),
    )
    .expect("crates/ride-std/bundle.json");
    BundleManifest::parse(&raw).expect("the bundle manifest parses")
}

/// The kernel-target `ride-std` entry of this checkout's bundle.json.
fn std_manifest() -> ModuleManifest {
    bundle()
        .modules
        .into_iter()
        .find(|module| module.target == ModuleTarget::Kernel && module.name == "ride-std-workspace")
        .expect("the kernel ride-std module")
}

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
    let init = ride_kernel::WorkspaceOpenContext {
        state: Vec::new(),
        config_json: json!({
            "home": home,
            "bind": "127.0.0.1",
            "port": 0,
            "config": config,
        })
        .to_string(),
        bundle_host_dir: String::new(),
        machine_code: "swap01".into(),
        host_os: std::env::consts::OS.into(),
        host_arch: std::env::consts::ARCH.into(),
    };
    serve_wasm_daemon(
        &wasm_engine::engine_wasm_modules(),
        init,
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
    .await
    .expect("the daemon boots on this checkout's wasm")
}

/// A prepared replacement of the mounted `ride-std`, in the same sandbox:
/// the data carries over, which is the whole point of the rebuild. The
/// workspace module is the one a swap moves — its own component, the file
/// its bundle entry names.
fn replacement(home: &Path) -> Arc<ride_kernel::WasmModule> {
    let manifest = std_manifest();
    let wasm_file = manifest
        .wasm
        .clone()
        .expect("the workspace module names its wasm");
    let bytes = wasm_engine::engine_wasm_modules();
    let bytes = bytes
        .get(&wasm_file)
        .expect("the std component this checkout built");
    let paths = RidePaths::new(home);
    let runtime = WasmRuntime::new().expect("a runtime for the replacement");
    let context = BundleContext::new(
        "ride-std",
        paths.bundle_sandbox("ride-std"),
        bundle().permissions,
    )
    .with_auth(AuthGate::open(&paths).expect("the home's auth gate opens"))
    .with_paths(paths);
    Arc::new(
        runtime
            .prepare_module(std_manifest(), context, bytes)
            .expect("the replacement prepares"),
    )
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
        .history()
        .borrow()
        .as_ref()
        .map(|replica| replica.row_len())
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
    doc: loro::LoroDoc,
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
        doc: loro::LoroDoc::new(),
        seen: Arc::default(),
    }
}

impl RawPeer {
    async fn subscribe(&mut self, agent: &str, vv: Option<String>) {
        use futures::SinkExt;
        let query = match &vv {
            Some(vv) => format!("vv={vv}&chunks=1"),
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

    fn version(&self) -> Option<String> {
        // The wire's own encoding: the version vector as JSON, base64url.
        serde_json::to_vec(&self.doc.oplog_vv())
            .ok()
            .map(|bytes| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
    }

    /// The next inner frame, applying any update it carries; `None` when the
    /// socket ended.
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
            }
            let bytes = inner["update"].as_str().and_then(|update| {
                base64::engine::general_purpose::STANDARD
                    .decode(update)
                    .ok()
            });
            if let Some(bytes) = bytes {
                let _ = self.doc.import(&bytes);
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
        serde_json::to_string(&self.doc.get_deep_value()).is_ok_and(|t| t.contains(needle))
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
        client.history().borrow().is_some()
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
    let replacement = replacement(home.path());
    hosted
        .orchestrator
        .swap_module("ride-std-workspace", replacement.clone())
        .await
        .expect("the swap succeeds: init reopened the workspace from disk");

    // Teardown flushed what the conversation held: the snapshot on disk holds
    // the words the client wrote, without anyone asking for a save.
    let snapshot = RidePaths::new(home.path())
        .bundle_sandbox("ride-std")
        .join("agents")
        .join(&id)
        .join("conversation/snapshot.loro");
    eventually("teardown flushed the conversation to disk", || {
        std::fs::read(&snapshot).is_ok_and(|bytes| {
            let doc = loro::LoroDoc::new();
            doc.import(&bytes).is_ok()
                && serde_json::to_string(&doc.get_deep_value())
                    .is_ok_and(|text| text.contains("written before the swap"))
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
        writer.history().borrow().is_some()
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
    let version = peer.version().expect("the peer holds a version");
    let rows_before = peer.doc.get_list("prompts").len();

    // The swap. The old instance's teardown says goodbye on this peer's
    // stream; the socket itself stays open — the host owns it.
    hosted
        .orchestrator
        .swap_module("ride-std-workspace", replacement(home.path()))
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
    let rows_after = peer.doc.get_list("prompts").len();
    assert!(
        rows_after > rows_before,
        "the resume grew the conversation: {rows_before} -> {rows_after}"
    );
    // Incremental, not whole: decode every update the opening carried (whole
    // or chunked) and import it into a fresh document. A resume from the held
    // version carries only the ops since it — the words the peer already
    // held must not be in those bytes. A whole snapshot would carry them.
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
        "the resume answered with the ops the peer missed"
    );
    // The ops are read as bytes: an update since a version holds only what
    // moved, and the words it carries are in it. A whole snapshot would
    // carry the old words too.
    let mut delta_bytes = Vec::new();
    let mut chunked = String::new();
    for frame in &opening {
        let piece = match frame["type"].as_str() {
            Some("update") => frame["update"].as_str().unwrap_or_default().to_string(),
            Some("update_chunk") => {
                chunked.push_str(frame["update"].as_str().unwrap_or_default());
                continue;
            }
            Some("update_end") => std::mem::take(&mut chunked),
            _ => continue,
        };
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&piece) {
            delta_bytes.extend_from_slice(&bytes);
        }
    }
    let delta_text = String::from_utf8_lossy(&delta_bytes);
    assert!(
        delta_text.contains("missed across the swap"),
        "the delta carries the missed record"
    );
    assert!(
        !delta_text.contains("held before the swap"),
        "the resume is incremental: the ops since the held version carry no old records"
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
                        std::thread::sleep(Duration::from_millis(20));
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
        client.history().borrow().is_some()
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
            .swap_module("ride-std-workspace", replacement(&swap_home))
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
    let snapshot = RidePaths::new(home.path())
        .bundle_sandbox("ride-std")
        .join("agents")
        .join(&id)
        .join("conversation/snapshot.loro");
    if let Ok(bytes) = std::fs::read(&snapshot) {
        let doc = loro::LoroDoc::new();
        doc.import(&bytes).unwrap();
        let entries = serde_json::to_string(&doc.get_list("prompts").get_deep_value()).unwrap();
        assert!(
            !entries.contains("working done"),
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
        let on_disk = std::fs::read(&snapshot).ok().and_then(|bytes| {
            let doc = loro::LoroDoc::new();
            doc.import(&bytes).ok()?;
            serde_json::to_string(&doc.get_list("prompts").get_deep_value()).ok()
        });
        if let Some(entries) = &on_disk {
            last = entries.clone();
        }
        if on_disk.is_some_and(|entries| entries.contains("working done")) {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "the turn's answer never reached the disk: the old instance did not finish it;                  last entries: {last}"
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
        client.history().borrow().is_some()
    })
    .await;
    client
        .send_chat(&id, "kept through a refused swap", &[])
        .await
        .expect("the send");

    // Break the config the replacement's init would read.
    std::fs::write(home.path().join("config.json"), "{ not json").unwrap();
    let bad = replacement(home.path());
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
        .swap_module("ride-std-workspace", replacement(home.path()))
        .await
        .expect("the mended replacement mounts");
    let read = client
        .get_agent(&id)
        .await
        .expect("readable after the swap");
    assert_eq!(read.id, id);
}
