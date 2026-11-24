//! The protocol DTOs that cross module boundaries: provider streams, tool
//! output, the stateless agent run/compact/cancel protocol, and the machine
//! dispatch records. Every channel now speaks bare JSON in the shared
//! [`frame`](crate::frame) shape — requests and replies as JSON, refusals as a
//! `BusError` — so the types here are the only agreement modules need.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::{
    BusError, ModelConfig, Prompt, PromptDelta, ProviderConfig, ToolDisplayMeta, ToolOutputDelta,
    ToolSpec,
};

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

/// A tool call as it travels to a machine: who runs it, what runs, and what
/// it takes — the input already stripped of the machine URL that chose the
/// machine, with the caller's directory set to where the machine works.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MachineCall {
    pub caller: crate::tools::Caller,
    pub tool: String,
    pub input: Value,
}

/// One dispatch task, with the budget the caller gave it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DispatchRequest {
    pub task_id: String,
    pub call: MachineCall,
    pub timeout_ms: u64,
}

/// What flows over a machine's dispatch feed: a task to run, or the cancel
/// of one.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DispatchMessage {
    Dispatch(DispatchRequest),
    Cancel { task_id: String },
}

/// A stream of dispatch frames, as the relay carries them.
pub type DispatchStream = futures::stream::BoxStream<'static, DispatchFrame>;

/// One frame of a dispatched call: an increment of its output, its answer,
/// or the failure that ended it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchFrame {
    OutputDelta(ToolOutputDelta),
    Done(Vec<crate::types::ContentBlock>),
    Error(String),
}

impl DispatchFrame {
    pub fn is_terminal(&self) -> bool {
        !matches!(self, DispatchFrame::OutputDelta(_))
    }
}

impl From<crate::tools::ToolEvent> for DispatchFrame {
    fn from(event: crate::tools::ToolEvent) -> Self {
        match event {
            crate::tools::ToolEvent::OutputDelta(delta) => DispatchFrame::OutputDelta(delta),
            crate::tools::ToolEvent::Done(Ok(blocks)) => DispatchFrame::Done(blocks),
            crate::tools::ToolEvent::Done(Err(err)) => DispatchFrame::Error(err.to_string()),
        }
    }
}

impl From<DispatchFrame> for crate::tools::ToolEvent {
    fn from(frame: DispatchFrame) -> Self {
        match frame {
            DispatchFrame::OutputDelta(delta) => crate::tools::ToolEvent::OutputDelta(delta),
            DispatchFrame::Done(blocks) => crate::tools::ToolEvent::Done(Ok(blocks)),
            DispatchFrame::Error(message) => crate::tools::ToolEvent::Done(Err(message.into())),
        }
    }
}

/// A dispatched task's answer on the wire: which task it belongs to, and the
/// frame that answers it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DispatchResult {
    pub task_id: String,
    pub frame: DispatchFrame,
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

/// Reads `<machine>@<connect-id>[:<path>]` as the connection to place a call
/// on and the directory it works in.
///
/// The connection is required: a machine's code alone has not said which of
/// its live feeds to use. The path may be empty, and then that feed's own
/// directory serves. Everything after the first `:` is the path, so a drive
/// letter or a colon inside one is not read as a separator.
pub fn parse_machine_url(text: &str) -> Result<(String, String), String> {
    let text = text.trim();
    let (_, rest) = text
        .split_once('@')
        .ok_or_else(|| format!("`{text}` names no connection: `<machine-code>@<random-id>`"))?;
    let (connection, path) = rest.split_once(':').ok_or_else(|| {
        format!("`{text}` names no directory: `<machine-code>@<random-id>:<path>`")
    })?;
    let connection = connection.trim();
    if connection.is_empty() {
        return Err(format!("`{text}` names no connection after `@`"));
    }
    let path = path.trim();
    if path.is_empty() {
        return Err(format!("`{text}` names no directory after `:`"));
    }
    Ok((connection.to_string(), path.to_string()))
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

// ---- The stateless agent runner protocol ----
//
// The agent owns no history and no per-conversation task. A caller (the
// workspace) hands it a fully-rendered turn, the name of a sink channel to
// receive streamed events on, and the configuration to run with. The runner
// streams [`AgentRunEvent`]s to that sink and answers once with an
// [`AgentRunOutcome`]. Three channels replace the eleven private commands:
// `agent::run`, `agent::compact`, `agent::cancel`.

/// One stateless turn, on `ride-std::agent::run`. Every image is already
/// resolved and every sender note already rendered into `messages` — the
/// engine consumes pure prompts and never reaches back into the caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRunRequest {
    pub run_id: String,
    pub session_id: String,
    pub provider: crate::types::ProviderConfig,
    pub model: crate::types::ModelConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    pub messages: Vec<crate::types::Prompt>,
    pub tools: Vec<crate::types::ToolSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// The channel this run's events go to, named by the caller.
    pub sink_channel: String,
    /// Whether the model can see images (the workspace resolves media before
    /// the run; the agent carries this through to tool results).
    #[serde(default)]
    pub vision: bool,
    /// Channel for streamed tool-output deltas, named by the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_output_sink: Option<String>,
}

