use crate::chat::ReadRow;
use crate::session::SessionInfo;
use ride_std_types::ClientError;
use ride_std_types::DaemonClient;
use ride_std_types::view::{AgentView, MessageDraft};

use crossterm::event::{Event, EventStream, KeyEvent, KeyEventKind, MouseEvent, MouseEventKind};
use futures::future::{self, BoxFuture, FutureExt};
use futures::stream::{self, FuturesUnordered, Stream, StreamExt};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

// An event is made, matched and dropped: one at a time, never collected. The
// variant size difference costs a memcpy on that one move, not a per-event
// allocation, so boxing the larger variant would buy nothing.
#[allow(
    clippy::large_enum_variant,
    reason = "an event is moved once and dropped, never held in a collection"
)]
pub enum ClientEvent {
    Input(InputEvent),
    Action(ActionResult),
}

pub enum InputEvent {
    Key(KeyEvent),

    Paste(String),

    Mouse(MouseEvent),

    LogicScroll(i32),

    Resize(u16, u16),
}

pub enum ActionResult {
    /// The answer to a prompt posted to `agent_id` (and the newly created
    /// agent when the prompt started a new session).
    Chat {
        agent_id: String,
        created: Option<AgentView>,
        result: Result<(), String>,
    },

    /// The stop was asked for; the live state says when it settled.
    Interrupt {
        session_id: String,
        result: Result<(), ClientError>,
    },

    /// What was taken back from the inbox: none once it was all taken in.
    Withdrew {
        session_id: String,
        result: Result<Option<MessageDraft>, ClientError>,
    },

    /// A slash command on an existing session; ignored after switching away.
    Slashed {
        session_id: String,
        result: Result<(), ClientError>,
    },

    /// The model a session was set to; ignored after switching away.
    ModelSet {
        session_id: String,
        result: Result<(), ClientError>,
    },

    /// Summary string once the daemon has read its config again.
    Reloaded(Result<String, ClientError>),

    /// Deleted agent IDs.
    DeleteAgent(Result<Vec<String>, ClientError>),

    /// The agent the picker's name form asked for, once the daemon answers.
    AgentCreated(Result<AgentView, ClientError>),

    Reconnected(ReconnectOutcome),

    /// What the bundle manager asked the daemon for.
    Bundle(crate::bundle_manager::actions::BundleResult),
}

#[allow(
    clippy::large_enum_variant,
    reason = "one outcome per reconnect attempt: a client is handed over, not stored"
)]
pub enum ReconnectOutcome {
    Connected {
        client: DaemonClient,
        session: Option<SessionInfo>,
    },
    NeedSecret {
        url: String,
    },
    Failed {
        url: String,
        reason: String,
    },
}

#[derive(Clone)]
pub struct BusHandle {
    actions: Arc<Mutex<FuturesUnordered<BoxFuture<'static, ClientEvent>>>>,
}

impl BusHandle {
    pub fn push_action<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ActionResult> + Send + 'static,
    {
        self.actions
            .lock()
            .expect("actions poisoned")
            .push(fut.map(ClientEvent::Action).boxed());
    }

    pub fn push_call<T, F, W>(&self, call: F, wrap: W)
    where
        F: std::future::Future<Output = Result<T, ClientError>> + Send + 'static,
        W: FnOnce(Result<T, ClientError>) -> ActionResult + Send + 'static,
        T: Send + 'static,
    {
        self.push_action(async move { wrap(call.await) });
    }
}

/// How the chat reads a row of a conversation: asked of the client, by the
/// agent's id and the row's place.
pub fn read_rows_of(client: &DaemonClient) -> ReadRow {
    let client = client.clone();
    Arc::new(move |agent_id, index| client.prompt_at(agent_id, index))
}

pub struct ClientBus {
    handle: BusHandle,
    input: Pin<Box<dyn Stream<Item = ClientEvent> + Send>>,
    input_open: bool,
}

impl ClientBus {
    pub fn new() -> Self {
        Self::with_input(Box::pin(input_stream()))
    }

    pub fn with_input(input: Pin<Box<dyn Stream<Item = ClientEvent> + Send>>) -> Self {
        Self {
            handle: BusHandle {
                actions: Arc::new(Mutex::new(FuturesUnordered::new())),
            },
            input,
            input_open: true,
        }
    }

    pub fn handle(&self) -> BusHandle {
        self.handle.clone()
    }
}

impl Default for ClientBus {
    fn default() -> Self {
        Self::new()
    }
}

