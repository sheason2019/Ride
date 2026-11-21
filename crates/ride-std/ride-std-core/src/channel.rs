//! What crosses a module boundary: the envelope every channel carries, and
//! the protocol DTOs of the provider and tool callbacks that move between
//! the modules a `ride-std` split produces.
//!
//! The envelope is the one shape any two modules agree on, whatever they
//! carry inside it: a payload, or the [`BusError`](crate::types::BusError)
//! that replaces it when the far side refused. Everything else here is
//! protocol data — typed records that ride inside an envelope's payload.
//! Their consumers arrive with the phases that actually split the provider
//! and tool surfaces into separate wasm modules; the shapes land now so the
//! split does not invent two of them.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::{
    BusError, ModelConfig, Prompt, PromptDelta, ProviderConfig, ToolOutputDelta, ToolSpec,
};

/// One cross-module channel message: what was asked or answered, or the
/// error that replaces it.
///
/// A reply is never both: an error carries no payload, the way a `Result`
/// carries one variant. Serialization is JSON end to end — the same encoding
/// the guest slice channels already put on the wire — so an envelope round
/// trips through bytes, a WIT `stream<string>`, or a host call unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<BusError>,
}

impl Envelope {
    /// A reply that carries `value`.
    pub fn ok(value: Value) -> Self {
        Self {
            payload: Some(value),
            error: None,
        }
    }

    /// A reply that refuses with `error`.
    pub fn refused(error: BusError) -> Self {
        Self {
            payload: None,
            error: Some(error),
        }
    }

    /// Whichever side of the result the call landed on.
    pub fn of(result: Result<Value, BusError>) -> Self {
        match result {
            Ok(value) => Self::ok(value),
            Err(error) => Self::refused(error),
        }
    }

    /// Serialize a typed request or reply into a fresh envelope. A value that
    /// cannot serialize is an internal error — the caller's own type is at
    /// fault, not the far side.
    pub fn carrying<T: Serialize>(value: &T) -> Result<Self, BusError> {
        let payload =
            serde_json::to_value(value).map_err(|err| BusError::internal(err.to_string()))?;
        Ok(Self::ok(payload))
    }

    /// The wire bytes of this envelope.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(self).map_err(|err| err.to_string())
    }

    /// An envelope read back off the wire.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        serde_json::from_slice(bytes).map_err(|err| err.to_string())
    }

    /// The typed reply, or the error that replaced it. A payload that does
    /// not parse into `T` is an invalid reply, not a refused call: the far
    /// side wrote bytes its own type cannot produce.
    pub fn into_result<T: DeserializeOwned>(self) -> Result<T, BusError> {
        let payload = match self.payload {
            Some(payload) => payload,
            None => {
                return Err(self.error.unwrap_or_else(|| {
                    BusError::internal("envelope carried neither payload nor error")
                }));
            }
        };
        serde_json::from_value(payload)
            .map_err(|err| BusError::new("invalid_request", err.to_string()))
    }
}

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
pub struct MachineExecHttp {
    pub task_id: String,
    pub lines: Vec<String>,
    pub tail: Option<String>,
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

// ---- The agent module's protocol (Phase 3) ----
//
// The run loop lives in the agent module; the history, its events, and the
// workspace documents stay with the workspace. Every touch between them is
// one of the frames below, JSON over the bus, one request per emit — the
// machine split's wire discipline. Channel names travel beside the types:
//
// * `ride-std::agent::boot` (agent listens) — one conversation's open; the
//   workspace fills the seed and spawns the serve task on the agent side.
// * `ride-std::agent::send` / `interrupt` / `close` / `retain-inbox` /
//   `inspect` (agent listens) — the conversation's commands, each answered.
//   A compaction is a `send` whose ask is `Ask::Compaction`.
// * `ride-std::agent::config` (workspace listens) — the turn's configuration,
//   resolved on the workspace side (the model, the tools, the provider
//   endpoint) and carried back as data.
// * `ride-std::agent::history` (workspace listens) — one change to the
//   history; the workspace writes the store and answers.
// * `ride-std::agent::event` (workspace listens) — one live event of the run
//   (deltas, thinking marks, status); delivered, never answered.
// * `ride-std::agent::image-resolve` / `image-place` (workspace listens) —
//   the image work a request needs, done where the files are.

use crate::engine::{Ask, BootMode, ChangeRecord, CompactionConfig, Entry, Event, SenderInfo};
use crate::types::ImageSource;
use uuid::Uuid;

/// What a conversation's open carries to the agent module: the seed the
/// workspace read from the store, and how the boot stands over a run the
/// document left writing — untouched for a reader, settled or recovered for
/// the one owner that reads an abandoned run as its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentBootRequest {
    pub agent_id: String,
    pub seed: Vec<Entry<SenderInfo>>,
    pub boot_mode: BootMode,
}

