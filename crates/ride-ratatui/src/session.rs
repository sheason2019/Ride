use ride_daemon::agents::AgentInfo;
use ride_daemon::narrators::NarratorInfo;

/// The kind of an existing conversation. A new session always creates an
/// agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    Agent,
    Narrator,
}

impl SessionKind {
    pub fn is_narrator(self) -> bool {
        matches!(self, Self::Narrator)
    }
}

/// The current conversation, with its listing metadata kept in its own type.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionInfo {
    Agent(AgentInfo),
    Narrator(NarratorInfo),
}

impl SessionInfo {
    pub fn kind(&self) -> SessionKind {
        match self {
            Self::Agent(_) => SessionKind::Agent,
            Self::Narrator(_) => SessionKind::Narrator,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Agent(info) => &info.record.id,
            Self::Narrator(info) => &info.record.id,
        }
    }

    pub fn narrator_id(&self) -> Option<&str> {
        match self {
            Self::Narrator(info) => Some(&info.record.id),
            Self::Agent(_) => None,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Agent(info) => &info.record.name,
            Self::Narrator(info) => &info.record.name,
        }
    }

    pub fn model(&self) -> Option<&str> {
        match self {
            Self::Agent(info) => info.record.model.as_deref(),
            Self::Narrator(info) => info.record.model.as_deref(),
        }
    }

    /// Whether its run is in flight, as the listing says.
    pub fn busy(&self) -> bool {
        match self {
            Self::Agent(info) => info.busy,
            Self::Narrator(info) => info.busy,
        }
    }

    /// What the composer's badge says it is doing.
    pub fn state_label(&self) -> &'static str {
        match self {
            Self::Agent(info) => info.state_label(),
            Self::Narrator(info) => info.state_label(),
        }
    }

    pub fn status_label(&self) -> String {
        match self {
            Self::Agent(info) => info.status_label.clone(),
            Self::Narrator(info) => info.status_label.clone(),
        }
    }
}
