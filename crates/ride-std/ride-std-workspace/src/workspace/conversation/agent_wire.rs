//! The workspace's side of the agent module's capability channels. One turn
//! is one bus call: the request goes out as bare JSON under `frame`, the reply
//! comes back under `response`, and a listener's refusal is returned as the
//! emitter's error. The run's steps arrive separately on the sink named in
//! the request, which the driver folds into the document.

use crate::ride::kernel::ride_network_host::{self, Context};
use crate::ride::std_protocol::agent::{
    AgentCancelRequest, AgentCompactOutcome, AgentCompactRequest, AgentRunOutcome, AgentRunRequest,
};

const FRAME: &str = "frame";
const RESPONSE: &str = "response";
const RUN: &str = "ride-std::agent::run";
const COMPACT: &str = "ride-std::agent::compact";
const CANCEL: &str = "ride-std::agent::cancel";

/// One request/response frame on a capability channel.
async fn call(channel: &str, frame: Vec<u8>) -> Result<Vec<u8>, String> {
    let ctx = Context::new();
    ctx.set_value(FRAME, frame.as_slice());
    ride_network_host::emit(channel.to_string(), &ctx).await?;
    ctx.get_value(RESPONSE)
        .ok_or_else(|| format!("{channel} wrote no response"))
}

fn encode<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|err| err.to_string())
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|err| err.to_string())
}

pub(crate) async fn run(request: &AgentRunRequest) -> Result<AgentRunOutcome, String> {
    decode(&call(RUN, encode(request)?).await?)
}

pub(crate) async fn compact(request: &AgentCompactRequest) -> Result<AgentCompactOutcome, String> {
    decode(&call(COMPACT, encode(request)?).await?)
}

pub(crate) async fn cancel(run_id: &str) -> Result<(), String> {
    let request = AgentCancelRequest {
        run_id: run_id.to_string(),
    };
    let _: serde_json::Value = decode(&call(CANCEL, encode(&request)?).await?)?;
    Ok(())
}
