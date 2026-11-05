use super::*;
use crate::entry::{Body, Compaction, Notice, State};
use crate::event::{Change, Event};
use chrono::{DateTime, Utc};
use futures::future::{BoxFuture, pending};
use ride_ai::{ApiType, ContentBlock, ModelConfig, Protocol, ProviderConfig, Thinking, ToolCall};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// What a store was handed, in order.
#[derive(Debug, Clone, PartialEq)]
enum Kept {
    Appended(Body, Option<Uuid>),
    Rewritten(Uuid, State),
    Reset(Vec<Uuid>),
}

#[derive(Clone, Default)]
struct Memory {
    kept: Arc<Mutex<Vec<Kept>>>,
    /// The moments the thoughts it kept ended, in the order they were kept.
    thinking_ends: Arc<Mutex<Vec<Option<DateTime<Utc>>>>>,
    /// Refuses every reset.
    refuses_resets: bool,
}

impl Memory {
    fn kept(&self) -> Vec<Kept> {
        self.kept.lock().unwrap().clone()
    }

    fn thinking_ends(&self) -> Vec<Option<DateTime<Utc>>> {
        self.thinking_ends.lock().unwrap().clone()
    }
}

impl Store<()> for Memory {
    fn record<'a>(&'a mut self, change: Change<'a, ()>) -> BoxFuture<'a, Result<(), String>> {
        let ended = match &change {
            Change::Appended { entry, .. } | Change::Rewritten(entry) => entry.thinking_ended_at,
            Change::Reset(_) => None,
        };
        self.thinking_ends.lock().unwrap().push(ended);
        let kept = match change {
            Change::Appended { entry, after } => Kept::Appended(entry.body.clone(), after),
            Change::Rewritten(entry) => Kept::Rewritten(entry.id, entry.state),
            Change::Reset(_) if self.refuses_resets => {
                return Box::pin(async { Err("refused".to_string()) });
            }
            Change::Reset(entries) => Kept::Reset(entries.iter().map(|entry| entry.id).collect()),
        };
        self.kept.lock().unwrap().push(kept);
        Box::pin(async { Ok(()) })
    }
}

type Configured = Result<Arc<AgentConfig<()>>, String>;

/// A run that cannot be configured.
async fn unconfigured() -> Configured {
    Err("no model".to_string())
}

/// A run that never gets its config, so it stays in flight.
fn stuck() -> impl Future<Output = Configured> + Send + 'static {
    pending()
}

fn prompt(text: &str) -> Ask<()> {
    Ask::Prompt(vec![ContentBlock::Text { text: text.into() }], None)
}

/// A config that gets a run as far as taking the asks in: the answer it then
/// asks the unreachable endpoint for fails, but the take-ins are out by then.
fn answering() -> Arc<AgentConfig<()>> {
    Arc::new(AgentConfig {
        protocol: Protocol::new(&ProviderConfig {
            api_type: ApiType::default(),
            base_url: "http://127.0.0.1:9".into(),
            api_key: "stub".into(),
            auth_style: ride_ai::AuthStyle::XApiKey,
        }),
        session: "00000000-0000-0000-0000-000000000001".into(),
        model: ModelConfig {
            id: "stub".into(),
            max_output_tokens: 1,
            effort: None,
        },
        system_prompt: None,
        tools: vec![],
        compaction: CompactionConfig {
            instructions: "shorten".into(),
            context_window: None,
        },
        render: crate::entry::render,
        resolve_image: None,
        place_image: None,
    })
}

async fn until(heard: &mut broadcast::Receiver<Event<()>>, status: Status) {
    loop {
        if let Event::Status(now) = heard.recv().await.unwrap()
            && now == status
        {
            return;
        }
    }
}

async fn queued(agent: &Agent<()>) -> usize {
    agent.inspect(|agent| agent.queue.len()).await.unwrap()
}

async fn bodies(agent: &Agent<()>) -> Vec<Body> {
    let history = agent.inspect(|agent| agent.history.to_vec()).await.unwrap();
    history.into_iter().map(|entry| entry.body).collect()
}

#[tokio::test]
async fn a_run_that_fails_notes_why_and_leaves_the_queue() {
    let store = Memory::default();
    let (events, mut heard) = broadcast::channel(64);
    let agent = Agent::spawn(vec![], unconfigured, store.clone(), events)
        .await
        .unwrap();
    agent.send(prompt("hi")).await.unwrap();
    until(&mut heard, Status::Failed("no model".into())).await;

    let failed = Body::Notice(Notice::Failed {
        message: "no model".into(),
    });
    assert_eq!(queued(&agent).await, 1);
    assert_eq!(bodies(&agent).await, std::slice::from_ref(&failed));
    assert_eq!(store.kept(), [Kept::Appended(failed, None)]);

    agent.send(prompt("again")).await.unwrap();
    until(&mut heard, Status::Idle).await;
    until(&mut heard, Status::Failed("no model".into())).await;
    assert_eq!(queued(&agent).await, 2);
}

