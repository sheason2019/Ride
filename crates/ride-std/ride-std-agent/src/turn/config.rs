//! What a conversation's turns run with. The runtime resolves it once and
//! hands the pieces to the loop as a call. The system prompt is not among the
//! pieces: the loop asks for it itself.

use crate::engine::CompactionConfig;
use crate::ride::std_provider::types::{ModelConfig, ProviderConfig, ToolSpec};

/// What a turn runs with, resolved once by the driver and handed to the loop.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AgentConfigData {
    pub(crate) provider: ProviderConfig,
    pub(crate) model: ModelConfig,
    pub(crate) session: String,
    pub(crate) tool_specs: Vec<ToolSpec>,
    pub(crate) compaction: CompactionConfig,
    /// Whether the model cannot see images and a placer should turn each into
    /// the note naming its file.
    pub(crate) places_images: bool,
    pub(crate) subagent: bool,
}