impl Stream for ClientBus {
    type Item = ClientEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<ClientEvent>> {
        let this = &mut *self;
        // Once the input stream has ended, the bus is ended too: staying
        // pending forever here is what kept the main loop from ever seeing
        // `Wake::Event(None)` and quitting.
        if !this.input_open {
            return Poll::Ready(None);
        }
        match this.input.as_mut().poll_next(cx) {
            Poll::Ready(Some(ev)) => return Poll::Ready(Some(ev)),
            Poll::Ready(None) => {
                this.input_open = false;
                return Poll::Ready(None);
            }
            Poll::Pending => {}
        }
        let mut actions = this.handle.actions.lock().expect("actions poisoned");
        if let Poll::Ready(Some(ev)) = Pin::new(&mut *actions).poll_next(cx) {
            return Poll::Ready(Some(ev));
        }
        Poll::Pending
    }
}

fn input_stream() -> impl Stream<Item = ClientEvent> + Send + 'static {
    // A transient EINTR must not end the keyboard: crossterm's reader can be
    // interrupted by a signal and resume. Only a real I/O error ends it.
    let events = EventStream::new().take_while(|ev| {
        future::ready(
            ev.is_ok()
                || ev
                    .as_ref()
                    .err()
                    .is_some_and(|err| err.kind() == std::io::ErrorKind::Interrupted),
        )
    });

    let mapped = events.filter_map(|ev| async move {
        match ev {
            Ok(Event::Key(key))
                if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
            {
                Some(ClientEvent::Input(InputEvent::Key(key)))
            }
            Ok(Event::Paste(text)) => Some(ClientEvent::Input(InputEvent::Paste(text))),
            Ok(Event::Mouse(mouse)) => Some(ClientEvent::Input(InputEvent::Mouse(mouse))),
            Ok(Event::Resize(w, h)) => Some(ClientEvent::Input(InputEvent::Resize(w, h))),
            // The Interrupted error let through above, and any event this
            // client does not draw: skipped, not the end of the stream.
            _ => None,
        }
    });

    coalescing(Box::pin(mapped.fuse()))
}

/// Scroll wheels arrive in bursts far faster than the frames that answer
/// them, so runs of them fold into one `LogicScroll` — but whatever else
/// lands inside a run (a key, a click) must not be dropped: it is queued and
/// handed over right after the scroll the run produced.
fn coalescing(
    stream: Pin<Box<dyn Stream<Item = ClientEvent> + Send>>,
) -> impl Stream<Item = ClientEvent> + Send + 'static {
    stream::unfold(
        (stream, 0i32, None),
        |(mut stream, mut pending, mut queued)| async move {
            loop {
                if pending == 0 {
                    if let Some(ev) = queued.take() {
                        return Some((ev, (stream, pending, queued)));
                    }
                    match stream.next().await {
                        Some(ClientEvent::Input(InputEvent::Mouse(m))) => match m.kind {
                            MouseEventKind::ScrollUp => pending = 1,
                            MouseEventKind::ScrollDown => pending = -1,
                            _ => {
                                return Some((
                                    ClientEvent::Input(InputEvent::Mouse(m)),
                                    (stream, pending, queued),
                                ));
                            }
                        },
                        Some(ev) => return Some((ev, (stream, pending, queued))),
                        None => return None,
                    }
                } else {
                    match tokio::time::timeout(Duration::from_millis(1), stream.next()).await {
                        Ok(Some(ClientEvent::Input(InputEvent::Mouse(m))))
                            if matches!(m.kind, MouseEventKind::ScrollUp) =>
                        {
                            pending += 1;
                        }
                        Ok(Some(ClientEvent::Input(InputEvent::Mouse(m))))
                            if matches!(m.kind, MouseEventKind::ScrollDown) =>
                        {
                            pending -= 1;
                        }
                        Ok(Some(other_ev)) => {
                            queued = Some(other_ev);
                            let out = ClientEvent::Input(InputEvent::LogicScroll(pending));
                            return Some((out, (stream, 0, queued)));
                        }
                        Ok(None) => {
                            let out = ClientEvent::Input(InputEvent::LogicScroll(pending));
                            return Some((out, (stream, 0, queued)));
                        }
                        Err(_elapsed) => {
                            let out = ClientEvent::Input(InputEvent::LogicScroll(pending));
                            return Some((out, (stream, 0, queued)));
                        }
                    }
                }
            }
        },
    )
}

#[cfg(test)]
impl BusHandle {
    pub(crate) fn for_test() -> Self {
        Self {
            actions: Arc::new(Mutex::new(FuturesUnordered::new())),
        }
    }