#[tokio::test]
async fn an_interrupt_settles_the_run_and_leaves_the_queue() {
    let agent = Agent::spawn(vec![], stuck, (), ()).await.unwrap();
    agent.send(prompt("hi")).await.unwrap();
    assert!(agent.status().is_busy());
    assert!(agent.interrupt().await);

    assert_eq!(agent.status(), Status::Interrupted);
    assert_eq!(queued(&agent).await, 1);
    assert_eq!(bodies(&agent).await, [Body::Notice(Notice::Interrupted)]);
    assert!(!agent.interrupt().await);
}

#[tokio::test]
async fn a_taken_in_ask_is_told_by_the_id_its_send_gave_it() {
    let (events, mut heard) = broadcast::channel(64);
    let config = answering();
    let agent = Agent::spawn(
        vec![],
        move || std::future::ready(Ok(config.clone())),
        (),
        events,
    )
    .await
    .unwrap();
    let sent = agent.send(prompt("hi")).await.unwrap();

    // The take-in the run makes names the id its send gave.
    loop {
        match heard.recv().await.unwrap() {
            Event::TookIn(id) => {
                assert_eq!(id, sent);
                break;
            }
            _ => {}
        }
    }
    // Every ask is told under an id of its own.
    let other = agent.send(prompt("again")).await.unwrap();
    assert_ne!(other, sent);
}

