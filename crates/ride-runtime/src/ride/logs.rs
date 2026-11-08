//! A Narrator save's logs: plot-level entries and per-character developments.
//! They are an index the threads query, never part of a system prompt. They
//! live in the save's conversation document, so they rewind and fork with it.

use super::Ride;
use crate::error::RideError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// 这条记录属于哪种类型。传输值保持 snake_case。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogKind {
    Choice,
    Beat,
    Fact,
    State,
    Note,
}

impl LogKind {
    /// Every kind, in menu order.
    pub const ALL: [Self; 5] = [
        Self::Choice,
        Self::Beat,
        Self::Fact,
        Self::State,
        Self::Note,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Choice => "choice",
            Self::Beat => "beat",
            Self::Fact => "fact",
            Self::State => "state",
            Self::Note => "note",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "choice" => Self::Choice,
            "beat" => Self::Beat,
            "fact" => Self::Fact,
            "state" => Self::State,
            "note" => Self::Note,
            _ => return None,
        })
    }
}

/// Who wrote the entry. The UI may show it; the model only sees the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSource {
    Choice,
    Narrator,
    User,
}

impl LogSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Choice => "choice",
            Self::Narrator => "narrator",
            Self::User => "user",
        }
    }
}

/// Which log to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogScope {
    Story,
    Character(String),
    /// Both, merged by id. The GUI's combined timeline uses this; the AI
    /// tools use Story or Character only.
    All,
}

impl LogScope {
    /// The scope `name` spells; `character` names it when the scope is one.
    pub fn parse(name: &str, character: Option<&str>) -> Option<Self> {
        Some(match name {
            "all" => Self::All,
            "story" => Self::Story,
            "character" => Self::Character(
                character
                    .filter(|character| !character.is_empty())?
                    .to_string(),
            ),
            _ => return None,
        })
    }

    /// The kinds an entry of this scope may have: a character's log never
    /// records a player choice.
    pub fn kinds(&self) -> Vec<LogKind> {
        kinds_of(matches!(self, Self::Character(_)))
    }

    /// The kinds an entry of the named scope may have, without naming whose.
    pub fn kinds_for(name: &str) -> Option<Vec<LogKind>> {
        Some(match name {
            "all" | "story" => kinds_of(false),
            "character" => kinds_of(true),
            _ => return None,
        })
    }
}

fn kinds_of(character: bool) -> Vec<LogKind> {
    LogKind::ALL
        .into_iter()
        .filter(|kind| !character || *kind != LogKind::Choice)
        .collect()
}

#[derive(Debug, Clone)]
pub struct LogFilter {
    pub scope: LogScope,
    pub kind: Option<LogKind>,
    pub query: Option<String>,
    pub before: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub id: String,
    pub character_id: Option<String>,
    pub character_name: Option<String>,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub source: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogPage {
    pub entries: Vec<LogEntry>,
    pub next_before: Option<String>,
}

impl Ride {
    /// Reads one page of the save's log, newest first: the entries the
    /// document holds, filtered and cut here.
    pub async fn logs(&self, narrator_id: &str, filter: LogFilter) -> Result<LogPage, RideError> {
        let agent = self.agent(narrator_id).await?;
        Ok(page_of(agent.history().logs(), &filter))
    }

    /// Appends one story-level entry to the save's document.
    pub async fn append_story_log(
        &self,
        narrator_id: &str,
        kind: LogKind,
        title: &str,
        body: &str,
        source: LogSource,
    ) -> Result<LogEntry, RideError> {
        let agent = self.agent(narrator_id).await?;
        let (title, body) = clean_entry(title, body)?;
        let entry = LogEntry {
            id: Uuid::now_v7().to_string(),
            character_id: None,
            character_name: None,
            kind: kind.as_str().to_string(),
            title,
            body,
            source: source.as_str().to_string(),
            created_at: Utc::now(),
        };
        agent.history().append_log(&entry).await?;
        let _ = self.changes.send(narrator_id.to_string());
        Ok(entry)
    }

