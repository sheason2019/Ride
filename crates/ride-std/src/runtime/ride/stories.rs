//! Story archives: a draft its author writes, then an immutable artifact its
//! Narrator saves play. Each is a directory with `story.json` in it.

use super::Ride;
use super::characters::clean;
use crate::runtime::error::RideError;
use crate::runtime::store::{
    STORY,
    model::{agents, characters::Attachments, stories},
};
use chrono::Utc;
use uuid::Uuid;

impl Ride {
    /// The Story `id` names, published or still a draft.
    pub async fn story_record(&self, id: &str) -> Result<stories::Model, RideError> {
        self.store
            .read(&self.store.story(id).join(STORY))
            .await?
            .ok_or_else(|| RideError::UnknownStory { id: id.into() })
    }

    /// The published Stories, newest first: the archive a client lists.
    pub async fn stories(&self) -> Result<Vec<stories::Model>, RideError> {
        let mut stories = Vec::new();
        for dir in self.store.dirs(&self.store.stories()).await? {
            if let Some(story) = self.store.read::<stories::Model>(&dir.join(STORY)).await? {
                if story.published_at.is_some() {
                    stories.push(story);
                }
            }
        }
        stories.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        Ok(stories)
    }

    /// Deletes a Story archive with every Narrator save it holds.
    pub async fn delete_story(&self, id: &str) -> Result<String, RideError> {
        self.story_record(id).await?;
        let saves: Vec<String> = self
            .all_agents()
            .await?
            .into_iter()
            .filter(|agent| agent.role == agents::NARRATOR_ROLE)
            .filter(|agent| agent.story_id.as_deref() == Some(id))
            .map(|narrator| narrator.id)
            .collect();
        for narrator in saves {
            self.delete_narrator(&narrator).await?;
        }
        self.store.remove_dir(&self.store.story(id)).await?;
        let _ = self.story_changes.send(id.into());
        Ok(id.into())
    }

    /// The newest draft `author` owns, if any.
    pub async fn current_story_draft(
        &self,
        author: &str,
    ) -> Result<Option<stories::Model>, RideError> {
        let mut newest: Option<stories::Model> = None;
        for dir in self.store.dirs(&self.store.stories()).await? {
            let Some(story): Option<stories::Model> = self.store.read(&dir.join(STORY)).await?
            else {
                continue;
            };
            if story.created_by.as_deref() != Some(author) || story.published_at.is_some() {
                continue;
            }
            let later = newest.as_ref().is_none_or(|newest| {
                (story.created_at, &story.id) > (newest.created_at, &newest.id)
            });
            if later {
                newest = Some(story);
            }
        }
        Ok(newest)
    }

    pub async fn create_story_draft(
        &self,
        author: &str,
        name: &str,
        description: Option<&str>,
        attachments: Attachments,
    ) -> Result<stories::Model, RideError> {
        self.insert_story(name, description, attachments, Some(author), false)
            .await
    }

    /// Updates a draft its author still owns. A published Story never changes.
    pub async fn update_story_draft(
        &self,
        id: &str,
        author: &str,
        name: Option<&str>,
        description: Option<&str>,
        add_attachments: Vec<String>,
    ) -> Result<stories::Model, RideError> {
        let record = self.story_record(id).await?;
        if record.published_at.is_some() {
            return Err(RideError::Usage {
                usage: "the Story is published and cannot change".into(),
            });
        }
        if record.created_by.as_deref() != Some(author) {
            return Err(RideError::Usage {
                usage: "only the agent that wrote this draft can change it".into(),
            });
        }
        let name = name.map(str::trim).filter(|name| !name.is_empty());
        let mut updated = record.clone();
        if let Some(name) = name {
            updated.name = name.to_string();
        }
        if let Some(description) = description {
            updated.description = clean(Some(description));
        }
        for url in add_attachments {
            if !updated.attachments.0.contains(&url) {
                updated.attachments.0.push(url);
            }
        }
        self.store
            .write(&self.store.story(id).join(STORY), &updated)
            .await?;
        Ok(updated)
    }

    /// Freezes a draft. A published Story is returned as it is.
    pub async fn publish_story(&self, id: &str, author: &str) -> Result<stories::Model, RideError> {
        let record = self.story_record(id).await?;
        if record.published_at.is_some() {
            return Ok(record);
        }
        if record.created_by.as_deref() != Some(author) {
            return Err(RideError::Usage {
                usage: "only the agent that wrote this draft can publish it".into(),
            });
        }
        if record
            .description
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            return Err(RideError::Usage {
                usage: "a Story needs a description before it can be published".into(),
            });
        }
        let mut record = record;
        record.published_at = Some(Utc::now().fixed_offset());
        self.store
            .write(&self.store.story(id).join(STORY), &record)
            .await?;
        let _ = self.story_changes.send(id.into());
        Ok(record)
    }

    pub(super) async fn insert_story(
        &self,
        name: &str,
        description: Option<&str>,
        attachments: Attachments,
        created_by: Option<&str>,
        published: bool,
    ) -> Result<stories::Model, RideError> {
        let now = Utc::now().fixed_offset();
        let record = stories::Model {
            id: Uuid::new_v4().to_string(),
            name: name.trim().into(),
            description: clean(description),
            attachments,
            created_by: created_by.map(str::to_string),
            created_at: now,
            published_at: published.then_some(now),
        };
        self.store
            .write(&self.store.story(&record.id).join(STORY), &record)
            .await?;
        Ok(record)
    }
}
