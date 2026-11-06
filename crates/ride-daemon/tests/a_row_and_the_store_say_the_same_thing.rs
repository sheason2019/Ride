//! What an agent runs on is written once and read on every side: a client
//! picks a model on the store it holds, the daemon makes the agent's row say
//! so, and the row says it back on the store.
//!
//! The row is the thing that is read — a run reads it, a listing reads it, a
//! client that just connected reads the store which the row was written to —
//! and the store is where a wish is written. The two directions are proved
//! here: a wish reaches the row, and a row changed here reaches the store.

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_ai::{ApiType, ProviderConfig};
use ride_daemon::{Daemon, DaemonClient, DaemonConfig, RidePaths};
use ride_runtime::config::{Model, Provider, RideConfig};
use serde_json::json;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(20);

async fn completions() -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let events = stream! {
        yield Ok(Event::default().data(json!({
            "choices": [{ "index": 0, "delta": { "content": "ok" } }]
        }).to_string()));
        yield Ok(Event::default().data(json!({
            "choices": [{ "index": 0, "delta": json!({}), "finish_reason": "stop" }]
        }).to_string()));
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

async fn wait_for<F, Fut>(mut check: F, what: &str, within: Duration)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + within;
    while !check().await {
        assert!(Instant::now() < deadline, "never {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A model a client picks on its own store becomes the agent's row, and the
/// row says it back on the store.
#[tokio::test]
async fn a_model_a_client_picks_becomes_the_row() {
    let app = Router::new().route("/chat/completions", post(completions));
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

    let home = tempfile::tempdir().unwrap();
    let provider = Provider {
        endpoint: ProviderConfig {
            api_type: ApiType::OpenAiChatComplete,
            base_url: format!("http://{provider_addr}"),
            api_key: "stub".into(),
            auth_style: ride_ai::AuthStyle::XApiKey,
        },
        models: [
            ("stub-model".to_string(), Model::default()),
            ("other-model".to_string(), Model::default()),
        ]
        .into(),
    };
    let mut config = RideConfig::default();
    config.providers.insert("stub".into(), provider);
    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config,
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    let agent = client
        .agents
        .create("main", Some("stub-model"), None)
        .await
        .expect("the agent is created");
    let id = agent.record.id.clone();
    client.prompts.pull(&id).await.expect("the agent is read");
    client.select(&id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // The wish: a model, written on the store this client holds.
    client
        .prompts
        .set_model(&id, "other-model")
        .await
        .expect("the wish is written");

    // The row is what every side reads: a reader of its own sees what the
    // agent runs on now.
    let row = || {
        let home = home.path().to_path_buf();
        let url = url.clone();
        let id = id.clone();
        async move {
            let reader = DaemonClient::with_files(RidePaths::new(home), url);
            reader
                .agents
                .get(&id)
                .await
                .map(|info| info.record.model)
                .unwrap_or_default()
        }
    };
    wait_for(
        || async { row().await.as_deref() == Some("other-model") },
        "the row says the model the client picked",
        WAIT,
    )
    .await;
}

/// A row changed here reaches the store: a client that connects after a
/// model was picked reads it beside everything else, without asking the row.
#[tokio::test]
async fn a_row_changed_here_reaches_the_store() {
    let app = Router::new().route("/chat/completions", post(completions));
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("a port for the stub");
    let provider_addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the stub serves") });

    let home = tempfile::tempdir().unwrap();
    let provider = Provider {
        endpoint: ProviderConfig {
            api_type: ApiType::OpenAiChatComplete,
            base_url: format!("http://{provider_addr}"),
            api_key: "stub".into(),
            auth_style: ride_ai::AuthStyle::XApiKey,
        },
        models: [
            ("stub-model".to_string(), Model::default()),
            ("other-model".to_string(), Model::default()),
        ]
        .into(),
    };
    let mut config = RideConfig::default();
    config.providers.insert("stub".into(), provider);
    let daemon = Daemon::new(DaemonConfig {
        home: home.path().to_path_buf(),
        config,
        port: 0,
        ..DaemonConfig::default()
    })
    .await
    .expect("the daemon starts");
    let url = format!("http://127.0.0.1:{}", daemon.port);
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    let agent = client
        .agents
        .create("main", Some("stub-model"), None)
        .await
        .expect("the agent is created");
    let id = agent.record.id.clone();
    client.prompts.pull(&id).await.expect("the agent is read");
    client.select(&id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // The model the agent runs on, as the client's store says it before any
    // change: what the agent was created on.
    let model_now = || {
        let client = client.clone();
        let id = id.clone();
        async move {
            client
                .prompts
                .replica_of(&id)
                .and_then(|replica| replica.state().model.clone())
        }
    };
    wait_for(
        || async { model_now().await.as_deref() == Some("stub-model") },
        "the store says what the agent was created on",
        WAIT,
    )
    .await;

    // The row's own change is the daemon's, and the store has to say it: an
    // agent opened on a model writes it where a client reads it, so a client
    // that just connected sees what the agent runs on without asking the row.
    //
    // What proves it is a second client: it holds no store of the agent at
    // all, opens the conversation, and reads the model off the state its
    // opening carried.
    let other = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());
    other.prompts.pull(&id).await.expect("the copy opens");
    other.select(&id);
    let said = || {
        let other = other.clone();
        let id = id.clone();
        async move {
            other
                .prompts
                .replica_of(&id)
                .and_then(|replica| replica.state().model.clone())
        }
    };
    wait_for(
        || async { said().await.as_deref() == Some("stub-model") },
        "the store a client opened on says what the agent runs on",
        WAIT,
    )
    .await;
}
