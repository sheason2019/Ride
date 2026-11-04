//! The built-in tools, which reach the ride's agents and Stories and run in
//! place beside them. Any other tool is the host's: it hands the ride the
//! tools its agents are offered beside these.
//!
//! A tool answers with what the model reads, and that is what is written down.

mod built_in;
mod tool;

pub use tool::{Caller, Tool, ToolEvent, ToolOutputDelta, TypedTool};

use crate::agent_runtime::{AgentRuntime, AgentRuntimeEvent};
use crate::error::RideError;
use crate::ride::Ride;
use crate::store::model::agents;
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt};
use ride_agent::Answer;
use ride_ai::ContentBlock;
use serde::Serialize;
use serde_json::Value;
use std::future::Future;
use std::sync::{Arc, Weak};
use tokio::sync::broadcast;

/// The tools an agent is offered, made for its caller. What a call prints
/// goes to the watchers of the agent, on `updates`.
pub type Offered = Arc<
    dyn Fn(Caller, broadcast::Sender<AgentRuntimeEvent>) -> Vec<Box<dyn ride_agent::Tool>>
        + Send
        + Sync,
>;

/// What a built-in tool runs with: the ride, and which agent called. The ride
/// is held weakly, for it holds the agents that hold the tools.
pub(crate) struct Context {
    pub ride: Weak<Ride>,
    pub agent_id: String,
    pub vision: bool,
    /// Whether this agent is a sub-agent: a worker has no self of its own.
    pub subagent: bool,
    /// Whether this agent is a Story's Narrator.
    pub narrator: bool,
}

impl Context {
    fn ride(&self) -> Result<Arc<Ride>, RideError> {
        self.ride.upgrade().ok_or(RideError::Closed)
    }

    /// The runtime the calling thread runs as: an agent, or a Story's
    /// Narrator.
    async fn runtime(&self) -> Result<Arc<AgentRuntime>, RideError> {
        self.ride()?.runtime(&self.agent_id).await
    }

    /// What is written about the agent that called.
    async fn me(&self) -> Result<agents::Model, RideError> {
        let agent = self.ride()?.agent(&self.agent_id).await?;
        agent.record().await
    }

