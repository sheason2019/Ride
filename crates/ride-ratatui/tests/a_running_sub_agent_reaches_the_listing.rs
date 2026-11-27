//! Whether a sub-agent at work reaches the listing a screen reads.
//!
//! The listing carries the workspace's top-level agents whole, and the
//! sub-agents whose runtime stands open beside them — the ones at work. A
//! screen drawing that listing is how a running sub-agent becomes visible at
//! all: it is not a conversation of the workspace's own, so no top-level row
//! names it, and nothing else tells a screen it exists.
//!
//! What has to be true: a sub-agent put to work by a real delegation over a
//! real daemon appears in `agent_list` with its parent's id, its run state
//! moving from busy to idle there, and the top-level agent it belongs to still
//! listed beside it. Run against the whole path — a daemon over a workspace
//! whose only provider is a stub serving replies this test scripts — because a
//! filter applied to the wrong side of the listing is what hides it.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_kernel::{Daemon, DaemonConfig, RidePaths};
use ride_ratatui::engine::DaemonClient;
use ride_ratatui::engine::view::AgentView;
use serde_json::json;
use tokio::sync::watch;

#[path = "common/bundles.rs"]
mod bundles;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(20);

/// The provider this test runs on: the first reply opens a `sub_agent` call,
/// and every reply after that is held open — one text increment, then silence
/// — until the test releases it, so the sub-agent stays at work while the test
/// watches the listing.
#[derive(Clone)]
struct Stub {
    replies: Arc<AtomicUsize>,
    released: watch::Sender<bool>,
}

async fn completions(
    State(stub): State<Stub>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let reply = stub.replies.fetch_add(1, Ordering::SeqCst);
    let mut released = stub.released.subscribe();
    let events = stream! {
        if reply == 0 {
            yield Ok(Event::default().data(sub_agent_call()));
            yield Ok(Event::default().data(finish("tool_calls")));
        } else {
            yield Ok(Event::default().data(text("working")));
            while !*released.borrow_and_update() {
                let _ = released.changed().await;
            }
            yield Ok(Event::default().data(text(" and done")));
            yield Ok(Event::default().data(finish("stop")));
        }
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

fn text(delta: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": delta } }] }).to_string()
}

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": json!({}), "finish_reason": reason }] }).to_string()
}

/// The reply that makes the caller delegate, through the same wire shape a
/// real endpoint streams one.
fn sub_agent_call() -> String {
    json!({
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": "call_worker",
                    "type": "function",
                    "function": {
                        "name": "sub_agent",
                        "arguments": json!({
                            "name": "worker",
                            "prompt": "keep working until the test lets you finish"
                        }).to_string()
                    }
                }]
            }
        }]
    })
    .to_string()
}

/// Whether `agent` is a run in flight, by the labels the listing carries.
fn busy(agent: &AgentView) -> bool {
    matches!(agent.state_label(), "answering" | "compacting")
}

/// The listing as the client holds it now, once it holds one.
fn listing(client: &DaemonClient) -> Option<Vec<AgentView>> {
    client.agent_list().borrow().clone()
}

/// Waits for `wanted` among the listing's rows, or says what the listing held
/// instead.
async fn await_row(
    client: &DaemonClient,
    deadline: Instant,
    wanted: &str,
    found: impl Fn(&[AgentView]) -> bool,
) -> Vec<AgentView> {
    loop {
        if let Some(rows) = listing(client)
            && found(&rows)
        {
            return rows;
        }
        assert!(
            Instant::now() < deadline,
            "{wanted}; the listing held {:?}",
            listing(client).map(|rows| rows
                .iter()
                .map(|row| (
                    row.name.clone(),
                    row.parent_id.clone(),
                    row.state_label().to_string()
                ))
                .collect::<Vec<_>>())
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_running_sub_agent_reaches_the_listing() {
    // The provider: replies scripted above, on an address of its own.
    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
        released: watch::channel(false).0,
    };
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

    // The daemon: a workspace of its own whose only model is the stub.
    let home = tempfile::tempdir().unwrap();
    bundles::install_bundles(home.path(), &["ride-mod-subagents"]);
    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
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
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url);

    let main: AgentView = client
        .create_agent("main", None, None)
        .await
        .expect("the agent is created");
    let main_id = main.id.clone();
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // The top-level agent is in the listing before anything is delegated.
    let deadline = Instant::now() + WAIT;
    await_row(
        &client,
        deadline,
        "main never reached the listing",
        |rows| {
            rows.iter()
                .any(|row| row.id == main_id && row.parent_id.is_none())
        },
    )
    .await;

    client
        .send_chat(&main_id, "delegate the work", &[])
        .await
        .expect("the prompt is sent");

    // The delegation is answered first, and the sub-agent's run follows: two
    // replies until the sub-agent is at work.
    while stub.replies.load(Ordering::SeqCst) < 2 {
        assert!(
            Instant::now() < deadline,
            "the runs never reached the stub: {} replies",
            stub.replies.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The row the whole test is about: the sub-agent, named with its parent.
    // Before this change the listing dropped every sub-agent row, and this
    // wait is what ran out.
    let rows = await_row(
        &client,
        deadline,
        "the sub-agent never reached the listing",
        |rows| {
            rows.iter()
                .any(|row| row.name == "worker" && row.parent_id.as_deref() == Some(&main_id))
        },
    )
    .await;
    let worker = rows
        .iter()
        .find(|row| row.name == "worker")
        .expect("the worker is listed");
    let worker_id = worker.id.clone();
    assert_eq!(
        worker.parent_id.as_deref(),
        Some(main_id.as_str()),
        "the row names the agent it belongs to"
    );
    assert!(
        busy(worker),
        "the worker is at work: {}",
        worker.state_label()
    );

    // The top-level agent beside it is untouched by the change.
    let top = rows
        .iter()
        .find(|row| row.id == main_id)
        .expect("main is still listed");
    assert!(
        top.parent_id.is_none(),
        "a top-level row still carries no parent"
    );

    // And its run is reported moving, not merely present once: released, the
    // sub-agent settles, and the listing says so.
    stub.released.send(true).expect("the stub is released");
    let rows = await_row(
        &client,
        deadline,
        "the worker never settled in the listing",
        |rows| rows.iter().any(|row| row.id == worker_id && !busy(row)),
    )
    .await;
    let settled = rows
        .iter()
        .find(|row| row.id == worker_id)
        .expect("the worker is still listed once it settles");
    assert_eq!(
        settled.state_label(),
        "idle",
        "a finished run reads idle in the listing"
    );
}
