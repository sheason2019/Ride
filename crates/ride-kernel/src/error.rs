use std::error::Error;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("a loop is in flight")]
    Busy,

    #[error("the agent is closed")]
    Closed,

    #[error(transparent)]
    Provider(Box<dyn Error + Send + Sync>),

    #[error("the compaction summary came back empty")]
    EmptySummary,

    /// A tool result was given for a history that waits on none.
    #[error("the history owes no tool result")]
    NothingOwed,

    /// What a run is configured from could not be had.
    #[error("{0}")]
    Unconfigured(String),

    #[error("the store could not keep a change: {0}")]
    Unrecorded(String),

    #[error("the loop panicked")]
    Panicked,
}
