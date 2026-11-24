//! The protocol DTOs that cross module boundaries: provider streams, tool
//! output, the stateless agent run/compact/cancel protocol, and the machine
//! dispatch records. Every channel now speaks bare JSON in the shared
//! [`frame`](crate::frame) shape — requests and replies as JSON, refusals as a
//! `BusError` — so the types here are the only agreement modules need.

use crate::types::{
    BusError, ModelConfig, Prompt, PromptDelta, ProviderConfig, ToolDisplayMeta, ToolOutputDelta,
    ToolSpec,
};
use serde::{Deserialize, Serialize};

/// What a consumer asks a provider module to stream: one turn of one
/// session, with the endpoint, the model, the context, and the tools. The
/// `stream_id` names this turn — every packet it produces carries it back,
/// and a cancel names it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderStreamRequest {
    pub stream_id: String,
    pub session_id: String,
    pub provider: ProviderConfig,
    pub model: ModelConfig,
    pub prompts: Vec<Prompt>,
    pub tools: Vec<ToolSpec>,
    /// When true and `tools` is non-empty, send `tool_choice: none`: keep the
    /// tool definitions so the request still hits the prompt cache, while the
    /// protocol forbids the model from calling one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disable_tools: bool,
    /// The channel this stream's packets go to: where the module that asked
    /// for the stream reads them. Named by the caller rather than fixed
    /// here, so the provider's sink is a choice each consumer makes and not
    /// something every consumer has to know.
    pub sink_channel: String,
}

/// One step of a provider stream, handed back to the consumer module.
///
/// `stream_id` names the turn the packet belongs to; `seq` counts from zero
/// within one stream and orders the packets a delivery may reorder or
/// repeat: a consumer folds each packet's delta by sequence, ignoring one it
/// has already folded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderDeltaPacket {
    pub stream_id: String,
    pub session_id: String,
    pub seq: u64,
    pub delta: PromptDelta,
    /// The provider said its goodbye: no packet with a higher `seq` follows.
    pub done: bool,
}

/// A consumer's cancellation of one stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCancelRequest {
    pub stream_id: String,
}

/// What a provider stream's sink hears, one envelope per event: a delta
/// packet of the stream, or the failure that ended it early. The failure
/// names its stream because a refused envelope has no payload to carry an
/// id in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProviderStreamEvent {
    Delta(ProviderDeltaPacket),
    /// The deltas of one SSE frame, in order, as one event.
    ///
    /// A frame's worth of parsing is one trip across a store, and a frame
    /// usually carries more than one delta — text, a thinking mark, a tool
    /// call's first increment. Carrying them together means one envelope
    /// instead of three, while the consumer folds them in the same order.
    Batch(Vec<ProviderDeltaPacket>),
    Failed {
        stream_id: String,
        error: BusError,
    },
}

/// One increment of a tool call's output, in flight across the bus.
/// `seq` orders the packets exactly as [`ProviderDeltaPacket`] does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutputPacket {
    pub call_id: String,
    pub seq: u64,
    pub output: ToolOutputDelta,
}

/// What a dispatched `bash` call answered: its exit code and both streams.
/// The tool result text is this JSON, and a renderer reads it back.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BashOutcome {
    /// -1 for a command that was cut.
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    /// Cut at its budget.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// One increment of a dispatched call's output, as the machine module pushes
/// it to the workspace that owns the call: the listener folds it into the
/// conversation's document while the call still runs.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolOutputEvent {
    pub agent_id: String,
    pub call_id: String,
    pub delta: ToolOutputDelta,
}

/// The workspace's open, as the machine module hears it: what machine this
/// instance landed on, and where its sandbox is on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineInitRequest {
    pub bundle_host_dir: String,
    pub machine_code: String,
    pub host_os: String,
    pub host_arch: String,
}

/// One exec HTTP forward: the result lines a remote machine posted, and the
/// tail that closes its stream when no newline ends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineDeliverRequest {
    pub task_id: String,
    pub lines: Vec<String>,
    pub tail: Option<String>,
}

/// What delivering a remote machine's result line says: whether the task was
/// still live to receive it, and why not if it was not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineDeliverResponse {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
/// One tool call, on `ride-std::core::tool-execute`, as the agent module
/// emits it: the same record the workspace's onion has always carried, named
/// here so the emitter owns one type instead of borrowing the WIT shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolExecuteFrame {
    #[serde(default)]
    pub state: Vec<(String, String)>,
    pub agent_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub arguments_json: String,
    #[serde(default)]
    pub content_json: String,
    #[serde(default)]
    pub is_error: bool,
    /// Whether the model this tool result feeds back to can see images.
    #[serde(default)]
    pub vision: bool,
    /// Whether this turn belongs to a subagent rather than a top-level agent.
    #[serde(default)]
    pub subagent: bool,
    /// Channel to stream this call's output deltas to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_sink: Option<String>,
    /// The directory this call runs in. Distinct from `output_sink`: a stream
    /// channel is not a filesystem path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Set by an extension that handled the call itself, so the core's chain
    /// tail does not try to run a tool it does not know.
    #[serde(default)]
    pub handled: bool,
    /// Presentation hints from the tool's schema, carried to every shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<ToolDisplayMeta>,
}

/// One turn's instruction recall on `ride-std::core::make-instruction`. Every
/// listener that owns part of the system prompt appends to `instructions`; the
/// caller joins the segments and passes them on to `turn-prepare`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MakeInstructionFrame {
    pub agent_id: String,
    pub subagent: bool,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub instructions: Vec<String>,
}

/// The metadata a client attaches to an inbox entry before it is taken in, on
/// `ride-std::core::prompt-extra`. The machine module fills in the missing
/// source, machine and time; the daemon later reads them back from the record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptExtraFrame {
    pub agent_id: String,
    pub entry_id: String,
    #[serde(default)]
    pub extra: crate::types::Extra,
}
