//! Narrator saves: Agents with a Story and a playthrough, and the cast and
//! logs a save owns. Each save is an agent directory: its row, and the
//! conversation its cast and logs live in.
use super::{Ride, characters::clean};
use crate::agent_runtime::AgentRuntime;
use crate::error::RideError;
use crate::store::{AGENT, model::agents};
use chrono::Utc;
use std::sync::Arc;
use uuid::Uuid;

/// What a fork takes from its source: the branches reachable from its head,
/// the point in time to cut at, and whether the state before the first answer
/// comes along.
impl Ride {
    /// The Narrator agent `id`.
    pub async fn narrator(&self, id: &str) -> Result<Arc<AgentRuntime>, RideError> {
        let runtime = self.agent(id).await.map_err(|err| match err {
            RideError::UnknownAgent { .. } => RideError::UnknownNarrator { id: id.into() },
            err => err,
        })?;
        if !runtime.record().await?.is_narrator() {
            return Err(RideError::UnknownNarrator { id: id.into() });
        }
        Ok(runtime)
    }

    /// The runtime `id` names: any agent, Narrators included.
    pub async fn runtime(&self, id: &str) -> Result<Arc<AgentRuntime>, RideError> {
        self.agent(id).await
    }

    /// Every Narrator save, by name.
    pub async fn narrators(&self) -> Result<Vec<agents::Model>, RideError> {
        let mut narrators: Vec<agents::Model> = self
            .all_agents()
            .await?
            .into_iter()
            .filter(|agent| agent.role == agents::NARRATOR_ROLE)
            .collect();
        narrators.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(narrators)
    }

    /// What is written about Narrator `id`, without opening its runtime.
    pub async fn narrator_record(&self, id: &str) -> Result<agents::Model, RideError> {
        let record = self.agent_record(id).await.map_err(|err| match err {
            RideError::UnknownAgent { .. } => RideError::UnknownNarrator { id: id.into() },
            err => err,
        })?;
        if !record.is_narrator() {
            return Err(RideError::UnknownNarrator { id: id.into() });
        }
        Ok(record)
    }

    /// A Narrator save over a fresh Story archive, for tests that do not
    /// author one.
    #[cfg(test)]
    pub(crate) async fn create_narrator(
        &self,
        name: &str,
        model: Option<&str>,
        description: Option<&str>,
    ) -> Result<agents::Model, RideError> {
        let story = self
            .insert_story(
                name,
                description,
                crate::store::model::characters::Attachments::default(),
                None,
                true,
            )
            .await?;
        self.start_narrator(&story.id, model).await
    }

