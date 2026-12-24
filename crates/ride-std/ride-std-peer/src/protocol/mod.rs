//! Peer-side protocol vocabulary: wire frames, agent status records, error
//! types, and re-exports over `ride:std-peer/view` and `ride:std-agent/events`.

pub mod status;
pub mod types_ext;
pub mod wire;

pub(crate) use crate::ride::std_agent::events::{
    AgentEvent, InboxEntry, RecordEntry as Record, Spent, State, Status as PersistStatus,
};
pub use crate::ride::std_peer::view::{
    AgentState, AgentView, ApiError as PeerApiError, BadgeTone, ChatPart, ChromeSlotItem,
    CommandAction, CommandScope, ContentPart, ConversationMove, ExternalError, FilePart,
    FoldedPart, ImageAttachment, ImageDimension, LiveState, MessageDraft, ModelView, NoticePart,
    PanelKeyBinding, PanelSlotRow, PeerError, PeerSnapshot, PromptRole, PromptStatus, PromptView,
    RowsMove, SlashCommand, SlotBadge, ThinkingPart, TokenMeter, ToolDisplayStyle, ToolPart,
    ToolSection, ToolStatus, VideoPart,
};

impl Record {
    pub(crate) fn extra(&self) -> types_ext::Extra {
        self.prompt.extra()
    }
}

impl PersistStatus {
    pub(crate) fn is_busy(&self) -> bool {
        matches!(self, Self::Answering | Self::Compacting)
    }

    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Answering => "answering",
            Self::Compacting => "compacting",
            Self::Interrupted => "interrupted",
            Self::Failed(_) => "failed",
        }
    }
}