    /// Appends the same entry to each character's log. Duplicate ids are
    /// dropped; every id must belong to the save's cast.
    pub async fn append_character_logs(
        &self,
        narrator_id: &str,
        character_ids: &[String],
        kind: LogKind,
        title: &str,
        body: &str,
        source: LogSource,
    ) -> Result<Vec<LogEntry>, RideError> {
        if matches!(kind, LogKind::Choice) {
            return Err(RideError::Usage {
                usage: "a choice belongs to the story log".into(),
            });
        }
        let agent = self.agent(narrator_id).await?;
        let cast = agent.history().characters();
        let names = cast
            .iter()
            .map(|card| (card.id.as_str(), card.name.as_str()))
            .collect::<HashMap<_, _>>();
        let mut seen = std::collections::HashSet::new();
        let ids = character_ids
            .iter()
            .filter(|id| seen.insert(id.as_str()))
            .collect::<Vec<_>>();
        if ids.len() > 8 {
            return Err(RideError::Usage {
                usage: "at most 8 characters per log entry".into(),
            });
        }
        for id in &ids {
            if !names.contains_key(id.as_str()) {
                return Err(RideError::UnknownCharacter { id: (*id).clone() });
            }
        }
        let (title, body) = clean_entry(title, body)?;
        let mut entries = Vec::with_capacity(ids.len());
        for id in ids {
            let entry = LogEntry {
                id: Uuid::now_v7().to_string(),
                character_id: Some(id.clone()),
                character_name: Some(names[id.as_str()].to_string()),
                kind: kind.as_str().to_string(),
                title: title.clone(),
                body: body.clone(),
                source: source.as_str().to_string(),
                created_at: Utc::now(),
            };
            agent.history().append_log(&entry).await?;
            entries.push(entry);
        }
        let _ = self.changes.send(narrator_id.to_string());
        Ok(entries)
    }
}

/// Whether an entry passes the filter: its kind, the page cursor, and the
/// case-insensitive words in its title or body.
fn matches(filter: &LogFilter, id: &str, kind: &str, title: &str, body: &str) -> bool {
    if let Some(wanted) = filter.kind {
        if kind != wanted.as_str() {
            return false;
        }
    }
    if let Some(before) = &filter.before {
        if id >= before.as_str() {
            return false;
        }
    }
    if let Some(text) = filter
        .query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let text = text.to_lowercase();
        if !title.to_lowercase().contains(&text) && !body.to_lowercase().contains(&text) {
            return false;
        }
    }
    true
}

/// Writes the automatic log of a player's choice into the save's document.
/// The caller owns the `changes` signal.
pub(crate) async fn append_choice(
    history: &crate::agent_runtime::History,
    title: &str,
    body: &str,
) -> Result<(), RideError> {
    history
        .append_log(&LogEntry {
            id: Uuid::now_v7().to_string(),
            character_id: None,
            character_name: None,
            kind: LogKind::Choice.as_str().to_string(),
            title: title.to_string(),
            body: body.to_string(),
            source: LogSource::Choice.as_str().to_string(),
            created_at: Utc::now(),
        })
        .await
}

/// One page of `entries`, newest first, as `filter` asks for it: what the
/// daemon serves and what a client reads from its own copy come to the same.
pub fn page_of(entries: Vec<LogEntry>, filter: &LogFilter) -> LogPage {
    let limit = filter.limit.clamp(1, 50);
    let mut entries: Vec<LogEntry> = entries
        .into_iter()
        .filter(|entry| match &filter.scope {
            LogScope::Story => entry.character_id.is_none(),
            LogScope::Character(id) => entry.character_id.as_deref() == Some(id.as_str()),
            LogScope::All => true,
        })
        .filter(|entry| matches(filter, &entry.id, &entry.kind, &entry.title, &entry.body))
        .collect();
    entries.sort_by(|left, right| right.id.cmp(&left.id));
    page(entries, limit)
}

fn page(mut entries: Vec<LogEntry>, limit: usize) -> LogPage {
    let next_before = (entries.len() > limit).then(|| entries[limit - 1].id.clone());
    entries.truncate(limit);
    LogPage {
        entries,
        next_before,
    }
}

