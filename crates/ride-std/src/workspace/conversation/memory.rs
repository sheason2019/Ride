//! Review a cited prompt directly from the existing history.
use super::{History, SenderInfo, State};
use crate::workspace::error::RideError;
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
        let entries = self.entries();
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
