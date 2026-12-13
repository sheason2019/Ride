//! An `instructions` call reads the directory the caller names, not the
//! process's own: the rule files from that directory up to its git root, a
//! repeated body once, and the skills under both `.agents/skills` and
//! `.claude/skills` at each level. A subdirectory's own rules are not read
//! until a call names it. The proof is the tool result the scripted provider
//! was handed, which quotes the paths the model would use to read each file.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_kernel::{Daemon, DaemonConfig, RidePaths};
use serde_json::{Value, json};
use std_client::DaemonClient;

#[path = "common/mod.rs"]
mod common;

/// How long the test waits for the run to settle.
const WAIT: Duration = Duration::from_secs(30);

const NAMED_RULE_MARKER: &str = "NAMED-RULE-MARKER";
const NAMED_GEMINI_MARKER: &str = "NAMED-GEMINI-MARKER";
const BELOW_MARKER: &str = "BELOW-MARKER";
const CLAUDE_SKILL_MARKER: &str = "CLAUDE-SKILL-MARKER";
const AGENTS_SKILL_MARKER: &str = "AGENTS-SKILL-MARKER";

/// The named directory, and every tool result the requests quote.
struct Stub {
    cwd: String,
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    turns: usize,
    results: Vec<String>,
}

enum Reply {
    Call { id: &'static str, arguments: Value },
    Done(&'static str),
}

async fn completions(
    State(stub): State<Arc<Stub>>,
    body: axum::body::Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let reply = route(&stub, tool_results(&request));
    let events = stream! {
        match reply {
            Reply::Call { id, arguments } => {
                yield Ok(Event::default().data(call(id, "instructions", arguments)));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            Reply::Done(answer) => {
                yield Ok(Event::default().data(text(answer)));
                yield Ok(Event::default().data(finish("stop")));
            }
        }
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

/// The first turn asks for the named directory; the next just settles the run.
/// Every tool result the run quotes is kept first.
fn route(stub: &Stub, tools: Vec<String>) -> Reply {
    let mut seen = stub.seen.lock().expect("stub lock poisoned");
    seen.results.extend(tools);
    seen.turns += 1;
    match seen.turns {
        1 => Reply::Call {
            id: "call_instructions",
            arguments: json!({ "cwd": stub.cwd }),
        },
        _ => Reply::Done("done"),
    }
}

/// The results of the tool calls the run made, in order.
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

/// One tool call, in the same wire shape a real endpoint streams one.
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

#[tokio::test]
async fn an_instructions_call_reads_the_directory_it_names() {
    let elsewhere = tempfile::tempdir().unwrap();
    let root = elsewhere.path();
    std::fs::create_dir(root.join(".git")).unwrap();
    std::fs::write(root.join("AGENTS.md"), NAMED_RULE_MARKER).unwrap();
    std::fs::write(root.join("CLAUDE.md"), NAMED_RULE_MARKER).unwrap();
    std::fs::write(root.join("GEMINI.md"), NAMED_GEMINI_MARKER).unwrap();
    std::fs::create_dir_all(root.join(".claude/skills/claude-only")).unwrap();
    std::fs::write(
        root.join(".claude/skills/claude-only/SKILL.md"),
        format!("---\nname: claude-only\ndescription: {CLAUDE_SKILL_MARKER}\n---\n"),
    )
    .unwrap();
    std::fs::create_dir_all(root.join(".agents/skills/agents-only")).unwrap();
    std::fs::write(
        root.join(".agents/skills/agents-only/SKILL.md"),
        format!("---\nname: agents-only\ndescription: {AGENTS_SKILL_MARKER}\n---\n"),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("below")).unwrap();
    std::fs::write(root.join("below/AGENTS.md"), BELOW_MARKER).unwrap();

    let stub = Arc::new(Stub {
        cwd: root.display().to_string(),
        seen: Mutex::new(Seen::default()),
    });
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

    let home = tempfile::tempdir().unwrap();
    std_client::seed_engine(home.path());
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
        .send_chat(&id, "read the named directory", &[])
        .await
        .expect("the turn is sent");

    let deadline = Instant::now() + WAIT;
    loop {
        let doc = common::conversation_doc(home.path(), &url, &id).await;
        let answered = stub
            .seen
            .lock()
            .expect("stub lock poisoned")
            .results
            .iter()
            .any(|raw| raw.contains(NAMED_RULE_MARKER));
        if doc["state"].as_str() == Some("idle") && answered {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the instructions call never settled: {}",
            doc["state"]
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let results = stub
        .seen
        .lock()
        .expect("stub lock poisoned")
        .results
        .clone();
    let answer = results
        .iter()
        .find(|raw| raw.contains(NAMED_RULE_MARKER))
        .expect("the instructions tool answered");
    assert_eq!(
        answer.matches(NAMED_RULE_MARKER).count(),
        1,
        "two files with the same body are read once: {answer}"
    );
    assert!(
        answer.contains(NAMED_GEMINI_MARKER),
        "the third rule file is read: {answer}"
    );
    assert!(
        answer.contains(CLAUDE_SKILL_MARKER),
        "a skill under .claude/skills is listed: {answer}"
    );
    assert!(
        answer.contains(AGENTS_SKILL_MARKER),
        "a skill under .agents/skills is listed: {answer}"
    );
    assert!(
        !answer.contains(BELOW_MARKER),
        "a subdirectory's rules are not read: {answer}"
    );
    assert!(
        answer.contains(&format!(
            "{}:\n{NAMED_RULE_MARKER}",
            root.join("AGENTS.md").display()
        )),
        "the rule file is named by its host path: {answer}"
    );
    assert!(
        !answer.contains("/host/"),
        "no guest path leaks into the answer: {answer}"
    );
}
