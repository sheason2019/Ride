use super::*;
use crate::entry::{Body, Compaction, Notice, State};
use chrono::{DateTime, Utc};
use futures::StreamExt;
use futures::future::{BoxFuture, pending};
use futures::stream::{self, BoxStream};
use ride_kernel::{
    AgentConfig, Change, CompactionConfig, ContentBlock, Event, Kernel, ModelConfig, Module,
    Prompt, PromptDelta, ProviderModule, Role, Thinking, ToolCall, ToolSpec,
};
use serde_json::json;
use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// What a store was handed, in order.
#[derive(Debug, Clone, PartialEq)]
enum Kept {
    Appended(Body, Option<Uuid>),
    Rewritten(Uuid, State),
}

#[derive(Clone, Default)]
struct Memory {
    boot: Vec<Entry<()>>,
    kept: Arc<Mutex<Vec<Kept>>>,
    /// The moments the thoughts it kept ended, in the order they were kept.
    thinking_ends: Arc<Mutex<Vec<Option<DateTime<Utc>>>>>,
}

impl Memory {
    fn with_boot(seed: Vec<Entry<()>>) -> Self {
        Self {
            boot: seed,
            ..Self::default()
        }
    }

    fn kept(&self) -> Vec<Kept> {
        self.kept.lock().unwrap().clone()
    }

    fn thinking_ends(&self) -> Vec<Option<DateTime<Utc>>> {
        self.thinking_ends.lock().unwrap().clone()
    }
}

impl Module<()> for Memory {
    fn on_boot<'a>(
        &'a mut self,
        seed: &'a mut Vec<Entry<()>>,
    ) -> BoxFuture<'a, Result<(), String>> {
        if !self.boot.is_empty() {
            *seed = std::mem::take(&mut self.boot);
        }
        Box::pin(async { Ok(()) })
    }

    fn on_change<'a>(&'a mut self, change: Change<'a, ()>) -> BoxFuture<'a, Result<(), String>> {
        let ended = match &change {
            Change::Appended { entry, .. } | Change::Rewritten(entry) => entry.thinking_ended_at,
        };
        self.thinking_ends.lock().unwrap().push(ended);
        let kept = match change {
            Change::Appended { entry, after } => Kept::Appended(entry.body.clone(), after),
            Change::Rewritten(entry) => Kept::Rewritten(entry.id, entry.state),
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

struct RefusingProvider;

impl ProviderModule for RefusingProvider {
    fn stream(
        &self,
        _: &ModelConfig,
        _: &str,
        _: Vec<Prompt>,
        _: Vec<ToolSpec>,
    ) -> BoxStream<'static, Result<PromptDelta, Box<dyn std::error::Error + Send + Sync>>> {
        stream::once(async { Err("unreachable".into()) }).boxed()
    }
}

/// A config that gets a run as far as taking the asks in: the answer it then
/// asks the refusing provider for fails, but the take-ins are out by then.
fn answering() -> Arc<AgentConfig<()>> {
    Arc::new(AgentConfig {
        provider: Arc::new(RefusingProvider),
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
        render: ride_kernel::render,
        resolve_image: None,
        place_image: None,
        runtime_guard: None,
    })
}

async fn until(heard: &mut broadcast::Receiver<Event>, status: Status) {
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
    let agent = Kernel::new()
        .with_config(unconfigured)
        .with_module(store.clone())
        .with_module(events)
        .with_engine(Engine)
        .start()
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
    let agent = Kernel::new()
        .with_config(stuck)
        .with_engine(Engine)
        .start()
        .await
        .unwrap();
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
    let agent = Kernel::new()
        .with_config(move || std::future::ready(Ok(config.clone())))
        .with_module(events)
        .with_engine(Engine)
        .start()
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
    let agent = Kernel::new()
        .with_config(move || std::future::ready(Ok(config.clone())))
        .with_module(events)
        .with_engine(Engine)
        .start()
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
    let store = Memory::with_boot(vec![answer]);
    let agent = Kernel::new()
        .with_config(stuck)
        .with_module(store.clone())
        .with_engine(Engine)
        .start()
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
    let store = Memory::with_boot(vec![answer]);
    let agent = Kernel::new()
        .with_config(stuck)
        .with_module(store.clone())
        .with_engine(Engine)
        .start()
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
    let store = Memory::with_boot(vec![answer]);
    let agent = Kernel::new()
        .with_config(stuck)
        .with_module(store.clone())
        .with_engine(Engine)
        .start()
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
    let agent = Kernel::new()
        .with_config(stuck)
        .with_module(Memory::with_boot(vec![asked.clone(), summary]))
        .with_engine(Engine)
        .start()
        .await
        .unwrap();

    let history = agent.inspect(|agent| agent.history.to_vec()).await.unwrap();
    assert_eq!(history.len(), 3, "the prompt, the summary cut, the notice");
    assert_eq!(history[0], asked);
    let read: Vec<_> = history.iter().filter_map(ride_kernel::render).collect();
    assert_eq!(read, [Prompt::new(Role::User, text("hi"))]);
}

#[tokio::test]
async fn a_closed_agent_takes_nothing_more() {
    let agent = Kernel::new()
        .with_config(stuck)
        .with_engine(Engine)
        .start()
        .await
        .unwrap();
    agent.send(prompt("hi")).await.unwrap();
    agent.close().await;
    assert_eq!(agent.status(), Status::Interrupted);
    assert!(matches!(
        agent.send(prompt("late")).await,
        Err(AgentError::Closed)
    ));
}

struct ScriptedProvider {
    replies: Mutex<VecDeque<String>>,
}

impl ProviderModule for ScriptedProvider {
    fn stream(
        &self,
        _: &ModelConfig,
        _: &str,
        _: Vec<Prompt>,
        _: Vec<ToolSpec>,
    ) -> BoxStream<'static, Result<PromptDelta, Box<dyn std::error::Error + Send + Sync>>> {
        let text = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| "done".into());
        stream::iter([
            Ok(PromptDelta::Text(text)),
            Ok(PromptDelta::Usage(ride_kernel::Usage {
                input_tokens: Some(10),
                output_tokens: Some(5),
                ..Default::default()
            })),
        ])
        .boxed()
    }
}