/// One event of a run, pushed to `AgentRunRequest::sink_channel`, in order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentRunEvent {
    AssistantStart {
        run_id: String,
        at: chrono::DateTime<chrono::Utc>,
    },
    Delta {
        run_id: String,
        delta: crate::types::PromptDelta,
    },
    Thinking {
        run_id: String,
        started_at: chrono::DateTime<chrono::Utc>,
        /// `None` while the thought is still open; `Some` when it gives way to
        /// the answer, so the draft's thinking clock closes at that moment.
        ended_at: Option<chrono::DateTime<chrono::Utc>>,
    },
    AssistantDone {
        run_id: String,
        content: Vec<crate::types::ContentBlock>,
        usage: crate::types::Usage,
        thinking_started_at: Option<chrono::DateTime<chrono::Utc>>,
        thinking_ended_at: Option<chrono::DateTime<chrono::Utc>>,
    },
    ToolStart {
        run_id: String,
        call: crate::types::ToolCall,
        at: chrono::DateTime<chrono::Utc>,
    },
    ToolDone {
        run_id: String,
        result: crate::types::ToolResult,
    },
}

/// How a run ended. `NeedsCompaction` stops a round whose window is full and
/// leaves the compaction to the caller; `Detached` keeps the caller's document
/// saying `answering` so a restart can resume it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentRunOutcome {
    Completed {
        usage: crate::types::Usage,
    },
    NeedsCompaction {
        usage: crate::types::Usage,
        /// Whether tool results now wait for a reply: after a compaction the
        /// workspace starts another run over the condensed history.
        answer_due: bool,
    },
    Cancelled,
    Detached,
    Failed {
        error: crate::types::BusError,
    },
}

/// One stateless compaction, on `ride-std::agent::compact`. The caller renders
/// the context a summary needs, byte for byte as the turn sends it, so the
/// compaction can reuse the prompt cache; it owns the history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentCompactRequest {
    pub run_id: String,
    pub session_id: String,
    pub provider: crate::types::ProviderConfig,
    pub model: crate::types::ModelConfig,
    /// The whole current context, system prompt first; images already resolved
    /// by the workspace's `media::prepare_prompts`.
    pub prompts: Vec<crate::types::Prompt>,
    /// How many non-system messages the summary replaces. The fast path sends
    /// everything to hit the cache; the overflow path keeps just this prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_message_count: Option<usize>,
    pub tools: Vec<crate::types::ToolSpec>,
    pub instructions: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
}

/// How a compaction ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentCompactOutcome {
    Compacted {
        summary: Vec<crate::types::ContentBlock>,
        usage: crate::types::Usage,
    },
    Cancelled,
    Detached,
    Failed {
        error: crate::types::BusError,
    },
}

/// Stop the `run` or `compact` named by `run_id`, on `ride-std::agent::cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCancelRequest {
    pub run_id: String,
}

/// The turn's configuration, resolved by the workspace and carried to the
/// runner: what model to stream from, with what tools, and how a compaction
/// folds. Kept as data so the workspace and the runner agree without either
/// owning the other's types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentConfigData {
    pub provider: crate::types::ProviderConfig,
    pub model: crate::types::ModelConfig,
    pub session: String,
    pub system_prompt: Option<String>,
    pub tool_specs: Vec<crate::types::ToolSpec>,
    pub compaction: crate::engine::CompactionConfig,
    /// Whether the model cannot see images and a placer should turn each into
    /// the note naming its file.
    pub places_images: bool,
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