/// What a boot answers with: what went on over the run it repaired, for the
/// workspace to schedule once the repair is on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentBootReply {
    pub recovery: crate::engine::RecoveryAction,
}

/// One turn asked of an agent, on `ride-std::agent::send`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSendRequest {
    pub agent_id: String,
    pub ask: Ask<SenderInfo>,
    /// The id an inbox turn already has; none for a turn asked now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_id: Option<Uuid>,
    /// A notice about work done elsewhere: it never wakes an agent the user
    /// stopped.
    #[serde(default)]
    pub notification: bool,
}

/// What a send answers with: the id the turn goes by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSendReply {
    pub id: Uuid,
}

/// The stop of a run in flight, on `ride-std::agent::interrupt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInterruptRequest {
    pub agent_id: String,
}

/// What an interrupt answers with: whether a run was in flight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInterruptReply {
    pub running: bool,
}

/// The end of a conversation's agent, on `ride-std::agent::close`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCloseRequest {
    pub agent_id: String,
}

/// The empty reply a close answers with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAck {}

/// Drops the inbox turns `keep` does not name, on
/// `ride-std::agent::retain-inbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRetainInboxRequest {
    pub agent_id: String,
    pub keep: Vec<Uuid>,
}

/// What an inspect asks of a run in flight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum AgentInspect {
    /// What the provider last counted of the answer being written.
    WritingUsage,
    /// When the history's last entry stands.
    LastEntryAt,
}

/// One inspect, on `ride-std::agent::inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInspectRequest {
    pub agent_id: String,
    pub what: AgentInspect,
}

/// What a writing-usage inspect answers with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentWritingUsageReply {
    pub usage: Option<crate::types::Usage>,
}

/// What a last-entry inspect answers with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLastEntryAtReply {
    pub at: Option<chrono::DateTime<chrono::Utc>>,
}

/// One change to the history, on `ride-std::agent::history`: the workspace
/// keeps it in the store and answers — a change the store refused is a
/// change the run hears of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentHistoryNotice {
    pub agent_id: String,
    pub change: ChangeRecord<SenderInfo>,
}

/// One live event of a run, on `ride-std::agent::event`: delivered to the
/// workspace, which fans it out to its own watchers. Never answered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentEventNotice {
    pub agent_id: String,
    pub event: Event,
}

/// What the agent module asks of the workspace at a run's configure step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfigRequest {
    pub agent_id: String,
}

/// The turn's configuration, as data: what the run needs to stream, and
/// what it streams with. The provider module stays with the agent crate —
/// the endpoint travels, the HTTP does not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentConfigData {
    pub provider: crate::types::ProviderConfig,
    pub model: crate::types::ModelConfig,
    pub session: String,
    pub system_prompt: Option<String>,
    pub tool_specs: Vec<crate::types::ToolSpec>,
    pub compaction: CompactionConfig,
    /// Whether the model cannot see images and a placer should turn each
    /// into the note naming its file.
    pub places_images: bool,
}

/// One image a request carries, named by URL, for the workspace to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentImageResolveRequest {
    pub agent_id: String,
    pub url: String,
}

/// What an image resolve answers with: what the URL names, or none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentImageResolved {
    pub source: Option<ImageSource>,
}

/// One image a model that cannot see becomes a note about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentImagePlaceRequest {
    pub agent_id: String,
    pub url: String,
}

/// What an image place answers with: where the file is kept, or none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentImagePlaced {
    pub path: Option<String>,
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
}