#[tokio::test]
async fn a_kernel_folds_history_across_passes_through_its_provider_module() {
    let text = |s: &str| vec![ContentBlock::Text { text: s.into() }];
    let seed = vec![
        Entry::new(
            Body::Provider(Prompt::new(Role::User, text(&"a".repeat(3_000)))),
            None,
        ),
        Entry::new(
            Body::Provider(Prompt::new(Role::Assistant, text(&"b".repeat(3_000)))),
            None,
        ),
    ];
    let provider = Arc::new(ScriptedProvider {
        replies: Mutex::new(VecDeque::from([
            "first pass checkpoint".to_string(),
            "final folded summary".to_string(),
        ])),
    });
    let config = Arc::new(AgentConfig {
        provider,
        session: "s".into(),
        model: ModelConfig {
            id: "stub".into(),
            max_output_tokens: 200,
            effort: None,
        },
        system_prompt: None,
        tools: vec![],
        compaction: CompactionConfig {
            instructions: "fold".into(),
            context_window: Some(2_000),
        },
        render: ride_kernel::render,
        resolve_image: None,
        place_image: None,
        runtime_guard: None,
    });
    let (events, mut heard) = broadcast::channel(64);
    let store = Memory::with_boot(seed);
    let agent = Kernel::new()
        .with_config(move || std::future::ready(Ok(config.clone())))
        .with_module(store.clone())
        .with_module(events)
        .with_engine(Engine)
        .start()
        .await
        .unwrap();

    agent.send(Ask::Compaction).await.unwrap();
    until(&mut heard, Status::Compacting).await;
    until(&mut heard, Status::Idle).await;

    assert_eq!(
        bodies(&agent).await,
        [Body::Compaction(Compaction {
            content: text("final folded summary"),
        })]
    );
}

#[tokio::test]
async fn an_orchestrator_runs_agent_loop_as_a_declarative_bus_module() {
    use crate::AgentLoopModule;
    use ride_kernel::{Bundle, Bus, BusModule, Capability, Frame, ModuleManifest, Orchestrator};

    struct DeclarativeAiAndStore {
        changes: Arc<Mutex<usize>>,
        events: broadcast::Sender<Event>,
    }

    impl BusModule for DeclarativeAiAndStore {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new("ai-and-store")
                .with_capability(Capability::provider("ai.stream"))
                .with_subscriptions(["agent.boot", "agent.change", "agent.event"])
        }

        fn open(
            &self,
            _bus: &Bus,
            _target: &str,
            _input: Frame,
        ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, String>>, String>> {
            Box::pin(async {
                let frame = Frame::json("delta", &PromptDelta::Text("orchestrated reply".into()))?;
                Ok(stream::once(async move { Ok(frame) }).boxed())
            })
        }

        fn on_event(
            &self,
            _bus: &Bus,
            topic: &str,
            event: Frame,
        ) -> BoxFuture<'_, Result<Frame, String>> {
            if topic == "agent.change" {
                *self.changes.lock().unwrap() += 1;
            } else if topic == "agent.event"
                && let Ok(ev) = event.decode::<Event>()
            {
                let _ = self.events.send(ev);
            }
            Box::pin(async move { Ok(event) })
        }
    }

    let changes = Arc::new(Mutex::new(0usize));
    let (events, mut heard) = broadcast::channel(64);
    let orchestrator = Orchestrator::new();
    let bus = orchestrator.bus();

    let config = Arc::new(AgentConfig {
        provider: bus.provider("ai.stream"),
        session: "s".into(),
        model: ModelConfig {
            id: "wit".into(),
            max_output_tokens: 64,
            effort: None,
        },
        system_prompt: None,
        tools: vec![],
        compaction: CompactionConfig {
            instructions: "fold".into(),
            context_window: None,
        },
        render: ride_kernel::render,
        resolve_image: None,
        place_image: None,
        runtime_guard: None,
    });
    let loop_module = Arc::new(AgentLoopModule::new(move || {
        std::future::ready(Ok(config.clone()))
    }));
    let mut bundle = Bundle::new("full-bundle", "0.1.0").with_module(DeclarativeAiAndStore {
        changes: changes.clone(),
        events,
    });
    bundle.add_shared(loop_module.clone());
    orchestrator.mount_bundle(bundle);

    // Drive the Agent Loop entirely through the kernel bus!
    let send_frame = Frame::json("", &prompt("hello bus")).unwrap();
    bus.call("agent.send", send_frame).await.unwrap();

    until(&mut heard, Status::Answering).await;
    until(&mut heard, Status::Idle).await;

    let agent = loop_module.handle().expect("agent booted");
    let text = |s: &str| vec![ContentBlock::Text { text: s.into() }];
    assert_eq!(
        bodies(&agent).await,
        [
            Body::Provider(Prompt::new(Role::User, text("hello bus"))),
            Body::Provider(Prompt::new(Role::Assistant, text("orchestrated reply"))),
        ]
    );
    assert!(*changes.lock().unwrap() >= 2);
}
