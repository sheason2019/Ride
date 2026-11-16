//! An ordinary agent's self: the persona it writes for itself, and the public
//! profile beside it. The persona lives in the agent's conversation document,
//! so a rewind drops what a discarded answer wrote and a fork carries only the
//! state its new conversation can reach.
//!
//! It is read and written through the agent's resident runtime, the one
//! holder of that document. A self-state write used to open a second
//! document of its own and append to the updates log, which the runtime
//! never imported — its next snapshot folded the log away and took the write
//! with it. One document, held by one runtime, keeps the write where every
//! persist, rewind and fork looks.

use super::Ride;
use crate::workspace::conversation::AgentRuntime;
use crate::workspace::error::RideError;
use crate::workspace::store::{AGENT, model::agents};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// The longest persona an agent may write; it is counted in Unicode
/// characters, and what is injected every turn stays bounded.
pub(crate) const PERSONA_CHARS: usize = 4000;

/// What an ordinary agent's self is now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSelf {
    pub agent_id: String,
    pub name: String,
    /// The public work description shown beside the agent's name.
    #[serde(default)]
    pub description: Option<String>,
    /// The portrait in this agent's media directory, as an `asset:` handle.
    /// A profile field, not part of the branch-scoped self state.
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub persona: Option<PersonaState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonaState {
    pub text: String,
    pub updated_at: DateTime<Utc>,
}

impl Ride {
    /// The self of ordinary, top-level agent `id`; a sub-agent has none.
    /// Read from the runtime's document — the one document the
    /// self is written through — so what a write left is what this reads.
    pub async fn agent_self(&self, id: &str) -> Result<AgentSelf, RideError> {
        let record = self.self_agent(id).await?;
        let runtime = self.agent(&record.id).await?;
        Ok(Self::self_of(&runtime, &record))
    }

    /// The self as the runtime's document holds it. One document for reading
    /// and writing keeps the two from disagreeing about what the agent keeps.
    fn self_of(runtime: &AgentRuntime, record: &agents::Model) -> AgentSelf {
        let history = runtime.history();
        AgentSelf {
            agent_id: record.id.clone(),
            name: record.name.clone(),
            description: record.description.clone(),
            avatar: record.avatar.clone(),
            persona: history.persona(),
        }
    }

    /// Sets the portrait shown for ordinary agent `id`. It is an `asset:`
    /// handle under the agent's own media directory; a profile field, so it
    /// does not follow a rewind.
    pub async fn set_avatar(&self, id: &str, avatar: &str) -> Result<String, RideError> {
        let record = self.self_agent(id).await?;
        let avatar = avatar.trim();
        let Some(relative) = avatar.strip_prefix("asset:") else {
            return Err(RideError::Usage {
                usage: "an avatar must be an `asset:<path>` handle".into(),
            });
        };
        if relative.trim().is_empty() {
            return Err(RideError::Usage {
                usage: "an avatar needs a path".into(),
            });
        }
        let owner = self.media_owner(id).await?;
        let path = self.media_path(&owner, relative).await?;
        std::fs::metadata(&path).map_err(|err| RideError::Usage {
            usage: format!("{avatar}: {err}"),
        })?;
        let home = self.agent_home(&record.id).await?;
        self.store
            .modify(&home.join(AGENT), |record: &mut agents::Model| {
                record.avatar = Some(avatar.to_string());
                Ok(())
            })
            .await?
            .ok_or_else(|| RideError::UnknownAgent { id: id.to_string() })?;
        let _ = self.changes.send(id.to_string());
        Ok(avatar.to_string())
    }

    /// Writes a complete persona as the current self-design.
    pub async fn set_persona(&self, id: &str, text: &str) -> Result<PersonaState, RideError> {
        self.self_agent(id).await?;
        let text = clean(text, "persona")?;
        if text.chars().count() > PERSONA_CHARS {
            return Err(RideError::Usage {
                usage: format!("persona must be at most {PERSONA_CHARS} characters"),
            });
        }
        let state = PersonaState {
            text,
            updated_at: Utc::now(),
        };
        // Nothing is broadcast: a listing reads the agent's row and what its
        // run is doing, and a persona is neither. A subscription on the
        // document is what hears of this one, and the screen that shows a
        // persona is the one holding that document.
        self.agent(id).await?.history().set_persona(&state).await?;
        Ok(state)
    }

    async fn self_agent(&self, id: &str) -> Result<agents::Model, RideError> {
        let record = self.agent_record(id).await?;
        if record.parent_id.is_some() {
            return Err(RideError::Usage {
                usage: "self state belongs to a top-level, ordinary agent".into(),
            });
        }
        Ok(record)
    }
}

fn clean(value: &str, name: &str) -> Result<String, RideError> {
    let value = value.trim();
    if value.is_empty() {
        Err(RideError::Usage {
            usage: format!("{name} cannot be empty"),
        })
    } else {
        Ok(value.to_string())
    }
}