fn clean_entry(title: &str, body: &str) -> Result<(String, String), RideError> {
    let title = title.trim();
    let body = body.trim();
    if title.is_empty() || body.is_empty() {
        return Err(RideError::Usage {
            usage: "a log entry needs a non-empty title and body".into(),
        });
    }
    Ok((title.to_string(), body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_two_logs_stay_apart_and_page_by_id() {
        let ride = Ride::bare().await;
        let narrator = ride.create_narrator("One", None, None).await.unwrap();
        let card = ride
            .cast_create(&narrator.id, "Alice", None, None, vec![])
            .await
            .unwrap();
        ride.append_story_log(
            &narrator.id,
            LogKind::Beat,
            "Opening",
            "The door opens",
            LogSource::Narrator,
        )
        .await
        .unwrap();
        ride.append_story_log(
            &narrator.id,
            LogKind::Fact,
            "Rule",
            "Iron burns",
            LogSource::User,
        )
        .await
        .unwrap();
        ride.append_character_logs(
            &narrator.id,
            &[card.id.clone()],
            LogKind::State,
            "Wounded",
            "Alice loses her left hand",
            LogSource::Narrator,
        )
        .await
        .unwrap();

        let story_page = ride
            .logs(
                &narrator.id,
                LogFilter {
                    scope: LogScope::Story,
                    kind: None,
                    query: None,
                    before: None,
                    limit: 1,
                },
            )
            .await
            .unwrap();
        assert_eq!(story_page.entries.len(), 1);
        assert_eq!(story_page.entries[0].title, "Rule");
        assert!(story_page.next_before.is_some());

        let older = ride
            .logs(
                &narrator.id,
                LogFilter {
                    scope: LogScope::Story,
                    kind: None,
                    query: None,
                    before: story_page.next_before.clone(),
                    limit: 10,
                },
            )
            .await
            .unwrap();
        assert_eq!(older.entries.len(), 1);
        assert_eq!(older.entries[0].title, "Opening");

        let character = ride
            .logs(
                &narrator.id,
                LogFilter {
                    scope: LogScope::Character(card.id.clone()),
                    kind: None,
                    query: None,
                    before: None,
                    limit: 10,
                },
            )
            .await
            .unwrap();
        assert_eq!(character.entries.len(), 1);
        assert_eq!(
            character.entries[0].character_name.as_deref(),
            Some("Alice")
        );

        let all = ride
            .logs(
                &narrator.id,
                LogFilter {
                    scope: LogScope::All,
                    kind: None,
                    query: Some("Alice".into()),
                    before: None,
                    limit: 10,
                },
            )
            .await
            .unwrap();
        assert_eq!(all.entries.len(), 1);
        assert_eq!(all.entries[0].title, "Wounded");
    }

    #[tokio::test]
    async fn only_the_owning_narrator_reaches_its_logs() {
        let ride = Ride::bare().await;
        let one = ride.create_narrator("One", None, None).await.unwrap();
        let two = ride.create_narrator("Two", None, None).await.unwrap();
        let card = ride
            .cast_create(&one.id, "Alice", None, None, vec![])
            .await
            .unwrap();
        ride.append_story_log(&one.id, LogKind::Beat, "T", "B", LogSource::Narrator)
            .await
            .unwrap();
        assert!(
            ride.append_character_logs(
                &two.id,
                &[card.id],
                LogKind::State,
                "T",
                "B",
                LogSource::Narrator
            )
            .await
            .is_err()
        );
        ride.delete_narrator(&one.id).await.unwrap();
        assert!(ride.agent_home(&one.id).await.is_err());
    }

    #[test]
    fn a_character_scope_offers_no_choice_kind() {
        let names = |scope: &LogScope| -> Vec<&str> {
            scope.kinds().into_iter().map(LogKind::as_str).collect()
        };
        assert_eq!(
            names(&LogScope::Character("c".into())),
            ["beat", "fact", "state", "note"]
        );
        assert!(names(&LogScope::Story).contains(&"choice"));
        assert!(names(&LogScope::All).contains(&"choice"));
    }
}
