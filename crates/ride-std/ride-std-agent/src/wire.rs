//! The agent module's half of the wire: what a run tells the workspace as it
//! goes, and what it asks of it. Every frame is the request's own JSON under
//! the context's `frame`, and the reply is read back off `response` — or
//! `error`, when the workspace refused — the shape every slice on this bus
//! speaks. (The frames between the workspace and this module's doors are a
//! different shape: those carry an envelope, because both ends are ours.)
//!
//! * `ride-std::agent::history` — one change to the history; the workspace
//!   keeps it in the store and answers. A run waits on the answer: what the
//!   store refused is a change the run hears of.
//! * `ride-std::agent::event` — one live event of the run (a delta, a
//!   thinking mark, a status); delivered, never answered. The await is the
//!   order: the next event of a run goes out only after this one landed.
//! * `ride-std::agent::config` — the turn's configuration, resolved where
//!   the model, the tools, and the settings are.
//! * `ride-std::agent::image-resolve` / `image-place` — the image work a
//!   request needs, done where the files are.
//! * `ride-std::core::tool-execute` — one tool call; whoever owns the tool
//!   answers (the machine's on the machine module, the workspace's on the
//!   workspace).

use ride_std_core::channel::{
    AgentConfigData, AgentConfigRequest, AgentEventNotice, AgentHistoryNotice,
    AgentImagePlaceRequest, AgentImagePlaced, AgentImageResolveRequest, AgentImageResolved,
    ToolExecuteFrame,
};
use ride_std_core::engine::{Change, ChangeRecord};
use ride_std_core::types::BusError;
use ride_std_core::types::ImageSource;

/// Where the host reads what a call carries, and writes what answers it.
const FRAME: &str = "frame";
const RESPONSE: &str = "response";
const ERROR: &str = "error";
/// The mark that says a frame is an event for a stream some instance owns,
/// rather than a request seeking an answer. Only the traffic so marked reaches
/// an instance that is draining, which is what lets the run a swap caught
/// finish where it started.
const CALLBACK: &str = "callback";
/// The mark that says a request continues a conversation an instance now
/// draining opened.
///
/// The five channels below are request-and-answer, so they cannot carry
/// `CALLBACK` — a callback is fanned out and nobody's answer comes back. But
/// across a swap the replacement has not opened the conversation yet: it has
/// no history to append to and no tools built for the agent, so a frame that
/// landed only on it would be refused or, worse, silently answered with
/// nothing. The mark asks the host for the draining instance as well, and the
/// `next` chain carries the request to whichever instance can actually answer.
const CONTINUE: &str = "continue";

async fn call(channel: &str, frame: &[u8]) -> Result<Option<Vec<u8>>, String> {
    use crate::ride::kernel::ride_network_host::{self, Context};
    let ctx = Context::new();
    ctx.set_value(FRAME, frame);
    // Every frame this function carries continues a conversation this run
    // started; none of them is a new piece of business.
    ctx.set_value(CONTINUE, b"1".as_slice());
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    if let Some(err) = ctx.get_value(ERROR) {
        let refused: BusError = serde_json::from_slice(&err)
            .map_err(|e| format!("the workspace's refusal did not parse: {e}"))?;
        return Err(refused.message);
    }
    Ok(ctx.get_value(RESPONSE))
}

fn encoded<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|err| format!("the frame did not encode: {err}"))
}

/// Tells the workspace of one change to the history, and waits for the store
/// to have kept it. What it answers with is what the run hears of: a refusal
/// here is a change the run treats as never having been kept.
pub(crate) async fn history(
    agent_id: &str,
    change: Change<'_, ride_std_core::engine::SenderInfo>,
) -> Result<(), String> {
    let notice = AgentHistoryNotice {
        agent_id: agent_id.to_string(),
        change: ChangeRecord::from(change),
    };
    let frame = encoded(&notice)?;
    call(names::history(), &frame).await.map(|_| ())
}

/// Tells the workspace of one live event of the run. The await is the order,
/// not an acknowledgment: the next event goes out only after this one has
/// landed where its watchers are.
pub(crate) async fn event(agent_id: &str, event: &ride_std_core::engine::Event) {
    let notice = AgentEventNotice {
        agent_id: agent_id.to_string(),
        event: event.clone(),
    };
    use crate::ride::kernel::ride_network_host::{self, Context};
    let Ok(frame) = encoded(&notice) else {
        return;
    };
    // An event, not a request: nobody answers it, and the instance that owns
    // the run it belongs to may be the one a swap just retired. The mark is
    // what carries it there — a turn caught mid-flight has to finish its words
    // on the instance that started them, or the answer is lost with the swap.
    let ctx = Context::new();
    ctx.set_value(FRAME, frame.as_slice());
    ctx.set_value(CALLBACK, b"1".as_slice());
    let _ = ride_network_host::emit(names::event().to_string(), &ctx).await;
}

/// Asks the workspace what this turn runs with.
pub(crate) async fn config(agent_id: &str) -> Result<AgentConfigData, String> {
    let frame = encoded(&AgentConfigRequest {
        agent_id: agent_id.to_string(),
    })?;
    let reply = call(names::config(), &frame).await?;
    let bytes = reply.ok_or("the workspace answered the config ask with nothing")?;
    serde_json::from_slice(&bytes)
        .map_err(|err| format!("the turn's configuration did not parse: {err}"))
}

/// Asks the workspace what the image named `url` is: what a URL the
/// resolver answers names becomes the bytes it names.
pub(crate) async fn resolve_image(agent_id: &str, url: &str) -> Option<ImageSource> {
    let frame = encoded(&AgentImageResolveRequest {
        agent_id: agent_id.to_string(),
        url: url.to_string(),
    })
    .ok()?;
    let reply = call(names::image_resolve(), &frame).await.ok()??;
    serde_json::from_slice::<AgentImageResolved>(&reply)
        .ok()?
        .source
}

/// Asks the workspace where an image is kept, for a model that cannot see
/// it: the note it places names the file a tool may look at.
pub(crate) async fn place_image(agent_id: &str, url: &str) -> Option<String> {
    let frame = encoded(&AgentImagePlaceRequest {
        agent_id: agent_id.to_string(),
        url: url.to_string(),
    })
    .ok()?;
    let reply = call(names::image_place(), &frame).await.ok()??;
    serde_json::from_slice::<AgentImagePlaced>(&reply)
        .ok()?
        .path
}

/// Runs one tool call: the frame goes out, whoever owns the tool answers.
/// What comes back is the call's outcome; a call nobody answered is an
/// errored result, never a hang.
pub(crate) async fn tool_execute(frame: &ToolExecuteFrame) -> Result<ToolExecuteFrame, String> {
    let bytes = encoded(frame)?;
    let reply = call(names::tool_execute(), &bytes).await?;
    let bytes = reply.ok_or("no listener answered the tool call")?;
    serde_json::from_slice(&bytes).map_err(|err| format!("the tool's outcome did not parse: {err}"))
}

/// The wire's channel names, spelled once.
pub(crate) mod names {
    pub(crate) fn history() -> &'static str {
        "ride-std::agent::history"
    }

    pub(crate) fn event() -> &'static str {
        "ride-std::agent::event"
    }

    pub(crate) fn config() -> &'static str {
        "ride-std::agent::config"
    }

    pub(crate) fn image_resolve() -> &'static str {
        "ride-std::agent::image-resolve"
    }

    pub(crate) fn image_place() -> &'static str {
        "ride-std::agent::image-place"
    }

    pub(crate) fn tool_execute() -> &'static str {
        "ride-std::core::tool-execute"
    }
}
