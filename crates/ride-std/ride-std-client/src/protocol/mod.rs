//! Client-side protocol vocabulary: wire frames, agent status records, error
//! types, and re-exports over `ride:std-client/view` and `ride:std-agent/events`.

pub mod api_error;
pub mod status;
pub mod types_ext;
pub mod wire;

pub(crate) use crate::ride::std_agent::events::{
    AgentEvent, InboxEntry, RecordEntry as Record, Spent, State, Status as PersistStatus,
};
pub use crate::ride::std_client::view::{
    AgentState, AgentView, ApiError as ClientApiError, BadgeTone, ChatPart, ChromeSlotItem,
    ClientError, ClientSnapshot, CommandAction, CommandScope, ContentPart, ConversationMove,
    ExternalError, FilePart, FoldedPart, I18nLabel, ImageAttachment, ImageDimension, LiveState,
    MessageDraft, ModelView, NoticePart, PanelKeyBinding, PanelSlotRow, PromptRole, PromptStatus,
    PromptView, RowsMove, SlashCommand, SlotBadge, ThinkingPart, TokenMeter, ToolDisplayStyle,
    ToolPart, ToolSection, ToolStatus, VideoPart,
};
pub use api_error::ApiError;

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
