//! A Story: the immutable authored archive its Narrator saves play.

use super::characters::Attachments;
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

/// A Story, kept in `stories/<id>/story.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// The script and outline. Empty while the Story is still a draft.
    pub description: Option<String>,
    /// Reference images the author attached to the script.
    #[serde(default)]
    pub attachments: Attachments,
    /// The agent that owns the draft; none for migrated Stories.
    pub created_by: Option<String>,
    pub created_at: DateTime<FixedOffset>,
    /// Set when the script is frozen and playable; none while it is a draft.
    pub published_at: Option<DateTime<FixedOffset>>,
}
