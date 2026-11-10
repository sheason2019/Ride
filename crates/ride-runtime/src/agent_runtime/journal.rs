//! Where an agent plugs into ride: its [`RuntimeHost`] is a declarative
//! [`BusModule`] on the kernel [`Bus`], subscribing to `"agent.boot"`,
//! `"agent.change"`, and `"agent.event"` while exposing `"doc.read"`,
//! `"doc.write"`, `"http.sse"`, and `"media.resolve"` / `"media.place"`
//! services to any other module in the bundle.

use super::prompt::{self, SenderInfo};
use super::{AgentRuntimeEvent, History};
use crate::error::RideError;
use crate::ride::Ride;
use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use reqwest_eventsource::retry::Never;
use reqwest_eventsource::{Error as EventSourceError, Event as SseEvent, EventSource};
use ride_kernel::{
    Bus, BusModule, Capability, Change, ChangeRecord, Entry, Event, Frame, ModuleManifest,
    PromptDelta, Status,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Weak;
use std::time::Duration;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HttpSseRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120))
        .pool_max_idle_per_host(0)
        .build()
        .expect("static reqwest client builds")
}

pub(crate) async fn sse_frames(req: &HttpSseRequest) -> Result<Vec<String>, String> {
    let mut builder = http_client().post(&req.url).json(&req.body);
    for (name, value) in &req.headers {
        builder = builder.header(name, value);
    }
    let mut events = EventSource::new(builder).map_err(|err| err.to_string())?;
    events.set_retry_policy(Box::new(Never));
    let mut events = std::pin::pin!(events);
    let mut frames = Vec::new();
    while let Some(event) = events.next().await {
        match event {
            Ok(SseEvent::Open) => continue,
            Ok(SseEvent::Message(message)) => frames.push(message.data),
            Err(EventSourceError::StreamEnded) => break,
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(frames)
}

pub(crate) fn sse_stream(req: HttpSseRequest) -> BoxStream<'static, Result<Frame, String>> {
    Box::pin(async_stream::try_stream! {
        let mut builder = http_client().post(&req.url).json(&req.body);
        for (name, value) in &req.headers {
            builder = builder.header(name, value);
        }
        let mut events = EventSource::new(builder).map_err(|err| err.to_string())?;
        events.set_retry_policy(Box::new(Never));
        let mut events = std::pin::pin!(events);
        while let Some(event) = events.next().await {
            match event {
                Ok(SseEvent::Open) => continue,
                Ok(SseEvent::Message(message)) => {
                    yield Frame::new("sse", message.data.into_bytes());
                }
                Err(EventSourceError::StreamEnded) => break,
                Err(err) => Err(err.to_string())?,
            }
        }
    })
}

/// Workspace-level HTTP SSE transport module providing `"http.sse"` and
/// `"http.sse.stream"` on the kernel [`Bus`].
pub(crate) struct HttpSseModule;

impl BusModule for HttpSseModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("ride-http-sse").with_capabilities([
            Capability::service("http.sse"),
            Capability::service("http.sse.stream"),
        ])
    }

    fn call(&self, _bus: &Bus, target: &str, input: Frame) -> BoxFuture<'_, Result<Frame, String>> {
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "http.sse" => {
                    let req: HttpSseRequest = input.decode()?;
                    let frames = sse_frames(&req).await?;
                    Frame::json("http.sse", &frames)
                }
                other => Err(format!("unknown http service `{other}`")),
            }
        })
    }

    fn open(
        &self,
        _bus: &Bus,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, String>>, String>> {
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "http.sse.stream" => {
                    let req: HttpSseRequest = input.decode()?;
                    Ok(sse_stream(req))
                }
                other => Err(format!("unknown http stream `{other}`")),
            }
        })
    }
}

/// Declarative storage, media, and event-watching module for one agent.
#[derive(Clone)]
pub(super) struct RuntimeHost {
    pub(super) agent_id: String,
    pub(super) history: History,
    pub(super) events: broadcast::Sender<AgentRuntimeEvent>,
    pub(super) changes: broadcast::Sender<String>,
    pub(super) ride: Weak<Ride>,
}

impl RuntimeHost {
    pub(super) async fn boot_entries(&self) -> Result<Vec<Entry<SenderInfo>>, String> {
        let context = self
            .history
            .context()
            .await
            .map_err(|err| err.to_string())?;
        Ok(prompt::entries(&context))
    }

    pub(super) async fn apply_change(&self, change: Change<'_, SenderInfo>) -> Result<(), String> {
        let kept = match change {
            Change::Appended { entry, after } => {
                self.history.insert(prompt::record(entry, after)).await
            }
            Change::Rewritten(entry) => self.history.rewrite(prompt::record(entry, None)).await,
        };
        kept.map_err(|err| {
            let agent_id = &self.agent_id;
            eprintln!("warning: agent {agent_id} could not keep a change: {err}");
            err.to_string()
        })
    }

