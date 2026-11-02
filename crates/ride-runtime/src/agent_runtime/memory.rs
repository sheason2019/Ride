//! Review a cited prompt directly from the existing history.
use super::{History, SenderInfo, State};
use crate::error::RideError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRead {
    pub record: Uuid,
    pub at: DateTime<Utc>,
    pub sender: Option<SenderInfo>,
    pub state: State,
    pub parent: Option<Uuid>,
    pub next: Option<Uuid>,
    /// Unicode character slice of the stored prompt's JSON. A partial slice
    /// may not itself be valid JSON; follow next_offset to continue.
    pub content: String,
    pub offset: usize,
    pub total_chars: usize,
    pub next_offset: Option<usize>,
}

impl History {
    /// Read a cited record, including history preceding compaction. Only
    /// records the conversation still holds can be reviewed.
    pub async fn memory_read(
        &self,
        record: Uuid,
        offset: usize,
        max_chars: usize,
    ) -> Result<MemoryRead, RideError> {
        let entries = self.entries().await;
        let at = entries
            .iter()
            .position(|entry| entry.id == record)
            .ok_or_else(|| self.unknown(record))?;
        let original = &entries[at];
        let text = serde_json::to_string(&original.prompt)?;
        let total_chars = text.chars().count();
        if offset > total_chars {
            return Err(RideError::Usage {
                usage: "memory: offset must not exceed total_chars".into(),
            });
        }
        let content: String = text
            .chars()
            .skip(offset)
            .take(max_chars.clamp(1, 8000))
            .collect();
        let end = offset + content.chars().count();
        Ok(MemoryRead {
            record,
            at: original.created_at,
            sender: original.sender.clone(),
            state: original.state,
            parent: entries[..at].last().map(|entry| entry.id),
            next: entries.get(at + 1).map(|entry| entry.id),
            content,
            offset,
            total_chars,
            next_offset: (end < total_chars).then_some(end),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Compaction, Prompt, Ride};
    use ride_ai::{ContentBlock, Role};

    fn text(body: &str) -> Vec<ContentBlock> {
        vec![ContentBlock::Text { text: body.into() }]
    }

    #[tokio::test]
    async fn review_reads_compacted_prompts_but_refuses_other_branches() {
        let ride = Ride::bare().await;
        let id = ride.create_agent("a", None, None, None).await.unwrap().id;
        let a = ride.agent(&id).await.unwrap();
        let original = a
            .history()
            .append(
                Uuid::now_v7(),
                None,
                Prompt::Provider(ride_ai::Prompt::new(
                    Role::User,
                    text("原始细节".repeat(100).as_str()),
                )),
            )
            .await
            .unwrap();
        let abandoned = a
            .history()
            .append(
                Uuid::now_v7(),
                None,
                Prompt::Provider(ride_ai::Prompt::new(Role::User, text("abandoned"))),
            )
            .await
            .unwrap();
        a.rewind(Some(original.id)).await.unwrap();
        let summary = a
            .history()
            .append(
                Uuid::now_v7(),
                None,
                Prompt::Compaction(Compaction {
                    content: text(&format!("Details [record:{}]", original.id)),
                }),
            )
            .await
            .unwrap();
        let mut content = String::new();
        let mut offset = 0;
        loop {
            let part = a
                .history()
                .memory_read(original.id, offset, 17)
                .await
                .unwrap();
            assert!(part.content.chars().count() <= 17);
            assert_eq!(part.next, Some(summary.id));
            content.push_str(&part.content);
            match part.next_offset {
                Some(next) => offset = next,
                None => break,
            }
        }
        assert_eq!(
            serde_json::from_str::<Prompt>(&content).unwrap(),
            original.prompt
        );
        assert!(
            a.history()
                .memory_read(abandoned.id, 0, 4000)
                .await
                .is_err()
        );
        let fork = ride
            .fork_agent(&id, Some(original.id), "fork")
            .await
            .unwrap();
        let fork = ride.agent(&fork.id).await.unwrap();
        assert!(
            fork.history()
                .memory_read(original.id, 0, 4000)
                .await
                .is_ok()
        );
        assert!(
            fork.history()
                .memory_read(summary.id, 0, 4000)
                .await
                .is_err()
        );
        let c = ride.create_narrator("c", None, None).await.unwrap();
        let c = ride.narrator(&c.id).await.unwrap();
        assert!(c.history().memory_read(original.id, 0, 4000).await.is_err());
        let own = c
            .history()
            .append(
                Uuid::now_v7(),
                None,
                Prompt::Provider(ride_ai::Prompt::new(Role::User, text("character"))),
            )
            .await
            .unwrap();
        assert!(c.history().memory_read(own.id, 0, 4000).await.is_ok());
    }
}
