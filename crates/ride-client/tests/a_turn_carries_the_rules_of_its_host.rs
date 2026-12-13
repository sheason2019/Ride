//! A turn carries the rules of its host: the first provider request a live
//! daemon sends holds the `AGENTS.md` and `CLAUDE.md` of the project it works
//! in, alongside the skills listed for that directory and the host paths
//! where the model can read each file. Rules in a deeper directory, or in a
//! directory outside the project's git root, are not gathered in advance: an
//! agent reads those when it starts working there. The proof is the system
//! message the stub provider actually received, not the module's own idea of
//! what it sent.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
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
use serde_json::{Value, json};
use std_client::DaemonClient;

mod common;

/// How long the test waits for the run to settle.
const WAIT: Duration = Duration::from_secs(30);

/// Puts the process in `dir` for as long as it lives: the engine reads its
/// working directory from the process, so a test that wants a project of its
/// own has to stand in it.
struct StandIn(std::path::PathBuf);

impl StandIn {
    fn enter(dir: &Path) -> Self {
        let before = std::env::current_dir().expect("the test has a working directory");
        // This binary holds one test, and nothing runs beside it before the
        // daemon boots, so changing the process's directory is ours to undo.
        std::env::set_current_dir(dir).expect("the project is a directory");
        Self(before)
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.0);
    }
}

/// The stub keeps the first request whole: the system message is read exactly
/// as it travelled to the provider.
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

#[tokio::test]
async fn a_turn_carries_the_rules_of_its_host() {
    let tree = tempfile::tempdir().unwrap();
    let project = tree.path().join("project");
    let outside = tree.path().join("outside");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(project.join("deep")).unwrap();
    std::fs::create_dir_all(project.join(".agents/skills/demo")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(project.join("AGENTS.md"), "RULE-FROM-AGENTS-MARKER\n").unwrap();
    std::fs::write(project.join("CLAUDE.md"), "RULE-FROM-CLAUDE-MARKER\n").unwrap();
    std::fs::write(project.join("GEMINI.md"), "").unwrap();
    std::fs::write(project.join("deep/AGENTS.md"), "RULE-FROM-DEEP-MARKER\n").unwrap();
    std::fs::write(outside.join("AGENTS.md"), "RULE-FROM-OUTSIDE-MARKER\n").unwrap();
    std::fs::write(
        project.join(".agents/skills/demo/SKILL.md"),
        "---\nname: demo\ndescription: DEMO-SKILL-MARKER shows a skill the prompt lists\n---\n\nBody the prompt does not carry: SKILL-BODY-MARKER.\n",
    )
    .unwrap();

    let _stand_in = StandIn::enter(&project);
    // macOS resolves a tempdir's `/var/…` to `/private/var/…`, and the prompt
    // shows the resolved path. Compare against what the process now says.
    let shown = std::env::current_dir().unwrap();

    let stub = Stub::default();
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
        system.contains("RULE-FROM-AGENTS-MARKER"),
        "the project's AGENTS.md is in the prompt: {system}"
    );
    assert!(
        system.contains("RULE-FROM-CLAUDE-MARKER"),
        "the project's CLAUDE.md is in the prompt: {system}"
    );
    assert!(
        system.find("RULE-FROM-AGENTS-MARKER") < system.find("RULE-FROM-CLAUDE-MARKER"),
        "the nearer name is read last: {system}"
    );
    assert!(
        system.contains("DEMO-SKILL-MARKER"),
        "the skill is listed: {system}"
    );
    assert!(
        !system.contains("SKILL-BODY-MARKER"),
        "a skill's body is not read into the prompt: {system}"
    );
    assert!(
        !system.contains("RULE-FROM-DEEP-MARKER"),
        "a subdirectory's rules are not gathered in advance: {system}"
    );
    assert!(
        !system.contains("RULE-FROM-OUTSIDE-MARKER"),
        "a directory outside the project is not gathered: {system}"
    );
    assert!(
        system.contains(&format!(
            "{}:\nRULE-FROM-AGENTS-MARKER",
            shown.join("AGENTS.md").display()
        )),
        "the model is told where to read the file: {system}"
    );
    assert!(
        system.contains(&format!("cwd: {}", shown.display())),
        "the model is told where it works: {system}"
    );
}
