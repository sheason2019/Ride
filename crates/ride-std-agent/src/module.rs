//! The module's half of the run's contracts, over the wire. The [`Module`]
//! trait is what the task loop knows; what it is told goes to the workspace
//! as frames — the history change answered, the event delivered — and what
//! the loop asks for (the turn's configuration, the images a request
//! carries) comes back the same way.

use ride_std_core::engine::{AgentConfig, Change, ConfigModule, Event, Module, SenderInfo};
use ride_std_core::types::Prompt;

/// The task loop's ear to the workspace: every contract of
/// [`Module<SenderInfo>`](ride_std_core::engine::Module) is a frame on the
/// wire. One per conversation — the frames carry the agent id.
///
/// Events go through one queue per conversation, drained by one task started
/// with this module. `Module::on_event` is synchronous and must not block the
/// loop, so it cannot await a frame's delivery — and a task per event would be
/// no better than the queue: the pump polls tasks by whichever is ready, so
/// two events of one run would race across stores. A delta could then land
/// after the `Status(Idle)` that ends the run, or beside its neighbour out of
/// order, and the conversation would read a word it never said. One consumer,
/// one order: the queue's.
pub(crate) struct WireModule {
    agent_id: String,
    /// This conversation's events, in the order the run made them.
    events: EventQueue,
}

/// One queued item: the event to deliver — `None` for a barrier, which
/// delivers nothing — and the receipt that fires once it has been handled.
type Queued = (Option<Event>, futures::channel::oneshot::Sender<()>);

/// The one queue a conversation's events go through, drained in order.
type EventQueue = tokio::sync::mpsc::UnboundedSender<Queued>;

impl WireModule {
    pub(crate) fn new(agent_id: String) -> Self {
        let (events, mut queued): (EventQueue, tokio::sync::mpsc::UnboundedReceiver<Queued>) =
            tokio::sync::mpsc::unbounded_channel();
        let delivering_to = agent_id.clone();
        crate::rt::spawn(async move {
            while let Some((event, landed)) = queued.recv().await {
                if let Some(event) = event {
                    crate::wire::event(&delivering_to, &event).await;
                }
                // The receipt is what makes a barrier possible: a caller that
                // needs everything older delivered waits on the last one it
                // queued.
                let _ = landed.send(());
            }
        });
        Self { agent_id, events }
    }

    /// Queue one event and take the receipt that fires when it has landed.
    fn queue(&self, event: &Event) -> Option<futures::channel::oneshot::Receiver<()>> {
        self.push(Some(event.clone()))
    }

    /// Queue a barrier: it delivers nothing, and its receipt fires once every
    /// event queued before it has been delivered.
    fn barrier(&self) -> Option<futures::channel::oneshot::Receiver<()>> {
        self.push(None)
    }

    fn push(&self, event: Option<Event>) -> Option<futures::channel::oneshot::Receiver<()>> {
        let (landed, receipt) = futures::channel::oneshot::channel();
        self.events.send((event, landed)).ok().map(|()| receipt)
    }
}

impl Module<SenderInfo> for WireModule {
    fn on_change<'a>(
        &'a mut self,
        change: Change<'a, SenderInfo>,
    ) -> futures::future::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            // The write must not overtake what the run said before it: the
            // events queued so far are delivered first, so whoever reads the
            // history sees the order the stream did.
            if let Some(barrier) = self.barrier() {
                let _ = barrier.await;
            }
            crate::wire::history(&self.agent_id, change).await
        })
    }

    fn on_event(&mut self, event: &Event) {
        // Handed to the queue, never spawned: one consumer keeps a run's
        // events in the order it made them.
        let _ = self.queue(event);
    }
}

/// The turn's configuration, as the loop reads it: the data the workspace
/// resolved, plus the wire stand-ins for the callbacks that do not cross —
/// the images a request carries go back as frames, and a summary is rendered
/// the way the workspace spells it.
pub(crate) async fn configured(
    data: &AgentConfigData,
) -> Result<std::sync::Arc<ride_std_core::engine::AgentConfig<SenderInfo>>, String> {
    use ride_std_core::engine::{CompactionConfig, PlaceImage, ProviderModule, ResolveImage};

    let provider: std::sync::Arc<dyn ProviderModule> =
        std::sync::Arc::new(crate::ai::AiProvider::new(data.provider.clone()));
    let resolve: ResolveImage = {
        let agent_id = data.session.clone();
        std::sync::Arc::new(move |url: String| {
            let agent_id = agent_id.clone();
            Box::pin(async move { crate::wire::resolve_image(&agent_id, &url).await })
        })
    };
    let place: Option<PlaceImage> = data.places_images.then(|| {
        let agent_id = data.session.clone();
        let placer: PlaceImage = std::sync::Arc::new(move |url: String| {
            let agent_id = agent_id.clone();
            Box::pin(async move { crate::wire::place_image(&agent_id, &url).await })
        });
        placer
    });
    Ok(std::sync::Arc::new(AgentConfig {
        provider,
        model: data.model.clone(),
        session: data.session.clone(),
        system_prompt: data.system_prompt.clone(),
        tool_specs: data.tool_specs.clone(),
        compaction: CompactionConfig {
            instructions: data.compaction.instructions.clone(),
            context_window: data.compaction.context_window,
        },
        render: render_the_workspace_way,
        resolve_image: Some(resolve),
        place_image: place,
        runtime_guard: None,
    }))
}

/// What the model reads of an entry, the workspace's spelling: a prompt
/// after its sender's line.
fn render_the_workspace_way(entry: &ride_std_core::engine::Entry<SenderInfo>) -> Option<Prompt> {
    ride_std_core::engine::render_with_sender(entry)
}

/// What a run is configured from, spelled the way the workspace answers the
/// config frame: this is the shim the configure step's future hangs from.
pub(crate) fn config_module(agent_id: String) -> impl ConfigModule<SenderInfo> {
    struct WireConfig(String);
    impl ConfigModule<SenderInfo> for WireConfig {
        fn configure(
            &self,
        ) -> futures::future::BoxFuture<
            'static,
            Result<std::sync::Arc<AgentConfig<SenderInfo>>, String>,
        > {
            let agent_id = self.0.clone();
            Box::pin(async move {
                let data = crate::wire::config(&agent_id).await?;
                configured(&data).await
            })
        }
    }
    WireConfig(agent_id)
}

use ride_std_core::channel::AgentConfigData;
