//! A tool's guidance travels with the tool, so an agent is taught only the
//! tools it is offered. A paragraph about `media` in a sub-agent's system
//! prompt teaches a tool that sub-agent does not have; a paragraph about
//! `audit` or `sub_agent` in every prompt teaches a tool everyone happens to
//! share. The real proof is the provider's first request: read the system
//! message and the tool catalogue a live daemon actually sent, with only the
//! media bundle installed, and check that the headings are gone from the
//! prompt and the sentences live in the three tools' own descriptions.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_kernel::{Daemon, DaemonConfig, RidePaths};
use ride_ratatui::engine::DaemonClient;
use serde_json::{Value, json};

mod common;

#[path = "common/bundles.rs"]
mod bundles;

/// How long the test waits for the run to settle.
const WAIT: Duration = Duration::from_secs(30);

/// The stub keeps the first request whole: both the system message and the
/// `tools` array are read exactly as they travelled to the provider.
#[derive(Clone, Default)]
struct Stub {
    first: Arc<Mutex<Option<Value>>>,
}

async fn completions(
    State(stub): State<Stub>,
    body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let mut first = stub.first.lock().expect("stub lock poisoned");
    if first.is_none() {
        *first = Some(request);
    }
    drop(first);

    let events = stream! {
        yield Ok(Event::default().data(
            json!({ "choices": [{ "index": 0, "delta": { "content": "noted" } }] }).to_string(),
        ));
        yield Ok(Event::default().data(
            json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }).to_string(),
        ));
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

/// The system message text of one provider request, whatever shape its
/// content takes.
fn system_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|message| message["role"] == json!("system"))
        .map(|message| match &message["content"] {
            Value::String(text) => text.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join(""),
            _ => String::new(),
        })
        .unwrap_or_default()
}

/// The tool names and descriptions in one provider request, read from the
/// same `function` shape the provider writes on the wire.
fn descriptions(request: &Value) -> Vec<(String, String)> {
    request["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| {
            let function = &tool["function"];
            Some((
                function["name"].as_str()?.to_string(),
                function["description"].as_str()?.to_string(),
            ))
        })
        .collect()
}

fn description<'a>(tools: &'a [(String, String)], name: &str) -> &'a str {
    tools
        .iter()
        .find(|(tool, _)| tool == name)
        .map(|(_, text)| text.as_str())
        .unwrap_or_else(|| panic!("the model was offered `{name}`: {tools:?}"))
}

#[tokio::test]
async fn a_tools_carry_their_own_guidance() {
    let home = tempfile::tempdir().unwrap();
    bundles::install_bundles(home.path(), &["ride-mod-media"]);

    let stub = Stub::default();
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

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
    .expect("the daemon boots");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    let agent = client
        .create_agent("alice", Some("stub-model"), None)
        .await
        .expect("the agent");
    let id = agent.id;
    client.select(&id);
    client
        .send_chat(&id, "hello", &[])
        .await
        .expect("the turn is sent");

    let deadline = Instant::now() + WAIT;
    loop {
        let doc = common::conversation_doc(home.path(), &url, &id).await;
        if doc["state"].as_str() == Some("idle") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the run never went idle within {}s: {}",
            WAIT.as_secs(),
            doc["state"]
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let first = stub
        .first
        .lock()
        .expect("stub lock poisoned")
        .clone()
        .expect("the first request reached the stub");
    let system = system_text(&first);
    assert!(
        system.contains("你是 Ride 中的一个智能体"),
        "the agent's identity stays in the system prompt: {system}"
    );
    for heading in ["## 子 agent 与任务", "## 历史与审计", "## 工作区媒体"] {
        assert!(
            !system.contains(heading),
            "`{heading}` is not taught to every agent: {system}"
        );
    }

    let tools = descriptions(&first);
    let sub_agent = description(&tools, "sub_agent");
    assert!(
        sub_agent.contains("`send_from: agent:<name>`"),
        "sub_agent says how a report wakes the parent: {sub_agent}"
    );
    assert!(
        sub_agent.contains("用 `sub_agents` 查看你拥有的子 agent 及各自状态"),
        "sub_agent says how to list the sub-agents: {sub_agent}"
    );

    let audit = description(&tools, "audit");
    assert!(
        audit.contains("标记为 cut 的条目是不完整的"),
        "audit explains a cut entry: {audit}"
    );
    assert!(
        audit.contains("先用 `sub_agents` 看状态，再用 `audit` 查它到底做了什么"),
        "audit explains a stuck sub-agent: {audit}"
    );

    let media = description(&tools, "media");
    assert!(
        media.contains("没有资产导入工具"),
        "media says there is no import tool: {media}"
    );
    assert!(
        media.contains("不要直接编辑 `config.json`"),
        "media says not to edit config.json: {media}"
    );
}
