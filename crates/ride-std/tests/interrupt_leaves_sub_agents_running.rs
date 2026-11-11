//! Whether an interrupt reaches beyond the agent it was sent to.
//!
//! A user can stop the agent they are talking to while its sub-agent works on
//! a task of its own; what that stop is allowed to end is the one agent's run.
//! The layers each claim single-agent scope on their own — the agent stops one
//! run, the runtime stops one agent, the daemon routes one command — and the
//! only way to tell whether anything between them leaks the stop to the
//! sub-agent is to run the whole path: a daemon over a workspace whose only
//! provider is a stub serving replies this test scripts, an agent that
//! delegates real work through the real `sub_agent` tool, both runs held busy
//! on streams the stub refuses to end, and an interrupt that travels the way a
//! client's does — written into the agent's store and pushed to the daemon.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_std::Status;
use ride_std::config::{Model, Provider, RideConfig};
use ride_std::{ApiType, ContentBlock, ProviderConfig};
use ride_std::{Daemon, DaemonClient, DaemonConfig, RidePaths};
use serde_json::{Value, json};
use tokio::sync::watch;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(20);

/// The provider this test runs on: the first reply it serves opens a
/// `sub_agent` call, and every reply after that is held open — one text
/// increment, then silence — until the test releases it, so a run reading one
/// stays busy as long as the test wants. How many replies were asked for is
/// counted, for the test to wait on and to prove no run was restarted.
#[derive(Clone)]
struct Stub {
    replies: Arc<AtomicUsize>,
    released: watch::Sender<bool>,
}

/// One reply: the delegation on the first request, a held one after.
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

/// The reply that makes the caller delegate: a `sub_agent` call through the
/// same wire shape a real endpoint streams one.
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

/// The id of agent `name` among `parent`'s sub-agents, from the workspace on
/// disk — the sub-agent belongs to its parent, so no listing carries it, while
/// its row names it and the id is all this is for: what the test asserts about
/// the sub-agent it then asks the daemon itself.
fn sub_agent_id(home: &Path, parent: &str, name: &str) -> Option<String> {
    let sub_agents = home.join("agents").join(parent).join("sub-agent");
    let rows = std::fs::read_dir(sub_agents).ok()?;
    rows.flatten()
        .map(|row| row.path().join("agent.json"))
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
        .find(|row| row["name"] == json!(name))
        .and_then(|row| row["id"].as_str().map(str::to_string))
}

#[tokio::test]
async fn an_interrupted_agent_leaves_its_sub_agents_running() {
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
    let provider = Provider {
        endpoint: ProviderConfig {
            api_type: ApiType::OpenAiChatComplete,
            base_url: format!("http://{provider_addr}"),
            api_key: "stub".into(),
            auth_style: ride_std::AuthStyle::XApiKey,
        },
        models: [("stub-model".into(), Model::default())].into(),
    };
    let mut config = RideConfig::default();
    config.providers.insert("stub".into(), provider);
    ride_std::install_kernel_host!();
    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config,
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url);

    // The user's agent, and the delegation that puts its sub-agent to work.
    let main = client
        .agents
        .create("main", None, None)
        .await
        .expect("the agent is created");
    let main_id = main.record.id.clone();
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .prompts
        .chat(
            &main_id,
            &[ContentBlock::Text {
                text: "delegate the work".into(),
            }],
        )
        .await
        .expect("the prompt is sent");

    // Three replies are asked for: the delegation, the sub-agent's held one,
    // and the caller's own held one behind the tool's answer. Until the third
    // arrives, the interrupt could still land between the rounds.
    let deadline = Instant::now() + WAIT;
    while stub.replies.load(Ordering::SeqCst) < 3 {
        assert!(
            Instant::now() < deadline,
            "the runs never reached the stub: {} replies",
            stub.replies.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let worker_id = loop {
        if let Some(id) = sub_agent_id(home.path(), &main_id, "worker") {
            assert_eq!(
                client
                    .agents
                    .get(&id)
                    .await
                    .expect("the worker answers")
                    .record
                    .parent_id,
                Some(main_id.clone()),
                "the worker is main's sub-agent"
            );
            break id;
        }
        assert!(
            Instant::now() < deadline,
            "the sub-agent never appeared in the workspace"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    // Both runs are busy — the user's and its sub-agent's, on held replies.
    let busy = |status: Status| matches!(status, Status::Answering | Status::Compacting);
    let main_now = client.agents.get(&main_id).await.expect("main answers");
    let worker_now = client
        .agents
        .get(&worker_id)
        .await
        .expect("the worker answers");
    assert!(
        busy(main_now.status.clone()),
        "main is busy: {:?}",
        main_now.status
    );
    assert!(
        busy(worker_now.status.clone()),
        "the worker is busy: {:?}",
        worker_now.status
    );

    // The stop, the way a client sends it: an action in the document. That a
    // run was in flight is what the status says it settled from.
    client
        .prompts
        .interrupt(&main_id)
        .await
        .expect("the interrupt is asked for");

    // The caller's run stopped; the sub-agent's did not.
    let stopped = loop {
        let stopped = client.agents.get(&main_id).await.expect("main answers");
        if stopped.status == Status::Interrupted {
            break stopped;
        }
        assert!(
            Instant::now() < deadline,
            "the stop never settled: {:?}",
            stopped.status
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(stopped.status, Status::Interrupted, "main settled");
    let kept = client
        .agents
        .get(&worker_id)
        .await
        .expect("the worker answers");
    assert!(
        busy(kept.status.clone()),
        "the worker keeps running after its parent was interrupted: {:?}",
        kept.status
    );
    // The stop had a moment to travel: the worker is still on its reply.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let still = client
        .agents
        .get(&worker_id)
        .await
        .expect("the worker answers");
    assert!(
        busy(still.status.clone()),
        "the worker is on its reply all the while: {:?}",
        still.status
    );

    // What the stop left alone also finishes on its own: released, the
    // sub-agent's run reads its reply to the end and settles idle — not cut,
    // not failed — while the interrupted caller stays stopped and no run asks
    // for another reply.
    stub.released.send(true).expect("the stub is released");
    let deadline = Instant::now() + WAIT;
    loop {
        let worker = client
            .agents
            .get(&worker_id)
            .await
            .expect("the worker answers");
        if worker.status == Status::Idle {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the worker never finished: {:?}",
            worker.status
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let ended = client.agents.get(&main_id).await.expect("main answers");
    assert_eq!(
        ended.status,
        Status::Interrupted,
        "the interrupted agent does not restart"
    );
    assert_eq!(
        stub.replies.load(Ordering::SeqCst),
        3,
        "no run was started again"
    );
}
