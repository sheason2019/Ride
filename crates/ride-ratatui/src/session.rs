use ride_std_types::view::AgentView;

/// The current conversation, with its listing metadata kept in its own type.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo(pub AgentView);

impl SessionInfo {
    pub fn id(&self) -> &str {
        &self.0.id
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn model(&self) -> Option<&str> {
        self.0.model.as_deref()
    }

    /// Whether its run is in flight, as the listing says.
    pub fn busy(&self) -> bool {
        self.0.is_busy()
    }

    /// What the composer's badge says it is doing.
    pub fn state_label(&self) -> &str {
        self.0.state_label()
    }

    pub fn status_label(&self) -> String {
        self.0.status_label().to_string()
    }
}

impl std::ops::Deref for SessionInfo {
    type Target = AgentView;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