    /// The Story or agent whose media directory this caller works in.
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
/// built-in tools, run in place. A Narrator gets the same host tools and
/// common built-ins, plus the Story tools its role adds.
pub(crate) fn offered(ride: Weak<Ride>, host: Offered) -> Offered {
    Arc::new(move |caller: Caller, updates| {
        let ask = !caller.subagent;
        let wants_mcp = !caller.subagent && !caller.narrator;
        let agent_id = caller.agent_id.clone();
        let context = Context {
            ride: ride.clone(),
            agent_id: agent_id.clone(),
            vision: caller.vision,
            subagent: caller.subagent,
            narrator: caller.narrator,
        };
        let mut tools = host(caller, updates.clone());
        if wants_mcp && let Some(ride) = ride.upgrade() {
            tools.extend(
                ride.mcp_tools()
                    .into_iter()
                    .map(|tool| in_place(Box::new(tool), updates.clone())),
            );
        }
        tools.extend(
            built_in::tools(context, ask)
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
    tool: Box<dyn ride_agent::Tool>,
    ride: Weak<Ride>,
    agent_id: String,
) -> Box<dyn ride_agent::Tool> {
    Box::new(Externalizing {
        tool,
        ride,
        agent_id,
    })
}

struct Externalizing {
    tool: Box<dyn ride_agent::Tool>,
    ride: Weak<Ride>,
    agent_id: String,
}

impl ride_agent::Tool for Externalizing {
    fn spec(&self) -> ride_ai::Tool {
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

tokio::task_local! {
    /// The id of the tool call being run: a tool that outlives its own answer
    /// — `ask_user` waits for the user — names what it asked by the call the
    /// model made, so the name a client holds is the same before and after a
    /// restart reads the call back from the document.
    static CALL_ID: String;
}

/// The id of the tool call this task is running, when it runs one.
pub(crate) fn call_id() -> Option<String> {
    CALL_ID.try_with(|id| id.clone()).ok()
}

/// `tool`, run in place for an agent whose watchers hear on `updates` what it
/// prints.
pub fn in_place(
    tool: Box<dyn Tool>,
    updates: broadcast::Sender<AgentRuntimeEvent>,
) -> Box<dyn ride_agent::Tool> {
    Box::new(InPlace { tool, updates })
}

struct InPlace {
    tool: Box<dyn Tool>,
    updates: broadcast::Sender<AgentRuntimeEvent>,
}

impl ride_agent::Tool for InPlace {
    fn spec(&self) -> ride_ai::Tool {
        self.tool.spec()
    }

    fn call(&self, id: &str, input: Value) -> BoxFuture<'_, Answer> {
        let tool_use_id = id.to_string();
        let scoped = tool_use_id.clone();
        CALL_ID
            .scope(scoped, async move {
                if std::env::var_os("RIDE_CALLID_LOG").is_some() {
                    eprintln!("diag: tool call {} enters scope", tool_use_id);
                }
                let mut events = self.tool.call(input);
                while let Some(event) = events.next().await {
                    match event {
                        ToolEvent::OutputDelta(delta) => {
                            let _ = self.updates.send(AgentRuntimeEvent::ToolOutputDelta {
                                tool_use_id: tool_use_id.clone(),
                                delta,
                            });
                        }
                        ToolEvent::Done(answer) => return answer,
                    }
                }
                Err("the tool ended without an answer".into())
            })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn context(ride: &Arc<Ride>, story: &str) -> Context {
        Context {
            ride: Arc::downgrade(ride),
            agent_id: story.to_string(),
            vision: false,
            subagent: false,
            narrator: true,
        }
    }

    #[tokio::test]
    async fn a_tool_run_names_its_own_call() {
        // The name `ask_user` records a question under is the call's, so a
        // restart that reads the call back answers to the same name a
        // client's card already holds.
        let named = CALL_ID
            .scope("call_7".to_string(), async { call_id() })
            .await;
        assert_eq!(named.as_deref(), Some("call_7"));
        assert_eq!(call_id(), None, "a task outside a call names no call");
    }

    #[tokio::test]
    async fn a_story_id_resolves_to_its_narrator() {
        let ride = Ride::bare().await;
        let story = ride.create_narrator("One", None, None).await.unwrap();
        let narrator = ride.narrator(&story.id).await.unwrap();

        let resolved = context(&ride, &story.id).runtime().await.unwrap();
        assert!(Arc::ptr_eq(&resolved, &narrator));
    }

    #[tokio::test]
    async fn the_narrator_stores_the_images_the_user_sent_as_media() {
        use crate::agent_runtime::{Prompt as RuntimePrompt, Sender, SenderInfo};
        use ride_ai::{ContentBlock, ImageSource, Role};

        let ride = Ride::bare().await;
        let story = ride.create_narrator("One", None, None).await.unwrap();
        let story_id = story.story_id.clone().expect("a Story");
        let narrator = ride.narrator(&story.id).await.unwrap();
        // The picture is kept as media before the record is written, which is
        // the only way an image reaches a conversation: the document holds a
        // path, and the bytes are the store's.
        let content = ride
            .externalize_images(
                &story.id,
                vec![
                    ContentBlock::Text {
                        text: "this is Kela".into(),
                    },
                    ContentBlock::Image {
                        source: ImageSource::Base64 {
                            media_type: "image/png".into(),
                            data: "aGk=".into(),
                        },
                    },
                ],
            )
            .await;
        assert!(
            content.iter().any(|block| matches!(
                block,
                ContentBlock::Image {
                    source: ImageSource::Url { .. }
                }
            )),
            "the picture became the path it is kept at"
        );
        narrator
            .history()
            .append(
                uuid::Uuid::now_v7(),
                Some(SenderInfo {
                    from: Sender::Anonymous,
                    sent_at: chrono::Utc::now(),
                }),
                RuntimePrompt::Provider(ride_ai::Prompt::new(Role::User, content)),
            )
            .await
            .unwrap();

        let cast = built_in::characters::Cast(Arc::new(context(&ride, &story.id)));
        let mut events = cast.call(serde_json::json!({
            "action": "create",
            "name": "Kela",
            "persona": "A hunter",
            "attachments": [0],
        }));
        loop {
            match events.next().await.unwrap() {
                ToolEvent::Done(answer) => {
                    assert!(answer.is_ok(), "{answer:?}");
                    break;
                }
                ToolEvent::OutputDelta(_) => panic!("cast has no output deltas"),
            }
        }

        let cast = ride.narrator_characters(&story.id).await.unwrap();
        assert_eq!(cast.len(), 1);
        assert_eq!(cast[0].attachments.0.len(), 1);
        let handle = &cast[0].attachments.0[0];
        let relative = handle.strip_prefix("asset:").expect("a media handle");
        let path = ride.media_path(&story_id, relative).await.unwrap();
        assert_eq!(tokio::fs::read(path).await.unwrap(), b"hi");
    }
}