    /// Starts a Narrator save over a published Story.
    pub async fn start_narrator(
        &self,
        story_id: &str,
        model: Option<&str>,
    ) -> Result<agents::Model, RideError> {
        let story = self.story_record(story_id).await?;
        if story.published_at.is_none() {
            return Err(RideError::Usage {
                usage: "the Story is still a draft".into(),
            });
        }
        let model = model
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_string)
            .or_else(|| self.settings.config().default_model().map(str::to_string));
        self.insert_narrator(&story.name, model.as_deref(), None, story_id)
            .await
    }

    /// A new Story, or a fork: `copy` names the source, whose conversation —
    /// its records, its log and its cast — is copied up to the head.
    async fn insert_narrator(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
        story_id: &str,
    ) -> Result<agents::Model, RideError> {
        self.settings.check_model(model)?;
        let effort = self.settings.check_effort(model, effort).ok().flatten();
        let _naming = self.store.naming().await;
        let id = Uuid::new_v4().to_string();
        let mut name = name.trim().to_string();
        if self.agent_named(&name).await?.is_some() {
            name = format!("{name} · {}", &id[..8]);
        }
        let record = agents::Model {
            id: id.clone(),
            name,
            model: clean(model),
            effort: effort.map(|effort| effort.name().to_string()),
            created_at: Utc::now().fixed_offset(),
            parent_id: None,
            description: None,
            avatar: None,
            role: agents::NARRATOR_ROLE.to_string(),
            story_id: Some(story_id.to_string()),
            archived: false,
        };
        let home = self.store.save(story_id, &id);
        self.store.write(&home.join(AGENT), &record).await?;
        let _ = home;
        let _ = self.changes.send(record.id.clone());
        Ok(record)
    }

    pub async fn delete_narrator(&self, id: &str) -> Result<String, RideError> {
        // One at a time with an open of the same save: nothing is made again
        // for a directory on its way out.
        let one = self.one_at_a_time(id).await;
        let deleted = async {
            let narrator = self.runtimes.lock().await.remove(id);
            if let Some(runtime) = narrator {
                runtime.stop().await;
            }
            match self.narrator_record(id).await {
                Ok(_) => {}
                Err(RideError::UnknownNarrator { .. }) => {
                    return Err(RideError::UnknownNarrator { id: id.into() });
                }
                Err(err) => return Err(err),
            }
            // The workers a Narrator made belong to this Story.
            for worker in self
                .all_agents()
                .await?
                .into_iter()
                .filter(|agent| agent.parent_id.as_deref() == Some(id))
            {
                self.delete_agent(&worker.id).await?;
            }
            self.remove_agent_files(id).await;
            let _ = self.changes.send(id.into());
            Ok(id.into())
        }
        .await;
        drop(one);
        if let Ok(mut openings) = self.openings.try_lock() {
            openings.remove(id);
        }
        deleted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Prompt, SenderInfo};
    use ride_ai::{ContentBlock, Role};

    #[tokio::test]
    async fn each_narrator_owns_its_cast_and_keeps_it_apart() {
        let ride = Ride::bare().await;
        let one = ride
            .create_narrator("One", None, Some("A mystery"))
            .await
            .unwrap();
        let two = ride.create_narrator("Two", None, None).await.unwrap();
        let a = ride
            .create_character(&one.id, "Alice", Some("Curious"), vec!["ref".into()])
            .await
            .unwrap();
        let b = ride
            .create_character(&one.id, "Bob", None, vec![])
            .await
            .unwrap();
        let other = ride
            .create_character(&two.id, "Alice", Some("Wary"), vec![])
            .await
            .unwrap();
        assert_ne!(a.id, other.id, "the same name in two stories is two cards");
        assert_eq!(
            ride.narrator_characters(&one.id)
                .await
                .unwrap()
                .iter()
                .map(|c| &c.id)
                .collect::<Vec<_>>(),
            [&a.id, &b.id]
        );
        ride.update_character(&one.id, &a.id, None, Some("Thoughtful"), None)
            .await
            .unwrap();
        assert_eq!(
            ride.narrator_characters(&two.id).await.unwrap()[0]
                .persona
                .as_deref(),
            Some("Wary")
        );
        ride.delete_narrator(&one.id).await.unwrap();
        assert!(
            ride.character(&one.id, &a.id).await.is_err(),
            "the cast goes with its story"
        );
        assert_eq!(ride.narrator_characters(&two.id).await.unwrap().len(), 1);
        ride.delete_character(&two.id, &other.id).await.unwrap();
        assert!(ride.narrator(&two.id).await.is_ok());
    }

    #[tokio::test]
    async fn the_narrator_history_is_what_the_conversation_holds() {
        let ride = Ride::bare().await;
        let story = ride
            .create_narrator("One", None, Some("A mystery"))
            .await
            .unwrap();
        let narrator = ride.narrator(&story.id).await.unwrap();
        let spoken = Uuid::new_v4();
        narrator
            .history()
            .append(
                spoken,
                None::<SenderInfo>,
                Prompt::Provider(ride_ai::Prompt::new(
                    Role::User,
                    vec![ContentBlock::Text {
                        text: "Start".into(),
                    }],
                )),
            )
            .await
            .unwrap();
        assert_eq!(
            narrator
                .history()
                .entries()
                .await
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            [spoken]
        );
    }

    #[tokio::test]
    async fn a_character_cannot_be_read_through_another_narrator() {
        let ride = Ride::bare().await;
        let one = ride.create_narrator("One", None, None).await.unwrap();
        let two = ride.create_narrator("Two", None, None).await.unwrap();
        let card = ride
            .create_character(&one.id, "Alice", None, vec![])
            .await
            .unwrap();
        assert!(ride.character(&two.id, &card.id).await.is_err());
        assert!(
            ride.update_character(&two.id, &card.id, Some("Mallory"), None, None)
                .await
                .is_err()
        );
        assert!(ride.delete_character(&two.id, &card.id).await.is_err());
    }

    #[tokio::test]
    async fn play_sessions_share_one_published_story() {
        let ride = Ride::bare().await;
        let draft = ride
            .create_story_draft("author", "Ashfall", Some("A mystery"), Default::default())
            .await
            .unwrap();
        assert!(
            ride.start_narrator(&draft.id, None).await.is_err(),
            "a draft is not playable"
        );
        let story = ride.publish_story(&draft.id, "author").await.unwrap();
        assert!(story.published_at.is_some());
        assert!(
            ride.update_story_draft(&story.id, "author", Some("Changed"), None, vec![])
                .await
                .is_err(),
            "a published Story never changes"
        );
        let one = ride.start_narrator(&story.id, None).await.unwrap();
        let two = ride.start_narrator(&story.id, None).await.unwrap();
        assert_eq!(one.story_id.as_deref(), Some(story.id.as_str()));
        assert_eq!(two.story_id, one.story_id);
        assert_ne!(one.id, two.id);
        assert_eq!(
            ride.story_record(one.story_id.as_deref().unwrap())
                .await
                .unwrap()
                .description
                .as_deref(),
            Some("A mystery")
        );
    }
}
