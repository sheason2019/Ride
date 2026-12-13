//! A call dispatched to another machine leaves this process and runs on that
//! machine.
//!
//! A machine is a link that said what it is: the kernel announces it on
//! `ride-kernel::machine::join`, and `ride-std-dispatch` keeps the list. The
//! daemon's own machine and a peer's can carry the *same* `machine_code` — a
//! client and the daemon of one host are one physical machine — so a dispatch
//! that decided "this one is me" by comparing codes ran the peer's work in the
//! daemon's own process. What tells the two apart is the uid.
//!
//! So the peer here is a socket of this test's own, admitted the way a
//! client's kernel admits it: an upgrade naming its connect uid and, in
//! `x-ride-machine`, its identity — with the daemon's own machine code, which
//! is the collision this test exists for. What the test then requires:
//!
//! * the call arrives *on that socket*, as a dispatch `request` carrying the
//!   peer's directory as its `cwd` and the `machine` argument taken out —
//!   the daemon routed it out instead of running it;
//! * nothing ran it here: the command's marker never appears in this process's
//!   working directory while the peer holds the call unanswered;
//! * the response the peer sends back, matched by `call_id`, completes the
//!   call, so the agent's run reports the peer's outcome.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::{SinkExt, Stream, StreamExt};
use ride_kernel::{Daemon, DaemonConfig, RidePaths};
use serde_json::{Value, json};
use std_client::DaemonClient;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(30);

/// The mark the scripted conversation routes on.
const PROMPT_MARK: &str = "dispatch the work to the other machine";

/// What the stub provider has been asked, and what the run told it afterwards.
#[derive(Default)]
struct Seen {
    /// The state of the scripted conversation, round by round.
    round: usize,
    /// Every `bash` outcome the run quoted back, in order.
    bash: Vec<String>,
    /// The machine listing's entries, as one URL per line.
    listed: Option<String>,
}

/// The provider the test runs on: one scripted conversation, by round.
#[derive(Clone)]
struct Stub {
    seen: Arc<Mutex<Seen>>,
    /// The directory the peer's feed names as its own. The listing is what
    /// tells the peer's entry from the daemon's, so the test needs it here.
    peer_cwd: PathBuf,
}

/// One reply for one round.
enum Reply {
    /// A tool call, then the end of the round.
    Call {
        id: &'static str,
        name: &'static str,
        arguments: Value,
    },
    /// The end of the conversation.
    Done,
}

async fn completions(
    State(stub): State<Stub>,
    body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let tools = tool_results(&request);
    let reply = {
        let mut seen = stub.seen.lock().expect("stub lock poisoned");
        for raw in &tools {
            let body = raw.find('{').map_or(raw.as_str(), |at| &raw[at..]);
            let Ok(value) = serde_json::from_str::<Value>(body) else {
                continue;
            };
            if let Some(list) = value["machines"].as_array() {
                seen.listed = Some(
                    list.iter()
                        .filter_map(|machine| machine["machine"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
            if value["stdout"].as_str().is_some() {
                seen.bash.push(raw.clone());
            }
        }
        route(&mut seen, &stub)
    };
    let events = stream! {
        match reply {
            Reply::Call { id, name, arguments } => {
                yield Ok(Event::default().data(call(id, name, arguments)));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            Reply::Done => {
                yield Ok(Event::default().data(text("done")));
                yield Ok(Event::default().data(finish("stop")));
            }
        }
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

/// Which reply the next round gets: where calls may run, then the call
/// itself at the peer's address, then the end.
fn route(seen: &mut Seen, stub: &Stub) -> Reply {
    let round = seen.round;
    seen.round += 1;
    match round {
        0 => Reply::Call {
            id: "call_machines",
            name: "machines",
            arguments: json!({}),
        },
        1 => {
            let listed = seen.listed.clone().unwrap_or_default();
            let Some(peer) = peer_url(&listed, &stub.peer_cwd) else {
                return Reply::Done;
            };
            Reply::Call {
                id: "call_bash",
                name: "bash",
                arguments: json!({
                    "command": format!(
                        "echo on-the-peer > '{}'; echo ran",
                        stub.peer_cwd.join("ran-here").display()
                    ),
                    "timeout_ms": 60_000,
                    "machine": peer,
                }),
            }
        }
        _ => Reply::Done,
    }
}

/// The listed machine URL whose directory is `dir`, and the machine code it
/// carries: the peer's entry, told from the daemon's own by where it works.
fn peer_url(listed: &str, dir: &Path) -> Option<String> {
    let dir = dir.display().to_string();
    listed
        .lines()
        .find(|line| line.ends_with(&format!(":{dir}")))
        .map(str::to_string)
}

/// The machine code a listed URL starts with.
fn code_of(url: &str) -> &str {
    url.split('@').next().unwrap_or_default()
}

fn tool_results(request: &Value) -> Vec<String> {
    request["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message["role"] == json!("tool"))
        .filter_map(|message| message["content"].as_str().map(str::to_string))
        .collect()
}

fn text(delta: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": delta } }] }).to_string()
}

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": json!({}), "finish_reason": reason }] }).to_string()
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    json!({
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments.to_string() }
                }]
            }
        }]
    })
    .to_string()
}

/// A frame as the wire carries one.
fn frame(channel: &str, source: &str, value: &str) -> String {
    json!({ "channel": channel, "source": source, "value": value }).to_string()
}

/// The value of the first frame on `channel` that arrives within `within`,
/// reading each one through `read`.
async fn next_on(
    socket: &mut (
             impl Stream<
        Item = Result<
            tokio_tungstenite::tungstenite::Message,
            tokio_tungstenite::tungstenite::Error,
        >,
    > + Unpin
         ),
    what: &str,
    mut read: impl FnMut(&str) -> Option<String>,
) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(
            !left.is_zero(),
            "{what} never arrived within {}s",
            WAIT.as_secs()
        );
        let next = tokio::time::timeout(left, socket.next())
            .await
            .unwrap_or_else(|_| panic!("{what} never arrived within {}s", WAIT.as_secs()));
        let Some(Ok(message)) = next else {
            panic!("{what}: the socket ended");
        };
        let tokio_tungstenite::tungstenite::Message::Text(body) = message else {
            continue;
        };
        if let Some(found) = read(body.as_str()) {
            return found;
        }
    }
}

