//! Character cards owned by a Narrator save. The Narrator changes the cast;
//! every change is journaled, so the cards are the replay of the journal and
//! a branch rewind can rebuild them at an earlier state.

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

/// Reference images a card or a script carries.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Attachments(pub Vec<String>);

/// A card belongs to one Narrator save, and is derived from its journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub created_at: DateTime<FixedOffset>,
    pub persona: Option<String>,
    pub avatar: Option<String>,
    #[serde(default)]
    pub attachments: Attachments,
    pub narrator_id: Option<String>,
    pub position: i32,
}
