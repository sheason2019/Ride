//! The built-in tools, which reach the ride's agents and run in place beside
//! them. Any other tool is the host's: it hands the ride the tools its agents
//! are offered beside these.
//!
//! A tool answers with what the model reads, and that is what is written down.

pub(crate) mod attach;
pub(crate) mod built_in;
pub(crate) mod media;
pub(crate) mod reload;
pub(crate) mod sources;
mod tool;

pub use tool::{Caller, Tool, ToolEvent, ToolOutputDelta, TypedTool};

#[derive(Debug, Clone, PartialEq, schemars::JsonSchema, serde::Deserialize, serde::Serialize)]
pub struct NoInput {}

use crate::workspace::conversation::{AgentRuntime, History};
use crate::workspace::engine::Answer;
use crate::workspace::error::RideError;
use crate::workspace::ride::Ride;
use crate::workspace::store::model::agents;
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt};
use ride_std_core::types::ContentBlock;
use serde::Serialize;
use serde_json::Value;
use std::future::Future;
use std::sync::{Arc, Weak};

/// The tools an agent is offered, made for its caller. What a call prints
/// goes directly into the agent's `History`.
pub type Offered =
    Arc<dyn Fn(Caller, History) -> Vec<Box<dyn crate::workspace::engine::Tool>> + Send + Sync>;

/// What a built-in tool runs with: the ride, and which agent called. The ride
/// is held weakly, for it holds the agents that hold the tools.
pub(crate) struct Context {
    pub ride: Weak<Ride>,
    pub agent_id: String,
    /// Whether this agent is a sub-agent: a worker has no self of its own.
    pub subagent: bool,
}

impl Context {
    fn ride(&self) -> Result<Arc<Ride>, RideError> {
        self.ride.upgrade().ok_or(RideError::Closed)
    }

    /// The runtime the calling thread runs as: an agent.
    async fn runtime(&self) -> Result<Arc<AgentRuntime>, RideError> {
        self.ride()?.agent(&self.agent_id).await
    }

    /// What is written about the agent that called.
    async fn me(&self) -> Result<agents::Model, RideError> {
        let agent = self.ride()?.agent(&self.agent_id).await?;
        agent.record().await
    }

    /// The agent whose media directory this caller works in.
    async fn owner(&self) -> Result<String, RideError> {
        self.ride()?.media_owner(&self.agent_id).await
    }

    /// The top-level agent this caller belongs to: the one that gets what a
    /// sub-agent reports.
    async fn top_agent(&self) -> Result<String, RideError> {
        let ride = self.ride()?;
        let mut id = self.agent_id.clone();
        loop {
            let Some(parent) = ride.agent_record(&id).await?.parent_id else {
                return Ok(id);
            };
            id = parent;
        }
    }
}

/// What an agent of `ride` is offered: what the host offers, then the
/// built-in tools, run in place.
pub(crate) fn offered(ride: Weak<Ride>, host: Offered) -> Offered {
    Arc::new(move |caller: Caller, updates| {
        let agent_id = caller.agent_id.clone();
        let context = Context {
            ride: ride.clone(),
            agent_id: agent_id.clone(),
            subagent: caller.subagent,
        };
        let mut tools = host(caller, updates.clone());
        tools.extend(
            built_in::tools(context)
                .into_iter()
                .map(|tool| in_place(tool, updates.clone())),
        );
        tools
            .into_iter()
            .map(|tool| externalizing(tool, ride.clone(), agent_id.clone()))
            .collect()
    })
}

/// `tool`, with every inline image its answer carries turned into a reference
/// before the model, the watchers and the history see it.
fn externalizing(
    tool: Box<dyn crate::workspace::engine::Tool>,
    ride: Weak<Ride>,
    agent_id: String,
) -> Box<dyn crate::workspace::engine::Tool> {
    Box::new(Externalizing {
        tool,
        ride,
        agent_id,
    })
}

struct Externalizing {
    tool: Box<dyn crate::workspace::engine::Tool>,
    ride: Weak<Ride>,
    agent_id: String,
}

impl crate::workspace::engine::Tool for Externalizing {
    fn spec(&self) -> ride_std_core::types::ToolSpec {
        self.tool.spec()
    }

    fn call(&self, id: &str, input: Value) -> BoxFuture<'_, Answer> {
        let id = id.to_string();
        async move {
            match self.tool.call(&id, input).await {
                // Only an answer with an image in it reaches the media store.
                Ok(content) if has_image(&content) => match self.ride.upgrade() {
                    Some(ride) => Ok(ride.externalize_images(&self.agent_id, content).await),
                    // No workspace to keep the bytes in: the pictures go
                    // rather than ride into the document inline.
                    None => Ok(content.into_iter().filter_map(strip_images).collect()),
                },
                other => other,
            }
        }
        .boxed()
    }
}

/// `block` with its images taken out: the block itself when it carries none,
/// and none at all when it was one.
fn strip_images(block: ContentBlock) -> Option<ContentBlock> {
    match block {
        ContentBlock::Image { .. } => None,
        ContentBlock::ToolResult(mut result) => {
            result.content = result
                .content
                .into_iter()
                .filter_map(strip_images)
                .collect();
            Some(ContentBlock::ToolResult(result))
        }
        other => Some(other),
    }
}

/// Whether `content` holds an image, at its top level or inside a tool result.
fn has_image(content: &[ContentBlock]) -> bool {
    content.iter().any(|block| match block {
        ContentBlock::Image { .. } => true,
        ContentBlock::ToolResult(result) => has_image(&result.content),
        _ => false,
    })
}

/// `tool`, run in place for an agent whose `history` records what it prints.
pub fn in_place(tool: Box<dyn Tool>, history: History) -> Box<dyn crate::workspace::engine::Tool> {
    Box::new(InPlace { tool, history })
}

struct InPlace {
    tool: Box<dyn Tool>,
    history: History,
}

impl crate::workspace::engine::Tool for InPlace {
    fn spec(&self) -> ride_std_core::types::ToolSpec {
        self.tool.spec()
    }

    fn call(&self, id: &str, input: Value) -> BoxFuture<'_, Answer> {
        let tool_use_id = id.to_string();
        async move {
            let mut events = self.tool.call(input);
            while let Some(event) = events.next().await {
                match event {
                    ToolEvent::OutputDelta(delta) => {
                        let more = match &delta {
                            ToolOutputDelta::Stdout(chunk) | ToolOutputDelta::Stderr(chunk) => {
                                chunk
                            }
                        };
                        let _ = self.history.draft_output(&tool_use_id, more);
                    }
                    ToolEvent::Done(answer) => return answer,
                }
            }
            Err("the tool ended without an answer".into())
        }
        .boxed()
    }
}

/// A tool that answers once, with no output before.
fn once<'a>(answer: impl Future<Output = Answer> + Send + 'a) -> BoxStream<'a, ToolEvent> {
    stream::once(async move { ToolEvent::Done(answer.await) }).boxed()
}

fn json(outcome: &impl Serialize) -> Answer {
    let text = serde_json::to_string(outcome)?;
    Ok(vec![ContentBlock::Text { text }])
}
