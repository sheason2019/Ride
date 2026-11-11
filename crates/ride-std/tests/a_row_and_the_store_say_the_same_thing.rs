//! What an agent runs on is written once and read on every side: a client
//! picks a model in the document, the daemon makes the agent's row say so,
//! and every side that reads a row rather than a document is told.
//!
//! The row is what a run and a listing read; the document is where a pick is
//! written. The two directions are proved here: a pick reaches the row, and a
//! row a process was opened on is what the document says.

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::Stream;
use ride_std::config::{Model, Provider, RideConfig};
use ride_std::{ApiType, ProviderConfig};
use ride_std::{Daemon, DaemonClient, DaemonConfig, RidePaths};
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
            auth_style: ride_std::AuthStyle::XApiKey,
        },
        models: [
            (
                "stub-model".to_string(),
                Model {
                    effort: vec![ride_std::Effort::High],
                    ..Model::default()
                },
            ),
            ("other-model".to_string(), Model::default()),
        ]
        .into(),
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
    let client = DaemonClient::with_files(RidePaths::new(home.path()), url.clone());

    let agent = client
        .agents
        .create("main", Some("stub-model"), Some("high"))
        .await
        .expect("the agent is created");
    let id = agent.record.id.clone();
    client.select(&id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // The wish: a model that declares no thinking effort, chosen while the
    // agent still holds `high` from the previous model. The incompatible
    // effort falls back to the new model's default so the model switch takes
    // effect.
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
                .map(|info| (info.record.model, info.record.effort))
                .unwrap_or_default()
        }
    };
    wait_for(
        || async { row().await == (Some("other-model".into()), None) },
        "the row says the model the client picked and clears the incompatible effort",
        WAIT,
    )
    .await;

    // A default effort is cleared too when the client explicitly sets None.
    client
        .prompts
        .set_model(&id, "stub-model")
        .await
        .expect("switch back to stub-model");
    wait_for(
        || async { row().await.0.as_deref() == Some("stub-model") },
        "the row switches back to stub-model",
        WAIT,
    )
    .await;
    client
        .prompts
        .set_effort(&id, Some("high"))
        .await
        .expect("set effort to high");
    wait_for(
        || async { row().await.1.as_deref() == Some("high") },
        "the row sets effort to high",
        WAIT,
    )
    .await;
    client
        .prompts
        .set_effort(&id, None)
        .await
        .expect("clear effort back to default");
    wait_for(
        || async { row().await.1.is_none() },
        "the row clears effort back to default",
        WAIT,
    )
    .await;
}