#[tokio::test]
async fn a_taken_in_ask_is_told_by_the_id_its_sender_named() {
    let (events, mut heard) = broadcast::channel(64);
    let config = answering();
    let agent = Agent::spawn(
        vec![],
        move || std::future::ready(Ok(config.clone())),
        (),
        events,
    )
    .await
    .unwrap();
    // The sender keeps the message elsewhere under an id of its own: the
    // take-in names that one, so the two tell of one message.
    let named = uuid::Uuid::now_v7();
    let sent = agent.send_as(prompt("hi"), named).await.unwrap();
    assert_eq!(sent, named);

    loop {
        match heard.recv().await.unwrap() {
            Event::TookIn(id) => {
                assert_eq!(id, named);
                break;
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn the_newest_of_the_inbox_is_taken_back_first() {
    let (events, mut heard) = broadcast::channel(64);
    let agent = Agent::spawn(vec![], stuck, (), events).await.unwrap();
    agent.send(prompt("first")).await.unwrap();
    agent.send(prompt("second")).await.unwrap();

    assert_eq!(agent.withdraw().await.unwrap(), Some(prompt("second")));
    assert_eq!(queued(&agent).await, 1);
    assert_eq!(agent.withdraw().await.unwrap(), Some(prompt("first")));
    assert_eq!(agent.withdraw().await.unwrap(), None);
    let mut withdrew = 0;
    while let Ok(event) = heard.try_recv() {
        withdrew += usize::from(matches!(event, Event::Withdrew(_)));
    }
    assert_eq!(withdrew, 2);
}

#[tokio::test]
async fn a_reset_waits_for_no_run_and_leaves_nothing_queued() {
    let store = Memory::default();
    let agent = Agent::spawn(vec![], stuck, store.clone(), ())
        .await
        .unwrap();
    agent.send(prompt("hi")).await.unwrap();
    assert!(matches!(agent.reset(vec![]).await, Err(AgentError::Busy)));

    agent.interrupt().await;
    let seed = vec![Entry::new(Body::Notice(Notice::Interrupted), None)];
    let head = seed[0].id;
    agent.reset(seed).await.unwrap();
    assert_eq!(agent.status(), Status::Idle);
    assert_eq!(queued(&agent).await, 0);
    assert_eq!(
        agent.inspect(|agent| agent.head()).await.unwrap(),
        Some(head)
    );
    assert_eq!(store.kept().last(), Some(&Kept::Reset(vec![head])));
}

#[tokio::test]
async fn the_context_is_the_last_answer_counted_and_none_past_a_compaction() {
    let usage = Usage {
        input_tokens: Some(10),
        output_tokens: Some(5),
        cache_read_tokens: None,
        cache_write_tokens: Some(0),
    };
    let text = |text: &str| vec![ContentBlock::Text { text: text.into() }];
    let mut answer = Entry::new(
        Body::Provider(Prompt::new(Role::Assistant, text("hi"))),
        None,
    );
    answer.usage = Some(usage);
    let after = Entry::new(Body::Provider(Prompt::new(Role::User, text("more"))), None);
    let (events, mut heard) = broadcast::channel(64);
    let agent = Agent::spawn(vec![answer.clone(), after], stuck, (), events)
        .await
        .unwrap();
    assert_eq!(agent.context(), Some(usage));

    let mut summary = Entry::new(Body::Compaction(Compaction { content: text("s") }), None);
    summary.usage = Some(usage);
    agent.reset(vec![answer, summary]).await.unwrap();
    assert_eq!(agent.context(), None);
    let mut told = Vec::new();
    while let Ok(event) = heard.try_recv() {
        if let Event::Context(context) = event {
            told.push(context);
        }
    }
    assert_eq!(told, [None]);
}

#[tokio::test]
async fn a_change_the_store_refuses_is_left_unmade() {
    let store = Memory {
        refuses_resets: true,
        ..Memory::default()
    };
    let agent = Agent::spawn(vec![], stuck, store, ()).await.unwrap();
    let seed = vec![Entry::new(Body::Notice(Notice::Interrupted), None)];
    assert!(matches!(
        agent.reset(seed).await,
        Err(AgentError::Unrecorded(_))
    ));
    assert!(bodies(&agent).await.is_empty());
}

#[tokio::test]
async fn a_history_that_owes_tool_results_is_answered_first() {
    let call = ContentBlock::ToolCall(ToolCall {
        id: "c1".into(),
        name: "bash".into(),
        input: json!({}),
    });
    let answer = Entry::new(
        Body::Provider(Prompt::new(Role::Assistant, vec![call])),
        None,
    );
    let after = Some(answer.id);
    let store = Memory::default();
    let agent = Agent::spawn(vec![answer], stuck, store.clone(), ())
        .await
        .unwrap();

    let kept = store.kept();
    assert!(matches!(
        &kept[..],
        [Kept::Appended(Body::Provider(results), kept_after)]
            if results.role == Role::ToolResult && *kept_after == after
    ));
    assert_eq!(bodies(&agent).await.len(), 2);
}

#[tokio::test]
async fn an_answer_left_being_written_ends_cut_as_interrupted_and_is_answered() {
    let call = ContentBlock::ToolCall(ToolCall {
        id: "c1".into(),
        name: "bash".into(),
        input: json!({}),
    });
    let mut answer = Entry::new(
        Body::Provider(Prompt::new(Role::Assistant, vec![call])),
        None,
    );
    answer.state = State::Writing;
    let id = answer.id;
    let store = Memory::default();
    let agent = Agent::spawn(vec![answer], stuck, store.clone(), ())
        .await
        .unwrap();

    let kept = store.kept();
    assert_eq!(kept[0], Kept::Rewritten(id, State::Cut));
    assert_eq!(
        kept[1],
        Kept::Appended(Body::Notice(Notice::Interrupted), Some(id))
    );
    assert!(matches!(
        &kept[2..],
        [Kept::Appended(Body::Provider(results), _)] if results.role == Role::ToolResult
    ));
    let states = agent.inspect(|agent| agent.history[0].state).await.unwrap();
    assert_eq!(states, State::Cut);
}

#[tokio::test]
async fn a_thought_the_interruption_left_open_ends_when_the_run_is_cut() {
    let mut answer = Entry::new(
        Body::Provider(Prompt::new(
            Role::Assistant,
            vec![ContentBlock::Thinking(Thinking {
                text: "hmm".into(),
                signature: None,
            })],
        )),
        None,
    );
    answer.state = State::Writing;
    answer.thinking_started_at = Some(Utc::now() - chrono::Duration::seconds(4));
    let id = answer.id;
    let store = Memory::default();
    let agent = Agent::spawn(vec![answer], stuck, store.clone(), ())
        .await
        .unwrap();

    let kept = store.kept();
    assert_eq!(kept[0], Kept::Rewritten(id, State::Cut));
    assert!(
        store.thinking_ends()[0].is_some(),
        "the cut thought keeps when it gave way"
    );
    let history = agent.inspect(|agent| agent.history.to_vec()).await.unwrap();
    assert!(history[0].thinking_ended_at.is_some());
}

#[tokio::test]
async fn a_summary_cut_short_replaces_nothing_and_is_not_read() {
    let text = |text: &str| vec![ContentBlock::Text { text: text.into() }];
    let asked = Entry::new(Body::Provider(Prompt::new(Role::User, text("hi"))), None);
    let mut summary = Entry::new(Body::Compaction(Compaction { content: text("s") }), None);
    summary.state = State::Writing;
    let agent = Agent::spawn(vec![asked.clone(), summary], stuck, (), ())
        .await
        .unwrap();

    let history = agent.inspect(|agent| agent.history.to_vec()).await.unwrap();
    assert_eq!(history.len(), 3, "the prompt, the summary cut, the notice");
    assert_eq!(history[0], asked);
    let read: Vec<_> = history.iter().filter_map(crate::entry::render).collect();
    assert_eq!(read, [Prompt::new(Role::User, text("hi"))]);
}

#[tokio::test]
async fn a_closed_agent_takes_nothing_more() {
    let agent = Agent::spawn(vec![], stuck, (), ()).await.unwrap();
    agent.send(prompt("hi")).await.unwrap();
    agent.close().await;
    assert_eq!(agent.status(), Status::Interrupted);
    assert!(matches!(
        agent.send(prompt("late")).await,
        Err(AgentError::Closed)
    ));
    assert!(matches!(agent.reset(vec![]).await, Err(AgentError::Closed)));
}