    pub(crate) fn pending_actions(&self) -> usize {
        self.actions.lock().expect("actions poisoned").len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_bus() -> ClientBus {
        ClientBus::with_input(Box::pin(futures::stream::pending()))
    }

    #[tokio::test]
    async fn pushed_actions_are_driven_to_completion() {
        let mut bus = test_bus();
        let handle = bus.handle();
        handle.push_call(
            async { Err::<(), _>(ClientError::InvalidRequest("boom".into())) },
            |result| ActionResult::Interrupt {
                session_id: "a1".into(),
                result,
            },
        );
        match tokio::time::timeout(std::time::Duration::from_secs(2), bus.next())
            .await
            .expect("bus stalled")
            .expect("bus ended")
        {
            ClientEvent::Action(ActionResult::Interrupt {
                result: Err(err), ..
            }) => assert_eq!(err.message(), "boom"),
            _ => panic!("unexpected event"),
        }
    }

    /// A key landing inside a scroll run is queued, not dropped: the run
    /// folds into one scroll and the key comes right after, in order.
    #[tokio::test]
    async fn a_key_inside_a_scroll_run_is_not_dropped() {
        let wheel = |kind| {
            ClientEvent::Input(InputEvent::Mouse(crossterm::event::MouseEvent {
                kind,
                column: 0,
                row: 0,
                modifiers: crossterm::event::KeyModifiers::NONE,
            }))
        };
        let key = || {
            ClientEvent::Input(InputEvent::Key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char('a'),
                crossterm::event::KeyModifiers::NONE,
            )))
        };
        let input: Pin<Box<dyn Stream<Item = ClientEvent> + Send>> =
            Box::pin(futures::stream::iter(vec![
                wheel(MouseEventKind::ScrollUp),
                wheel(MouseEventKind::ScrollUp),
                key(),
            ]));
        let mut out = std::pin::pin!(coalescing(input));
        match tokio::time::timeout(std::time::Duration::from_secs(2), out.next())
            .await
            .expect("coalescing stalled")
            .expect("stream ended early")
        {
            ClientEvent::Input(InputEvent::LogicScroll(up)) => assert_eq!(up, 2),
            _ => panic!("expected one folded scroll"),
        }
        match tokio::time::timeout(std::time::Duration::from_secs(2), out.next())
            .await
            .expect("coalescing stalled")
            .expect("stream ended early")
        {
            ClientEvent::Input(InputEvent::Key(k)) => {
                assert_eq!(k.code, crossterm::event::KeyCode::Char('a'))
            }
            _ => panic!("expected the queued key after the scroll"),
        }
    }

    /// `crossterm::event::EventStream` remembers only the waker of the first
    /// `Pending` poll and hands it to its reader thread; polls that come in
    /// before the next event lands are ignored. So polling the bus without
    /// waiting — `now_or_never`, a peek, a burst drain — would freeze a no-op
    /// waker there and strand the next event. Awaited one event at a time,
    /// every event must still land.
    #[tokio::test]
    async fn events_land_one_awaited_poll_at_a_time() {
        struct OncePerPending {
            delay: Pin<Box<tokio::time::Sleep>>,
            captured: Option<std::task::Waker>,
            next: i32,
        }

        impl Stream for OncePerPending {
            type Item = ClientEvent;

            fn poll_next(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<Option<ClientEvent>> {
                let this = &mut *self;
                let waker = this.captured.get_or_insert_with(|| cx.waker().clone());
                let mut reader = Context::from_waker(waker);
                match this.delay.as_mut().poll(&mut reader) {
                    Poll::Ready(()) => {
                        this.captured = None;
                        this.delay
                            .as_mut()
                            .reset(tokio::time::Instant::now() + Duration::from_millis(5));
                        this.next += 1;
                        Poll::Ready(Some(ClientEvent::Input(InputEvent::LogicScroll(this.next))))
                    }
                    Poll::Pending => Poll::Pending,
                }
            }
        }

        let mut bus = ClientBus::with_input(Box::pin(OncePerPending {
            delay: Box::pin(tokio::time::sleep(Duration::from_millis(5))),
            captured: None,
            next: 0,
        }));
        for expected in 1..=3 {
            match tokio::time::timeout(Duration::from_secs(2), bus.next())
                .await
                .expect("the bus stranded an event's wakeup")
                .expect("bus ended")
            {
                ClientEvent::Input(InputEvent::LogicScroll(delta)) => {
                    assert_eq!(delta, expected)
                }
                _ => panic!("unexpected event"),
            }
        }
    }

    /// When the keyboard stream ends, the bus ends — the loop's
    /// `Wake::Event(None) => break` must fire. An action still hanging on a
    /// daemon answer must not hold the bus open past that.
    #[tokio::test]
    async fn an_ended_input_ends_the_bus() {
        // An input that yields nothing and ends immediately.
        let empty: Pin<Box<dyn Stream<Item = ClientEvent> + Send>> =
            Box::pin(futures::stream::empty());
        let mut bus = ClientBus::with_input(empty);
        // A pending action: it never resolves, but the bus must not wait on it.
        let handle = bus.handle();
        handle.push_call(
            futures::future::pending::<Result<(), ClientError>>(),
            |result| ActionResult::Interrupt {
                session_id: "a1".into(),
                result,
            },
        );

        let ended = tokio::time::timeout(std::time::Duration::from_secs(2), bus.next())
            .await
            .expect("the bus stalled after its input ended");
        assert!(ended.is_none(), "an ended input ends the bus");
    }
}
