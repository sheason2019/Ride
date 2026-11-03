//! Whether a rewind hands its message back for editing instead of running a
//! new turn on its own.
//!
//! The flow: one message answered, a rewind to it while its stream stays
//! open — the way a screen does it — and then a wait long enough that every
//! pass that keeps an inbox moving (two seconds a pass) would have re-sent
//! the message had the rewind left it waiting. What the test watches is the
//! provider: asked once for the first answer, and never again.

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_stream::stream;
use axum::Router;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures::{Stream, StreamExt};
use ride_ai::{ApiType, ContentBlock, ProviderConfig, Role};
use ride_daemon::{Daemon, DaemonClient, DaemonConfig, RidePaths};
use ride_runtime::config::{Model, Provider, RideConfig};
use serde_json::json;

/// How long each wait in the test may take before it is called stuck.
const WAIT: Duration = Duration::from_secs(30);

/// How long the rewind's aftermath is watched: every timer pass that could
/// have re-sent the message has come and gone.
const QUIET: Duration = Duration::from_secs(6);

#[derive(Clone)]
struct Stub {
    replies: Arc<AtomicUsize>,
}

async fn completions(
    State(stub): State<Stub>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let _ = stub.replies.fetch_add(1, Ordering::SeqCst);
    let events = stream! {
        yield Ok(Event::default().data(text("done")));
        yield Ok(Event::default().data(finish("stop")));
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

/// The provider that holds its first reply open until the test releases it:
/// a run reading it stays busy as long as the test wants.
async fn holding_completions(
    State((stub, mut released)): State<(Stub, tokio::sync::watch::Receiver<bool>)>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let first = stub.replies.fetch_add(1, Ordering::SeqCst) == 0;
    let events = stream! {
        if first {
            yield Ok(Event::default().data(text("half")));
            while !*released.borrow_and_update() {
                let _ = released.changed().await;
            }
        }
        yield Ok(Event::default().data(text("done")));
        yield Ok(Event::default().data(finish("stop")));
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}

#[tokio::test]
async fn a_rewind_leaves_no_turn_to_run_on_its_own() {
    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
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
        models: [("stub-model".into(), Model::default())].into(),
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

    let main = client
        .agents
        .create("main", None, None)
        .await
        .expect("the agent is created");
    let main_id = main.record.id.clone();
    client
        .prompts
        .attach_new(&main_id)
        .await
        .expect("the agent is read");
    // The stream stays open, the way a screen watching the agent keeps it.
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    client
        .prompts
        .chat(
            &main_id,
            &[ContentBlock::Text {
                text: "hello".into(),
            }],
        )
        .await
        .expect("the message is appended");
    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reached the stub",
        WAIT,
    )
    .await;
    // The answer is settled: the records hold the question and its reply.
    wait_for(
        || async {
            client
                .prompts
                .history(&main_id, None, 100)
                .await
                .map(|page| page.records.len())
                .unwrap_or(0)
                >= 2
        },
        "the answer settled",
        WAIT,
    )
    .await;

    // The rewind to the question, as the picker sends it.
    let page = client
        .prompts
        .history(&main_id, None, 100)
        .await
        .expect("the history reads");
    let asked = page
        .records
        .iter()
        .find(|row| {
            matches!(
                &row.prompt,
                ride_runtime::Prompt::Provider(prompt) if prompt.role == Role::User
            )
        })
        .expect("the question is a record")
        .id;
    client
        .prompts
        .rewind_to(&main_id, asked)
        .await
        .expect("the rewind is asked for");
    // The rewind is the document's: it has landed when the records the copy
    // holds no longer carry the message it cut at.
    wait_for(
        || {
            let client = client.clone();
            let main_id = main_id.clone();
            async move {
                let page = client
                    .prompts
                    .history(&main_id, None, 200)
                    .await
                    .map(|page| page.records)
                    .unwrap_or_default();
                !page.iter().any(|record| record.id == asked)
            }
        },
        "the rewind lands",
        WAIT,
    )
    .await;

    // Long enough for every timer pass that could have re-sent the message.
    tokio::time::sleep(QUIET).await;

    assert_eq!(
        stub.replies.load(Ordering::SeqCst),
        1,
        "the provider is asked once; a rewind does not run a turn of its own"
    );
}

#[tokio::test]
async fn a_rewind_to_an_older_message_leaves_no_turn_either() {
    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
        .route("/chat/completions", post(completions))
        .with_state(stub.clone());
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
        models: [("stub-model".into(), Model::default())].into(),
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

    let main = client
        .agents
        .create("main", None, None)
        .await
        .expect("the agent is created");
    let main_id = main.record.id.clone();
    client
        .prompts
        .attach_new(&main_id)
        .await
        .expect("the agent is read");
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    for (n, word) in ["one", "two", "three"].iter().enumerate() {
        client
            .prompts
            .chat(
                &main_id,
                &[ContentBlock::Text {
                    text: (*word).into(),
                }],
            )
            .await
            .expect("the message is appended");
        // The message itself lands as a record: it was taken in, its turn
        // ran, and the next one is free to go.
        let want = n + 1;
        wait_for(
            || async {
                client
                    .prompts
                    .history(&main_id, None, 100)
                    .await
                    .map(|page| {
                        page.records
                            .iter()
                            .filter(|row| {
                                matches!(
                                    &row.prompt,
                                    ride_runtime::Prompt::Provider(prompt)
                                        if prompt.role == Role::User
                                )
                            })
                            .count()
                    })
                    .unwrap_or(0)
                    >= want
            },
            "a message is taken in",
            WAIT,
        )
        .await;
    }
    // Every turn ran: the stub answered each of the three.
    let deadline = Instant::now() + WAIT;
    while stub.replies.load(Ordering::SeqCst) < 3 {
        assert!(Instant::now() < deadline, "never every reply is served");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let answered = stub.replies.load(Ordering::SeqCst);
    assert_eq!(answered, 3);

    // The rewind to the first message: two turns come out, their messages
    // back to the editor together.
    let page = client
        .prompts
        .history(&main_id, None, 100)
        .await
        .expect("the history reads");
    let first = page
        .records
        .iter()
        .find(|row| {
            matches!(
                &row.prompt,
                ride_runtime::Prompt::Provider(prompt) if prompt.role == Role::User
            )
        })
        .expect("the first question is a record")
        .id;
    client
        .prompts
        .rewind_to(&main_id, first)
        .await
        .expect("the rewind is asked for");
    // The rewind is the document's: it has landed when the records the copy
    // holds no longer carry the message it cut at.
    wait_for(
        || {
            let client = client.clone();
            let main_id = main_id.clone();
            async move {
                let page = client
                    .prompts
                    .history(&main_id, None, 200)
                    .await
                    .map(|page| page.records)
                    .unwrap_or_default();
                !page.iter().any(|record| record.id == first)
            }
        },
        "the rewind lands",
        WAIT,
    )
    .await;

    tokio::time::sleep(QUIET).await;
    assert_eq!(
        stub.replies.load(Ordering::SeqCst),
        answered,
        "no turn runs on its own for the messages a rewind took out"
    );
}

#[tokio::test]
async fn a_rewind_of_a_run_still_writing_stops_it_and_runs_nothing() {
    use tokio::sync::watch;

    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
    };
    let (release, released) = watch::channel(false);
    let app = Router::new()
        .route("/chat/completions", post(holding_completions))
        .with_state((stub.clone(), released));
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
        models: [("stub-model".into(), Model::default())].into(),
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

    let main = client
        .agents
        .create("main", None, None)
        .await
        .expect("the agent is created");
    let main_id = main.record.id.clone();
    client
        .prompts
        .attach_new(&main_id)
        .await
        .expect("the agent is read");
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    client
        .prompts
        .chat(
            &main_id,
            &[ContentBlock::Text {
                text: "hello".into(),
            }],
        )
        .await
        .expect("the message is appended");
    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reached the stub",
        WAIT,
    )
    .await;
    // The run hangs mid-answer, its half-written row in the document.
    wait_for(
        || async { client.prompts.draft_row(&main_id).is_some() },
        "the answer starts writing",
        WAIT,
    )
    .await;

    // The rewind, while the run is still writing.
    let page = client
        .prompts
        .history(&main_id, None, 100)
        .await
        .expect("the history reads");
    let asked = page
        .records
        .iter()
        .find(|row| {
            matches!(
                &row.prompt,
                ride_runtime::Prompt::Provider(prompt) if prompt.role == Role::User
            )
        })
        .expect("the question is a record")
        .id;
    // A run still writing is no conversation to cut: the rewind is refused
    // while the answer is being written, and says why.
    let refused = client
        .prompts
        .rewind_to(&main_id, asked)
        .await
        .expect_err("a run still writing refuses the rewind");
    assert!(
        refused.to_string().contains("still running"),
        "the refusal names the run: {refused}"
    );

    // The stream the run writes into finds its end: whatever it still had
    // to say goes nowhere, and the run settles.
    let _ = release.send(true);
    wait_for(
        || async {
            client
                .agents
                .get(&main_id)
                .await
                .is_ok_and(|info| !info.status.is_busy())
        },
        "the run settles",
        WAIT,
    )
    .await;

    // Stopped, the conversation is the one to cut.
    client
        .prompts
        .rewind_to(&main_id, asked)
        .await
        .expect("the rewind is asked for once the run has stopped");
    wait_for(
        || {
            let client = client.clone();
            let main_id = main_id.clone();
            async move {
                let page = client
                    .prompts
                    .history(&main_id, None, 200)
                    .await
                    .map(|page| page.records)
                    .unwrap_or_default();
                !page.iter().any(|record| record.id == asked)
            }
        },
        "the rewind lands",
        WAIT,
    )
    .await;

    assert_eq!(
        stub.replies.load(Ordering::SeqCst),
        1,
        "a rewind of a writing run leaves no turn behind"
    );
}

#[tokio::test]
async fn a_rewind_while_a_tool_runs_leaves_no_late_result_behind() {
    let stub = Stub {
        replies: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
        .route("/chat/completions", post(tool_then_talk))
        .with_state(stub.clone());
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
        models: [("stub-model".into(), Model::default())].into(),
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

    let main = client
        .agents
        .create("main", None, None)
        .await
        .expect("the agent is created");
    let main_id = main.record.id.clone();
    client
        .prompts
        .attach_new(&main_id)
        .await
        .expect("the agent is read");
    client.select(&main_id);
    tokio::time::sleep(Duration::from_millis(300)).await;

    client
        .prompts
        .chat(
            &main_id,
            &[ContentBlock::Text {
                text: "run the slow tool".into(),
            }],
        )
        .await
        .expect("the message is appended");
    // The run has called its tool; the tool is sleeping its five seconds.
    wait_for(
        || async { stub.replies.load(Ordering::SeqCst) >= 1 },
        "the run reached the stub",
        WAIT,
    )
    .await;

    let page = client
        .prompts
        .history(&main_id, None, 100)
        .await
        .expect("the history reads");
    let asked = page
        .records
        .iter()
        .find(|row| {
            matches!(
                &row.prompt,
                ride_runtime::Prompt::Provider(prompt) if prompt.role == Role::User
            )
        })
        .expect("the question is a record")
        .id;
    // A tool still running is a run in flight: the rewind is refused, and
    // the caller is told to stop first.
    let refused = client
        .prompts
        .rewind_to(&main_id, asked)
        .await
        .expect_err("a running tool refuses the rewind");
    assert!(
        refused.to_string().contains("still running"),
        "the refusal names the run: {refused}"
    );

    // Stopped, the conversation is the one to cut — and the tool's result,
    // landing after the cut, starts nothing.
    client.prompts.interrupt(&main_id).await.expect("stop");
    wait_for(
        || async {
            client
                .agents
                .get(&main_id)
                .await
                .is_ok_and(|info| !info.status.is_busy())
        },
        "the run settles",
        WAIT,
    )
    .await;
    client
        .prompts
        .rewind_to(&main_id, asked)
        .await
        .expect("the rewind is asked for once the run has stopped");
    wait_for(
        || {
            let client = client.clone();
            let main_id = main_id.clone();
            async move {
                let page = client
                    .prompts
                    .history(&main_id, None, 200)
                    .await
                    .map(|page| page.records)
                    .unwrap_or_default();
                !page.iter().any(|record| record.id == asked)
            }
        },
        "the rewind lands",
        WAIT,
    )
    .await;

    // Long enough for the sleeping tool to finish and whatever its late
    // result could have started to have started.
    tokio::time::sleep(Duration::from_secs(10)).await;

    assert_eq!(
        stub.replies.load(Ordering::SeqCst),
        1,
        "a late tool result does not start a turn of its own"
    );
}

/// The provider that calls one slow tool and then talks about its result:
/// the run hangs on the tool while the test rewinds past it.
async fn tool_then_talk(
    State(stub): State<Stub>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let _ = stub.replies.fetch_add(1, Ordering::SeqCst);
    let call = r#"{"id":"call_1","type":"function","function":{"name":"bash","arguments":"{\"command\":\"sleep 5\",\"dispatch_anchor\":\"default\"}"}}"#;
    let events = stream! {
        yield Ok(Event::default().data(text("")));
        yield Ok(Event::default().data(format!(
            r#"{{"choices":[{{"index":0,"delta":{{"tool_calls":[{call}]}}}}]}}"#
        )));
        yield Ok(Event::default().data(finish("tool_calls")));
        yield Ok(Event::default().data("[DONE]"));
    };
    Sse::new(events)
}
