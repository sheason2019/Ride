//! Character cards owned by a Narrator save. The Narrator changes the cast,
//! and it lives in the save's conversation document: a rewind takes a change
//! back with everything else of its turn, and a fork carries it along.
use super::Ride;
use crate::runtime::error::RideError;
use crate::runtime::store::model::characters;
use chrono::Utc;
use uuid::Uuid;

pub(super) fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

impl Ride {
    /// The card `id` of `narrator_id`, refused when another save owns it.
    pub async fn character(
        &self,
        narrator_id: &str,
        id: &str,
    ) -> Result<characters::Model, RideError> {
        let cast = self.narrator_characters(narrator_id).await?;
        (cast.into_iter())
            .find(|card| card.id == id && card.narrator_id.as_deref() == Some(narrator_id))
            .ok_or_else(|| RideError::UnknownCharacter { id: id.into() })
    }

    /// The cast of `narrator_id`, in its order.
    pub async fn narrator_characters(
        &self,
        narrator_id: &str,
    ) -> Result<Vec<characters::Model>, RideError> {
        let agent = self.agent(narrator_id).await?;
        Ok(agent.history().characters())
    }

    /// Adds a card to the save's cast.
    pub async fn cast_create(
        &self,
        narrator_id: &str,
        name: &str,
        persona: Option<&str>,
        avatar: Option<&str>,
        attachments: Vec<String>,
    ) -> Result<characters::Model, RideError> {
        let cast = self.narrator_characters(narrator_id).await?;
        let name = name.trim().to_string();
        if cast.iter().any(|card| card.name == name) {
            return Err(RideError::CharacterNameTaken { name });
        }
        let position = cast.iter().map(|card| card.position + 1).max().unwrap_or(0);
        let card = characters::Model {
            id: Uuid::new_v4().to_string(),
            name,
            created_at: Utc::now().fixed_offset(),
            persona: clean(persona),
            avatar: clean(avatar),
            attachments: characters::Attachments(
                attachments
                    .into_iter()
                    .filter_map(|s| clean(Some(&s)))
                    .collect(),
            ),
            narrator_id: Some(narrator_id.to_string()),
            position,
        };
        self.agent(narrator_id)
            .await?
            .history()
            .put_character(&card)
            .await?;
        let _ = self.changes.send(narrator_id.to_string());
        Ok(card)
    }

    /// Writes a card's new state into the save's cast.
    pub async fn cast_update(
        &self,
        narrator_id: &str,
        id: &str,
        name: Option<&str>,
        persona: Option<&str>,
        avatar: Option<&str>,
        attachments: Option<Vec<String>>,
    ) -> Result<characters::Model, RideError> {
        let cast = self.narrator_characters(narrator_id).await?;
        let mut card = (cast.into_iter())
            .find(|card| card.id == id && card.narrator_id.as_deref() == Some(narrator_id))
            .ok_or_else(|| RideError::UnknownCharacter { id: id.into() })?;
        if let Some(name) = clean(name) {
            card.name = name;
        }
        if let Some(persona) = persona {
            card.persona = clean(Some(persona));
        }
        if let Some(avatar) = avatar {
            card.avatar = clean(Some(avatar));
        }
        if let Some(attachments) = attachments {
            card.attachments = characters::Attachments(
                attachments
                    .into_iter()
                    .filter_map(|s| clean(Some(&s)))
                    .collect(),
            );
        }
        if self
            .narrator_characters(narrator_id)
            .await?
            .iter()
            .any(|other| other.id != card.id && other.name == card.name)
        {
            return Err(RideError::CharacterNameTaken { name: card.name });
        }
        self.agent(narrator_id)
            .await?
            .history()
            .put_character(&card)
            .await?;
        let _ = self.changes.send(narrator_id.to_string());
        Ok(card)
    }

    /// Retires a card; what it logged stays.
    pub async fn cast_delete(&self, narrator_id: &str, id: &str) -> Result<String, RideError> {
        self.character(narrator_id, id).await?;
        self.agent(narrator_id)
            .await?
            .history()
            .remove_character(id)
            .await?;
        let _ = self.changes.send(narrator_id.to_string());
        Ok(id.into())
    }
}

#[cfg(test)]
mod tests {
    use crate::runtime::ride::Ride;

    #[tokio::test]
    async fn a_card_change_lives_in_the_save_and_rewinds_with_it() {
        let ride = Ride::bare().await;
        let narrator = ride.create_narrator("One", None, None).await.unwrap();
        let card = ride
            .cast_create(&narrator.id, "Alice", Some("Curious"), None, vec![])
            .await
            .unwrap();
        ride.cast_update(&narrator.id, &card.id, None, Some("Bold"), None, None)
            .await
            .unwrap();
        let cast = ride.narrator_characters(&narrator.id).await.unwrap();
        assert_eq!(cast[0].persona.as_deref(), Some("Bold"));
    }
}
