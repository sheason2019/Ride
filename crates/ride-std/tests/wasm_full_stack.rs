//! End-to-end test proving `Daemon` + `DaemonClient` run the complete AI +
//! Agent + Runtime + Dispatched Tool (`machines` + `bash` + `write` + `read`) +
//! Loro CRDT persistence pipeline inside `ride_std.wasm` hosted by `ride-kernel`.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_std::config::{Model, Provider, RideConfig};
use ride_std::{
    ApiType, AuthStyle, ContentBlock, Daemon, DaemonClient, DaemonConfig, Prompt, ProviderConfig,
    RidePaths, Role, Status,
};
use serde_json::{Value, json};

#[derive(Clone)]
struct ScriptedProvider {
    turns: Arc<AtomicUsize>,
    target_file: std::path::PathBuf,
    home: std::path::PathBuf,
}

async fn completions(
    State(state): State<ScriptedProvider>,
    body: Bytes,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let req: Value = serde_json::from_slice(&body).unwrap_or_default();
    let turn = state.turns.fetch_add(1, Ordering::SeqCst);

    let machine = req["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m["content"].as_str())
        .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
        .find(|v| v.get("machines").is_some())
        .and_then(|listed| {
            listed["machines"]
                .as_array()?
                .iter()
                .filter_map(|m| m["machine"].as_str())
                .find(|url| url.ends_with(&format!(":{}", state.home.display())))
                .map(str::to_string)
        });

    let target_file = state.target_file.display().to_string();
    let events = stream! {
        match turn {
            0 => {
                yield Ok(Event::default().data(call("call_1", "machines", json!({}))));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            1 => {
                let machine = machine.expect("daemon machine URL listed");
                yield Ok(Event::default().data(call(
                    "call_2",
                    "write",
                    json!({
                        "machine": machine,
                        "path": target_file,
                        "content": "written from ride_std.wasm\n",
                    }),
                )));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            2 => {
                let machine = machine.expect("daemon machine URL listed");
                yield Ok(Event::default().data(call(
                    "call_3",
                    "bash",
                    json!({
                        "machine": machine,
                        "command": format!("cat {target_file}"),
                    }),
                )));
                yield Ok(Event::default().data(finish("tool_calls")));
            }
            _ => {
                yield Ok(Event::default().data(text("wasm end-to-end complete")));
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
                    "function": {
                        "name": name,
                        "arguments": args.to_string()
                    }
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
async fn ride_std_wasm_runs_full_workspace_ai_agent_and_tools_on_ride_kernel() {
    ride_std::install_kernel_host!();

    let home = tempfile::tempdir().unwrap();
    let target_file = home.path().join("wasm_output.txt");
    let provider_state = ScriptedProvider {
        turns: Arc::new(AtomicUsize::new(0)),
        target_file: target_file.clone(),
        home: home.path().to_path_buf(),
    };
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(provider_state.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut ride_cfg = RideConfig::default();
    ride_cfg.providers.insert(
        "mock".into(),
        Provider {
            endpoint: ProviderConfig {
                api_type: ApiType::OpenAiChatComplete,
                base_url: format!("http://{provider_addr}"),
                api_key: "secret-key".into(),
                auth_style: AuthStyle::Bearer,
            },
            models: [("wasm-model".into(), Model::default())].into(),
        },
    );

    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config: ride_cfg,
        port: 0,
        remote_secret: Some("remote-pass".into()),
        ..DaemonConfig::default()
    })
    .await
    .expect("wasm daemon boots on ride-kernel");

    let url = format!("http://127.0.0.1:{}", daemon.port);

    // Verify remote secret login (Argon2id + HMAC + EdDSA JWT inside Wasm)
    let token = DaemonClient::login(&url, "remote-pass")
        .await
        .expect("challenge-response login succeeds inside Wasm");
    let client = DaemonClient::with_token(url.clone(), token);

    let created = client
        .agents
        .create("wasm-worker", Some("wasm-model"), None)
        .await
        .expect("create agent inside Wasm");
    let agent_id = created.record.id.clone();

    client.select(&agent_id);
    tokio::time::sleep(Duration::from_millis(200)).await;

    client
        .prompts
        .chat(
            &agent_id,
            &[ContentBlock::Text {
                text: "run tools via wasm".into(),
            }],
        )
        .await
        .expect("append prompt to Loro inbox");

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(view) = client.prompts.view_of(&agent_id) {
            let entries = view.entries();
            let completed = view.state() == Some(Status::Idle)
                && entries.iter().any(|rec| match &rec.prompt {
                    Prompt::Provider(p) if p.role == Role::Assistant => p.content.iter().any(
                        |b| matches!(b, ContentBlock::Text { text } if text.contains("wasm end-to-end complete")),
                    ),
                    _ => false,
                });
            if completed {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for Wasm agent loop to finish (turns={})",
            provider_state.turns.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(provider_state.turns.load(Ordering::SeqCst), 4);
    assert_eq!(
        std::fs::read_to_string(&target_file).unwrap(),
        "written from ride_std.wasm\n"
    );
    assert!(
        home.path()
            .join("agents")
            .join(&agent_id)
            .join("conversation/snapshot.loro")
            .is_file(),
        "Loro conversation snapshot persisted by ride_std.wasm"
    );

    let _ = RidePaths::new(home.path());
}