/// Waits until `until` holds, polling every 50 ms, or names what it waited for.
async fn wait_for(what: &str, mut until: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        if until() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what} never happened within {}s",
            WAIT.as_secs()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Admit a peer the way a client's kernel is admitted: an upgrade naming
/// its uid and declaring its machine. Its uid is what a kernel of this host
/// would compute — the daemon's own machine code, over a connect id of its own
/// — because a client and the daemon of one host really are one machine, and
/// a dispatch that decided "this link is me" by comparing codes routed the
/// peer's work into the daemon's own process. The link answers nothing; what
/// it reads is the test's to take off the socket.
async fn admit_peer(
    daemon: &Daemon,
    home: &Path,
    peer_dir: &Path,
) -> (
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    String,
) {
    let own_code = ride_kernel::host::host_machine_code();
    assert!(
        !own_code.is_empty(),
        "this host reports a machine code to collide with"
    );
    let peer_uid = format!("{own_code}@testconn");
    let token = DaemonClient::token_issue(home, 600).expect("this home signs a token");
    let ws = format!("ws://127.0.0.1:{}/api/agents/peer/events", daemon.port);
    let mut request = ws.into_client_request().expect("a websocket request");
    request.headers_mut().insert(
        "cookie",
        HeaderValue::from_str(&format!("{}={token}", ride_kernel::SESSION_COOKIE))
            .expect("a cookie header"),
    );
    request.headers_mut().insert(
        "x-ride-connect-uid",
        HeaderValue::from_str(&peer_uid).expect("a uid header"),
    );
    let identity = ride_kernel::hub::MachineIdentity {
        machine_code: own_code,
        cwd: peer_dir.display().to_string(),
        os: "linux".into(),
        arch: "x86_64".into(),
    };
    request.headers_mut().insert(
        "x-ride-machine",
        HeaderValue::from_str(&identity.header()).expect("an identity header"),
    );
    let (socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("the peer's link opens");
    (socket, peer_uid)
}

#[tokio::test]
async fn a_call_dispatched_to_a_peer_travels_to_it_and_its_answer_completes_the_call() {
    let root = tempfile::tempdir().unwrap();
    // The directory the peer's feed names as its own: a place of this test's
    // choosing, so the daemon's own entry — which works from the process's
    // cwd — cannot be mistaken for it.
    let peer_dir = root.path().join("peer-cwd");
    std::fs::create_dir_all(&peer_dir).unwrap();
    let peer_marker = peer_dir.join("ran-here");

    let stub = Stub {
        seen: Arc::new(Mutex::new(Seen::default())),
        peer_cwd: peer_dir.clone(),
    };
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

    let home = root.path().join("daemon-home");
    std_client::seed_engine(&home);
    let daemon = Daemon::new(DaemonConfig {
        home: home.clone(),
        config: Some(json!({
            "providers": {
                "stub": {
                    "apiType": "openai_chat_complete",
                    "base_url": format!("http://{provider_addr}"),
                    "api_key": "stub",
                    "authHeader": "x_api_key",
                    "models": { "stub-model": {} }
                }
            }
        })),
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("the daemon starts");

    // The join is announced off the link's own task, so the listing below
    // must not race it: the peer answers nothing, so wait for it to appear.
    let (mut socket, peer_uid) = admit_peer(&daemon, &home, &peer_dir).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let client = DaemonClient::with_files(
        RidePaths::new(home.clone()),
        format!("http://127.0.0.1:{}", daemon.port),
    );
    let agent = client
        .create_agent("dispatcher", None, None)
        .await
        .expect("the agent is created");
    client.select(&agent.id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .send_chat(&agent.id, PROMPT_MARK, &[])
        .await
        .expect("the prompt is sent");

    // The call leaves the daemon and arrives on the peer's socket — as a
    // dispatch `request` naming the tool and its arguments, working in the
    // peer's directory with the `machine` argument taken out, which is the
    // proof it was routed out rather than run here.
    let task = next_on(&mut socket, "the dispatched call", |body| {
        let outer: Value = serde_json::from_str(body).ok()?;
        if outer["channel"] != json!("dispatch") {
            return None;
        }
        let frame: Value = serde_json::from_str(outer["value"].as_str()?).ok()?;
        (frame["kind"] == json!("request") && frame["tool_name"] == json!("bash"))
            .then(|| frame.to_string())
    })
    .await;
    let task: Value = serde_json::from_str(&task).expect("a dispatched call");
    assert_eq!(
        task["cwd"],
        json!(peer_dir.display().to_string()),
        "the call works in the directory the machine URL named: {task}"
    );
    let input: Value =
        serde_json::from_str(task["arguments_json"].as_str().expect("the call's input"))
            .expect("the input is JSON");
    assert!(
        input.get("machine").is_none(),
        "the machine URL chose the road and is not the tool's to read: {task}"
    );
    let command = input["command"]
        .as_str()
        .expect("the dispatched call is the command");
    assert!(
        command.contains("ran-here"),
        "the peer received the command the run placed: {task}"
    );

    // Nothing ran it here: the daemon forwarded the task, so its marker cannot
    // appear until the peer answers.
    assert!(
        !peer_marker.exists(),
        "the daemon ran a call it should have routed to the peer"
    );

    // The listing proves the collision this test exists for: the peer's entry
    // and the daemon's own carry the same machine code.
    let listed = stub
        .seen
        .lock()
        .expect("stub lock poisoned")
        .listed
        .clone()
        .expect("the run asked where calls may run");
    let peer_listed = peer_url(&listed, &peer_dir).expect("the listing names the peer");
    let own_listed = listed
        .lines()
        .find(|line| !line.ends_with(&format!(":{}", peer_dir.display())))
        .expect("the listing names the daemon itself");
    assert_eq!(
        code_of(&peer_listed),
        code_of(own_listed),
        "the two links share a machine code, which is what used to misroute the work: {listed}"
    );

    // The peer answers with the response message the call ended as, the way
    // `ride-std-dispatch-client` does, and the call completes with it.
    let outcome = json!({ "exit_code": 0, "stdout": "on-the-peer\\n", "stderr": "", "cut": null });
    let answer = json!({
        "kind": "response",
        "call_id": task["call_id"],
        "response": {
            "content_json": json!([{ "Text": outcome.to_string() }]).to_string(),
            "is_error": false,
        }
    });
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            frame("dispatch", &peer_uid, &answer.to_string()).into(),
        ))
        .await
        .expect("the answer is sent");

    wait_for("the run reported the peer's outcome", || {
        !stub
            .seen
            .lock()
            .expect("stub lock poisoned")
            .bash
            .is_empty()
    })
    .await;
    let reported = stub.seen.lock().expect("stub lock poisoned").bash.clone();
    assert!(
        reported[0].contains("on-the-peer"),
        "the answer that completed the call is the peer's: {reported:?}"
    );
}