    pub(super) fn apply_event(&self, event: &Event) {
        if let Err(err) = self.stream(event) {
            eprintln!(
                "warning: agent {} could not keep what it is writing: {err}",
                self.agent_id
            );
        }
        let told = match event {
            Event::TookIn(id) => {
                self.history.inbox_taken(&id.to_string());
                Some(AgentRuntimeEvent::TookIn(id.to_string()))
            }
            Event::Status(status) => {
                // Compacting is a wish `wanted` consumes by writing
                // Answering itself; every other status the run takes is
                // the document's to say, so no stale word of a stopped run
                // outlives the next one that starts.
                // Written here, in the order the run reported it: no task
                // of its own, so no two words of a run can land reversed.
                if !matches!(status, Status::Compacting) {
                    let _ = self.history.set_state(status);
                }
                Some(AgentRuntimeEvent::Status(status.clone()))
            }
            _ => None,
        };
        let listed = match event {
            Event::Delta(delta) => matches!(delta, PromptDelta::Usage(_)),
            Event::Thinking { .. } => false,
            Event::TookIn(_) | Event::Recorded | Event::Status(_) | Event::Context(_) => true,
        };
        if listed {
            let _ = self.changes.send(self.agent_id.clone());
        }
        if let Some(told) = told {
            let _ = self.events.send(told);
        }
    }

    fn stream(&self, event: &Event) -> Result<(), RideError> {
        match event {
            Event::Delta(delta) => {
                self.history.draft_apply(delta)?;
            }
            Event::Thinking {
                started_at,
                ended_at,
                ..
            } => {
                self.history.draft_thinking(*started_at, *ended_at)?;
            }
            _ => {}
        }
        Ok(())
    }
}

impl BusModule for RuntimeHost {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("ride-runtime-host")
            .with_capabilities([
                Capability::service("doc.read"),
                Capability::service("doc.write"),
                Capability::sync("sync.loro"),
                Capability::service("http.sse"),
                Capability::service("http.sse.stream"),
                Capability::service("media.resolve"),
                Capability::service("media.place"),
            ])
            .with_subscriptions([
                "agent.boot",
                "agent.change",
                "agent.event",
                "link.open",
                "link.frame:loro.update",
            ])
    }

    fn open(
        &self,
        _bus: &Bus,
        target: &str,
        input: Frame,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Frame, String>>, String>> {
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "http.sse.stream" => {
                    let req: HttpSseRequest = input.decode()?;
                    Ok(sse_stream(req))
                }
                other => Err(format!("unknown host stream `{other}`")),
            }
        })
    }

    fn call(&self, _bus: &Bus, target: &str, input: Frame) -> BoxFuture<'_, Result<Frame, String>> {
        let target = target.to_string();
        Box::pin(async move {
            match target.as_str() {
                "doc.read" => {
                    let value = match input.head.as_str() {
                        "context" => {
                            let entries = self.boot_entries().await?;
                            serde_json::to_value(entries).map_err(|err| err.to_string())?
                        }
                        "state" => serde_json::to_value(self.history.state())
                            .map_err(|err| err.to_string())?,
                        "config" => serde_json::to_value(self.history.config())
                            .map_err(|err| err.to_string())?,
                        "spent" => serde_json::to_value(self.history.spent())
                            .map_err(|err| err.to_string())?,
                        other => return Err(format!("unknown doc.read query: {other}")),
                    };
                    Frame::json(&input.head, &value)
                }
                "doc.write" => match input.head.as_str() {
                    "change" => {
                        let change: ChangeRecord<SenderInfo> = input.decode()?;
                        self.apply_change(change.as_change()).await?;
                        Ok(Frame::empty())
                    }
                    "event" => {
                        let event: Event = input.decode()?;
                        self.apply_event(&event);
                        Ok(Frame::empty())
                    }
                    other => Err(format!("unknown doc.write mutation: {other}")),
                },
                "http.sse" => {
                    let req: HttpSseRequest = input.decode()?;
                    let frames = sse_frames(&req).await?;
                    Frame::json("http.sse", &frames)
                }
                "media.resolve" | "media.place" => {
                    let ride = self
                        .ride
                        .upgrade()
                        .ok_or_else(|| "workspace closed".to_string())?;
                    let value = if target == "media.place" {
                        serde_json::to_value(ride.place_image(&self.agent_id, &input.head).await)
                            .map_err(|err| err.to_string())?
                    } else {
                        serde_json::to_value(ride.resolve_image(&self.agent_id, &input.head).await)
                            .map_err(|err| err.to_string())?
                    };
                    Frame::json(&target, &value)
                }
                other => Err(format!("unknown host service: {other}")),
            }
        })
    }

    fn on_event(
        &self,
        _bus: &Bus,
        topic: &str,
        event: Frame,
    ) -> BoxFuture<'_, Result<Frame, String>> {
        let topic = topic.to_string();
        Box::pin(async move {
            match topic.as_str() {
                "agent.boot" => {
                    let entries = self.boot_entries().await?;
                    Frame::json("agent.boot", &entries)
                }
                "agent.change" => {
                    let change: ChangeRecord<SenderInfo> = event.decode()?;
                    self.apply_change(change.as_change()).await?;
                    Ok(Frame::empty())
                }
                "agent.event" => {
                    let ev: Event = event.decode()?;
                    self.apply_event(&ev);
                    Ok(Frame::empty())
                }
                "link.frame:loro.update" => {
                    self.history
                        .apply_remote(&event.body)
                        .await
                        .map_err(|err| err.to_string())?;
                    Ok(Frame::empty())
                }
                _ => Ok(event),
            }
        })
    }
}
