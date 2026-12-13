//! A bundle that declared `host_fs` reaches the client's real working
//! directory even when the host exported `PWD` equal to it.

#[path = "common/std_client.rs"]
mod std_client;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_kernel::{Daemon, DaemonConfig};
use serde_json::{Value, json};
use std_client::DaemonClient;

#[derive(Clone)]
struct ScriptedProvider {
    turns: Arc<AtomicUsize>,
    cwd: PathBuf,
    seen: Arc<Mutex<Vec<String>>>,
}

async fn completions(
    State(state): State<ScriptedProvider>,
    body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let req: Value = serde_json::from_slice(&body).unwrap_or_default();
    let turn = state.turns.fetch_add(1, Ordering::SeqCst);
    let tool_texts: Vec<String> = req["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .collect();
    state.seen.lock().unwrap().extend(tool_texts);

    let machine = req["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m["content"].as_str())
        .filter_map(|raw| {
            let body = raw.find('{').map_or(raw, |at| &raw[at..]);
            serde_json::from_str::<Value>(body).ok()
        })
        .find(|v| v.get("machines").is_some())
        .and_then(|listed| {
            listed["machines"]
                .as_array()?
                .iter()
                .filter_map(|m| m["machine"].as_str())
                .find(|url| url.ends_with(&format!(":{}", state.cwd.display())))
                .map(str::to_string)
        });

    let events = stream! {
        match turn {
            0 => {
                yield Ok(Event::default().data(call("c_machines", "machines", json!({}))));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            1 => {
                let machine = machine.expect("the client's working directory is listed");
                yield Ok(Event::default().data(call(
                    "c_instructions",
                    "instructions",
                    json!({ "machine": machine }),
                )));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            2 => {
                let machine = machine.expect("the client's working directory is listed");
                yield Ok(Event::default().data(call(
                    "c_read",
                    "read",
                    json!({ "machine": machine, "path": "Cargo.toml" }),
                )));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            3 => {
                let machine = machine.expect("the client's working directory is listed");
                yield Ok(Event::default().data(call(
                    "c_bash",
                    "bash",
                    json!({ "machine": machine, "command": "pwd" }),
                )));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            _ => {
                yield Ok(Event::default().data(text("host paths are readable")));
                yield Ok(Event::default().data(finish("stop")));
            }
        }
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

fn text(content: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": { "content": content } }] }).to_string()
}

fn call(id: &str, name: &str, args: Value) -> String {
    json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": args.to_string() }
                }]
            }
        }]
    })
    .to_string()
}

fn finish(reason: &str) -> String {
    json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }] }).to_string()
}

#[tokio::test]
async fn privileged_bundle_reads_host_cwd_even_when_pwd_matches() {
    let home = tempfile::tempdir().unwrap();
    let cwd = std::env::current_dir().expect("the test has a working directory");
    // The host exports the same directory the client runs in: the old bug.
    // SAFETY: this test binary holds one test, and the variable is set before
    // any Wasm host boots, so no other thread reads the environment here.
    unsafe {
        std::env::set_var("PWD", cwd.display().to_string());
    }

    let provider = ScriptedProvider {
        turns: Arc::new(AtomicUsize::new(0)),
        cwd: cwd.clone(),
        seen: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(provider.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    std_client::seed_engine(home.path());
    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config: Some(json!({
            "providers": {
                "mock": {
                    "apiType": "openai_chat_complete",
                    "base_url": format!("http://{provider_addr}"),
                    "api_key": "test-key",
                    "models": { "pwd-model": {} }
                }
            }
        })),
        port: 0,
        remote_secret: Some("pwd-secret".into()),
        ..DaemonConfig::default()
    })
    .await
    .expect("daemon boots");

    let url = format!("http://127.0.0.1:{}", daemon.port);
    let token = DaemonClient::login(&url, "pwd-secret")
        .await
        .expect("login");
    let client = DaemonClient::with_token(&url, token);
    tokio::time::sleep(Duration::from_millis(500)).await;

    let created = client
        .create_agent("pwd-worker", Some("pwd-model"), None)
        .await
        .expect("create agent");
    let agent_id = created.id;
    client.select(&agent_id);
    client
        .send_chat(&agent_id, "read the workspace", &[])
        .await
        .expect("send a turn");

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = client
            .get_agent(&agent_id)
            .await
            .expect("inspect the conversation")
            .state_label()
            .to_string();
        if state == "idle" && provider.turns.load(Ordering::SeqCst) >= 5 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the agent never settled (turns={})",
            provider.turns.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let seen = provider.seen.lock().unwrap();
    assert!(
        seen.iter().any(|text| text.contains("[package]")),
        "read returned the client's Cargo.toml: {seen:?}"
    );
    // The shell may name the place in its own syntax (a POSIX sh under Windows
    // reports /… for the same directory), so the directory's own name is what
    // must match.
    let cwd_name = cwd
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ran_in_cwd = |text: &str| {
        let body = text.find('{').map_or(text, |at| &text[at..]);
        let stdout = match serde_json::from_str::<Value>(body) {
            Ok(value) => value["stdout"].as_str().unwrap_or("").to_string(),
            Err(_) => text.to_string(),
        };
        stdout.contains(&cwd.display().to_string())
            || stdout
                .trim()
                .trim_end_matches(['/', '\\'])
                .ends_with(&cwd_name)
    };
    assert!(
        seen.iter().any(|text| ran_in_cwd(text)),
        "bash ran in the client's working directory: {seen:?}"
    );
    assert!(
        !seen.iter().any(|text| text.contains("does not exist")),
        "no tool saw the working directory as missing: {seen:?}"
    );
    assert!(
        !seen.iter().any(|text| text.contains("/host/")),
        "no tool leaked the virtual host mount: {seen:?}"
    );
}
