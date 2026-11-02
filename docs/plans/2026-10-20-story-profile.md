# Story Profile Implementation Plan

> **For Claude:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Replace the bare Story form with a complete Story Profile: script, cast, and two queryable logs (story and per character), with automatic logging of player choices and fixed prompt guidance.

**Architecture:** Keep `stories` and `characters` as they are. Add `story_logs` and `character_logs` tables. Logs are never injected into prompts; a fixed system-prompt section and the `logs`/`log` tools let both threads query and append at runtime. The GUI gets a full Profile page with script, cast and log tabs, replacing `StoryFormPage`.

**Tech Stack:** Rust (SeaORM/SQLite, axum, tokio), Flutter (fluent_ui), flutter_rust_bridge, ARB localization.

**Repo rules:**

- `cargo check` is the compile gate. Do NOT run `cargo build` or `cargo test` unless the user asks.
- Do NOT commit unless the user says. The commit checkpoints below are proposals, not automatic steps. When a commit is authorized, the pre-commit hook runs fmt and tests.
- Do not screenshot or computer-use the desktop app; the user verifies the UI.
- Localize labels in the view; keep wire values (`choice`, `beat`, `state`, ...) raw.

**Design doc:** `docs/plans/2026-10-20-story-profile-design.md`

---

## Task 1: Schema and entities

**Files:**

- Create: `crates/ride-migration/src/m20261020_000011_story_logs.rs`
- Modify: `crates/ride-migration/src/lib.rs`
- Create: `crates/ride-runtime/src/store/entity/story_logs.rs`
- Create: `crates/ride-runtime/src/store/entity/character_logs.rs`
- Modify: `crates/ride-runtime/src/store/entity/mod.rs`

**Step 1: Write the migration**

`crates/ride-migration/src/m20261020_000011_story_logs.rs`:

```rust
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// The Story's two logs: plot-level entries it owns, and per-character
/// developments. Both use UUID v7 ids so the id is also the page cursor.
#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared(
            "CREATE TABLE story_logs (
                id TEXT PRIMARY KEY NOT NULL,
                story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                source TEXT NOT NULL,
                created_at TEXT NOT NULL
            )",
        )
        .await?;
        db.execute_unprepared(
            "CREATE INDEX idx_story_logs_story ON story_logs(story_id, id)",
        )
        .await?;
        db.execute_unprepared(
            "CREATE TABLE character_logs (
                id TEXT PRIMARY KEY NOT NULL,
                story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
                character_id TEXT NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                source TEXT NOT NULL,
                created_at TEXT NOT NULL
            )",
        )
        .await?;
        db.execute_unprepared(
            "CREATE INDEX idx_character_logs_character ON character_logs(character_id, id)",
        )
        .await?;
        db.execute_unprepared(
            "CREATE INDEX idx_character_logs_story ON character_logs(story_id, id)",
        )
        .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared("DROP TABLE character_logs").await?;
        db.execute_unprepared("DROP TABLE story_logs").await?;
        Ok(())
    }
}
```

**Step 2: Register it**

In `crates/ride-migration/src/lib.rs`, add:

```rust
mod m20261020_000011_story_logs;
```

after `m20261020_000010_story_cast`, and add:

```rust
Box::new(m20261020_000011_story_logs::Migration),
```

at the end of `migrations()`.

**Step 3: Add entities**

`crates/ride-runtime/src/store/entity/story_logs.rs`:

```rust
//! `SeaORM` Entity for `story_logs`.

use sea_orm::entity::prelude::*;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "story_logs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub story_id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub source: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
```

`crates/ride-runtime/src/store/entity/character_logs.rs` is the same with
`table_name = "character_logs"` and an extra `pub character_id: String;` after
`story_id`.

In `crates/ride-runtime/src/store/entity/mod.rs`:

```rust
pub mod character_logs;
pub mod story_logs;
```

**Step 4: Validate the SQL in a scratch database**

```bash
sqlite3 /tmp/story-logs-check.sqlite <<'SQL'
PRAGMA foreign_keys = ON;
CREATE TABLE stories (id TEXT PRIMARY KEY NOT NULL);
CREATE TABLE characters (id TEXT PRIMARY KEY NOT NULL);
CREATE TABLE story_logs (
  id TEXT PRIMARY KEY NOT NULL,
  story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
  kind TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL,
  source TEXT NOT NULL, created_at TEXT NOT NULL
);
CREATE INDEX idx_story_logs_story ON story_logs(story_id, id);
CREATE TABLE character_logs (
  id TEXT PRIMARY KEY NOT NULL,
  story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
  character_id TEXT NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
  kind TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL,
  source TEXT NOT NULL, created_at TEXT NOT NULL
);
CREATE INDEX idx_character_logs_character ON character_logs(character_id, id);
CREATE INDEX idx_character_logs_story ON character_logs(story_id, id);
INSERT INTO stories VALUES ('s');
INSERT INTO characters VALUES ('c');
INSERT INTO story_logs VALUES ('l1','s','beat','t','b','narrator','2026-10-20T00:00:00Z');
INSERT INTO character_logs VALUES ('l2','s','c','state','t','b','narrator','2026-10-20T00:00:00Z');
DELETE FROM characters WHERE id = 'c';
SELECT COUNT(*) FROM character_logs;
DELETE FROM stories WHERE id = 's';
SELECT COUNT(*) FROM story_logs;
SQL
```

Expected: `0` then `0`.

**Step 5: Compile**

```bash
cargo check --all-targets
```

Expected: no errors (existing `frb_expand` warnings are fine).

**Commit checkpoint (only with the user's go-ahead):** `feat: add story and character logs to the schema`

---

## Task 2: Runtime log domain

**Files:**

- Create: `crates/ride-runtime/src/ride/logs.rs`
- Modify: `crates/ride-runtime/src/ride/mod.rs`
- Modify: `crates/ride-runtime/src/lib.rs`
- Modify: `crates/ride-runtime/src/error.rs`
- Modify: `crates/ride-daemon/src/http/serve_error.rs`

**Step 1: Add the domain types and storage methods**

`crates/ride-runtime/src/ride/logs.rs`:

```rust
//! A Story's logs: plot-level entries and per-character developments. They
//! are an index the threads query, never part of a system prompt.

use super::Ride;
use crate::error::RideError;
use crate::store::entity::{character_logs, characters, story_logs};
use chrono::{DateTime, Utc};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect, Set,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// What kind of entry this is. Wire values stay snake_case.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LogKind {
    Choice,
    Beat,
    Fact,
    State,
    Note,
}

impl LogKind {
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

#[derive(Debug, Clone)]
pub struct LogFilter {
    pub scope: LogScope,
    pub kind: Option<LogKind>,
    pub query: Option<String>,
    pub before: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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

/// The entry an automatic choice produces, before it is written.
pub(crate) struct ChoiceLog {
    pub title: String,
    pub body: String,
}

impl Ride {
    /// Reads one page of the Story's log, newest first.
    pub async fn logs(
        &self,
        story_id: &str,
        filter: LogFilter,
    ) -> Result<LogPage, RideError> {
        self.story_record(story_id).await?;
        let limit = filter.limit.clamp(1, 50);
        match filter.scope {
            LogScope::Story => {
                let rows = self.story_log_rows(story_id, &filter, limit + 1).await?;
                Ok(page(rows, limit))
            }
            LogScope::Character(character_id) => {
                let card = self.character(story_id, &character_id).await?;
                let rows = self
                    .character_log_rows(story_id, &character_id, &filter, limit + 1)
                    .await?;
                let entries = rows
                    .into_iter()
                    .map(|row| character_entry(row, &card.name))
                    .collect::<Vec<_>>();
                Ok(page(entries, limit))
            }
            LogScope::All => {
                let names = self
                    .story_characters(story_id)
                    .await?
                    .into_iter()
                    .map(|card| (card.id, card.name))
                    .collect::<HashMap<_, _>>();
                let mut entries = self
                    .story_log_rows(story_id, &filter, limit + 1)
                    .await?
                    .into_iter()
                    .map(story_entry)
                    .collect::<Vec<_>>();
                entries.extend(
                    self.character_log_rows(story_id, "", &filter, limit + 1)
                        .await?
                        .into_iter()
                        .map(|row| {
                            let name = names.get(&row.character_id).cloned();
                            character_entry(row, name.as_deref().unwrap_or(""))
                        }),
                );
                entries.sort_by(|a, b| b.id.cmp(&a.id));
                Ok(page(entries, limit))
            }
        }
    }

    /// Appends one story-level entry.
    pub async fn append_story_log(
        &self,
        story_id: &str,
        kind: LogKind,
        title: &str,
        body: &str,
        source: LogSource,
    ) -> Result<LogEntry, RideError> {
        self.story_record(story_id).await?;
        let (title, body) = clean_entry(title, body)?;
        let row = story_logs::ActiveModel {
            id: Set(Uuid::now_v7().to_string()),
            story_id: Set(story_id.to_string()),
            kind: Set(kind.as_str().to_string()),
            title: Set(title),
            body: Set(body),
            source: Set(source.as_str().to_string()),
            created_at: Set(Utc::now()),
        }
        .insert(&self.db)
        .await?;
        let _ = self.story_changes.send(story_id.to_string());
        Ok(story_entry(row))
    }

    /// Appends the same entry to each character's log. Duplicate ids are
    /// dropped; every id must belong to the Story.
    pub async fn append_character_logs(
        &self,
        story_id: &str,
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
        let cast = self.story_characters(story_id).await?;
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
                return Err(RideError::UnknownCharacter {
                    id: (*id).clone(),
                });
            }
        }
        let (title, body) = clean_entry(title, body)?;
        let tx = self.db.begin().await?;
        let mut entries = Vec::with_capacity(ids.len());
        for id in ids {
            let row = character_logs::ActiveModel {
                id: Set(Uuid::now_v7().to_string()),
                story_id: Set(story_id.to_string()),
                character_id: Set(id.clone()),
                kind: Set(kind.as_str().to_string()),
                title: Set(title.clone()),
                body: Set(body.clone()),
                source: Set(source.as_str().to_string()),
                created_at: Set(Utc::now()),
            }
            .insert(&tx)
            .await?;
            entries.push(character_entry(row, names[id.as_str()]));
        }
        tx.commit().await?;
        let _ = self.story_changes.send(story_id.to_string());
        Ok(entries)
    }

    /// Changes kind/title/body of one entry. Scope and owner never change.
    pub async fn edit_log(
        &self,
        story_id: &str,
        log_id: &str,
        kind: Option<LogKind>,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<LogEntry, RideError> {
        let (title, body) = clean_optional(title, body)?;
        let mut entry = None;
        if let Some(row) = story_logs::Entity::find_by_id(log_id)
            .filter(story_logs::Column::StoryId.eq(story_id))
            .one(&self.db)
            .await?
        {
            let mut row: story_logs::ActiveModel = row.into();
            if let Some(kind) = kind {
                row.kind = Set(kind.as_str().to_string());
            }
            if let Some(title) = title {
                row.title = Set(title);
            }
            if let Some(body) = body {
                row.body = Set(body);
            }
            entry = Some(story_entry(row.update(&self.db).await?));
        } else if let Some(row) = character_logs::Entity::find_by_id(log_id)
            .filter(character_logs::Column::StoryId.eq(story_id))
            .one(&self.db)
            .await?
        {
            let character_id = row.character_id.clone();
            let mut row: character_logs::ActiveModel = row.into();
            if let Some(kind) = kind {
                row.kind = Set(kind.as_str().to_string());
            }
            if let Some(title) = title {
                row.title = Set(title);
            }
            if let Some(body) = body {
                row.body = Set(body);
            }
            let row = row.update(&self.db).await?;
            let name = self
                .character(story_id, &character_id)
                .await
                .map(|card| card.name)
                .unwrap_or_default();
            entry = Some(character_entry(row, &name));
        }
        let entry = entry.ok_or_else(|| RideError::UnknownLog {
            id: log_id.to_string(),
        })?;
        let _ = self.story_changes.send(story_id.to_string());
        Ok(entry)
    }

    /// Deletes one entry, whichever log owns it.
    pub async fn delete_log(&self, story_id: &str, log_id: &str) -> Result<String, RideError> {
        let story = story_logs::Entity::delete_many()
            .filter(story_logs::Column::Id.eq(log_id))
            .filter(story_logs::Column::StoryId.eq(story_id))
            .exec(&self.db)
            .await?;
        let character = character_logs::Entity::delete_many()
            .filter(character_logs::Column::Id.eq(log_id))
            .filter(character_logs::Column::StoryId.eq(story_id))
            .exec(&self.db)
            .await?;
        if story.rows_affected + character.rows_affected == 0 {
            return Err(RideError::UnknownLog {
                id: log_id.to_string(),
            });
        }
        let _ = self.story_changes.send(story_id.to_string());
        Ok(log_id.to_string())
    }

    async fn story_log_rows(
        &self,
        story_id: &str,
        filter: &LogFilter,
        limit: usize,
    ) -> Result<Vec<story_logs::Model>, RideError> {
        let mut query = story_logs::Entity::find()
            .filter(story_logs::Column::StoryId.eq(story_id));
        if let Some(kind) = filter.kind {
            query = query.filter(story_logs::Column::Kind.eq(kind.as_str()));
        }
        if let Some(before) = &filter.before {
            query = query.filter(story_logs::Column::Id.lt(before.clone()));
        }
        if let Some(text) = filter.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            query = query.filter(search(text));
        }
        Ok(query
            .order_by_desc(story_logs::Column::Id)
            .limit(limit as u64)
            .all(&self.db)
            .await?)
    }

    async fn character_log_rows(
        &self,
        story_id: &str,
        character_id: &str,
        filter: &LogFilter,
        limit: usize,
    ) -> Result<Vec<character_logs::Model>, RideError> {
        let mut query = character_logs::Entity::find()
            .filter(character_logs::Column::StoryId.eq(story_id));
        if !character_id.is_empty() {
            query = query.filter(character_logs::Column::CharacterId.eq(character_id));
        }
        if let Some(kind) = filter.kind {
            query = query.filter(character_logs::Column::Kind.eq(kind.as_str()));
        }
        if let Some(before) = &filter.before {
            query = query.filter(character_logs::Column::Id.lt(before.clone()));
        }
        if let Some(text) = filter.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            query = query.filter(search(text));
        }
        Ok(query
            .order_by_desc(character_logs::Column::Id)
            .limit(limit as u64)
            .all(&self.db)
            .await?)
    }
}

/// Writes the automatic log of a player's choice. The caller owns the
/// `story_changes` signal.
pub(crate) async fn append_choice(
    db: &DatabaseConnection,
    story_id: &str,
    title: &str,
    body: &str,
) -> Result<(), sea_orm::DbErr> {
    story_logs::ActiveModel {
        id: Set(Uuid::now_v7().to_string()),
        story_id: Set(story_id.to_string()),
        kind: Set(LogKind::Choice.as_str().to_string()),
        title: Set(title.to_string()),
        body: Set(body.to_string()),
        source: Set(LogSource::Choice.as_str().to_string()),
        created_at: Set(Utc::now()),
    }
    .insert(db)
    .await?;
    Ok(())
}

fn page(mut entries: Vec<LogEntry>, limit: usize) -> LogPage {
    let next_before = (entries.len() > limit).then(|| entries[limit - 1].id.clone());
    entries.truncate(limit);
    LogPage {
        entries,
        next_before,
    }
}

fn story_entry(row: story_logs::Model) -> LogEntry {
    LogEntry {
        id: row.id,
        character_id: None,
        character_name: None,
        kind: row.kind,
        title: row.title,
        body: row.body,
        source: row.source,
        created_at: row.created_at,
    }
}

fn character_entry(row: character_logs::Model, name: &str) -> LogEntry {
    LogEntry {
        id: row.id,
        character_id: Some(row.character_id),
        character_name: Some(name.to_string()),
        kind: row.kind,
        title: row.title,
        body: row.body,
        source: row.source,
        created_at: row.created_at,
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

fn clean_optional(
    title: Option<&str>,
    body: Option<&str>,
) -> Result<(Option<String>, Option<String>), RideError> {
    let title = title.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let body = body.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    if title.is_none() && body.is_none() {
        return Ok((None, None));
    }
    Ok((title, body))
}

/// `title LIKE %query% ESCAPE '\' OR body LIKE ...`, with wildcards escaped.
fn search(text: &str) -> Expr {
    let mut pattern = String::with_capacity(text.len() + 2);
    pattern.push('%');
    for c in text.chars() {
        match c {
            '%' | '_' | '\\' => {
                pattern.push('\\');
                pattern.push(c);
            }
            _ => pattern.push(c),
        }
    }
    pattern.push('%');
    Expr::cust_with_values(
        "(title LIKE ? ESCAPE '\\' OR body LIKE ? ESCAPE '\\')",
        [pattern.clone(), pattern],
    )
}
```

**Step 2: Wire the module**

In `crates/ride-runtime/src/ride/mod.rs`, add `pub mod logs;` beside `mod agents;`. In `crates/ride-runtime/src/lib.rs`, re-export the public types:

```rust
pub use ride::logs::{LogEntry, LogFilter, LogKind, LogPage, LogScope, LogSource};
```

**Step 3: Add the error**

In `crates/ride-runtime/src/error.rs`, after `UnknownCharacter`:

```rust
#[error("log `{id}` not found")]
UnknownLog { id: String },
```

In `crates/ride-daemon/src/http/serve_error.rs`, add `RideError::UnknownLog { .. }` to the `NOT_FOUND` arm.

**Step 4: Compile**

```bash
cargo check --all-targets
```

**Step 5: Add runtime tests**

Append to `crates/ride-runtime/src/ride/logs.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::entity::{character_logs, story_logs};

    #[tokio::test]
    async fn the_two_logs_stay_apart_and_page_by_id() {
        let ride = Ride::bare().await;
        let story = ride.create_story("One", None, None).await.unwrap();
        let card = ride
            .create_character(&story.id, "Alice", None, vec![])
            .await
            .unwrap();
        ride.append_story_log(&story.id, LogKind::Beat, "Opening", "The door opens", LogSource::Narrator)
            .await
            .unwrap();
        ride.append_story_log(&story.id, LogKind::Fact, "Rule", "Iron burns", LogSource::User)
            .await
            .unwrap();
        ride.append_character_logs(
            &story.id,
            &[card.id.clone()],
            LogKind::State,
            "Wounded",
            "Alice loses her left hand",
            LogSource::Narrator,
        )
        .await
        .unwrap();

        let story_page = ride
            .logs(&story.id, LogFilter {
                scope: LogScope::Story,
                kind: None,
                query: None,
                before: None,
                limit: 1,
            })
            .await
            .unwrap();
        assert_eq!(story_page.entries.len(), 1);
        assert_eq!(story_page.entries[0].title, "Rule");
        assert!(story_page.next_before.is_some());

        let older = ride
            .logs(&story.id, LogFilter {
                scope: LogScope::Story,
                kind: None,
                query: None,
                before: story_page.next_before.clone(),
                limit: 10,
            })
            .await
            .unwrap();
        assert_eq!(older.entries.len(), 1);
        assert_eq!(older.entries[0].title, "Opening");

        let character = ride
            .logs(&story.id, LogFilter {
                scope: LogScope::Character(card.id.clone()),
                kind: None,
                query: None,
                before: None,
                limit: 10,
            })
            .await
            .unwrap();
        assert_eq!(character.entries.len(), 1);
        assert_eq!(character.entries[0].character_name.as_deref(), Some("Alice"));

        let all = ride
            .logs(&story.id, LogFilter {
                scope: LogScope::All,
                kind: None,
                query: Some("Alice".into()),
                before: None,
                limit: 10,
            })
            .await
            .unwrap();
        assert_eq!(all.entries.len(), 1);
        assert_eq!(all.entries[0].title, "Wounded");
    }

    #[tokio::test]
    async fn only_the_owning_story_reaches_its_logs() {
        let ride = Ride::bare().await;
        let one = ride.create_story("One", None, None).await.unwrap();
        let two = ride.create_story("Two", None, None).await.unwrap();
        let card = ride
            .create_character(&one.id, "Alice", None, vec![])
            .await
            .unwrap();
        let entry = ride
            .append_story_log(&one.id, LogKind::Beat, "T", "B", LogSource::Narrator)
            .await
            .unwrap();
        assert!(
            ride.edit_log(&two.id, &entry.id, None, Some("X"), None)
                .await
                .is_err()
        );
        assert!(ride.delete_log(&two.id, &entry.id).await.is_err());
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
        ride.delete_story(&one.id).await.unwrap();
        assert_eq!(
            story_logs::Entity::find().count(&ride.db).await.unwrap(),
            0
        );
        assert_eq!(
            character_logs::Entity::find().count(&ride.db).await.unwrap(),
            0
        );
    }
}
```

The `logs` tests are a child module of `ride`, so `ride.db` is reachable for the cascade counts.

Run policy: do not invoke `cargo test` unless the user asks. The pre-commit hook runs it.

**Step 6: Format and compile**

```bash
cargo fmt --all
cargo check --all-targets
```

**Commit checkpoint (only with the user's go-ahead):** `feat: store story and character logs`

---

## Task 3: Automatic choice logs

**Files:**

- Modify: `crates/ride-runtime/src/agent_runtime/mod.rs`

**Step 1: Extract the pure helper**

Add near the tests or below the runtime impl:

```rust
struct ChoiceLog {
    title: String,
    body: String,
}

fn choice_logs(questions: &[AskQuestion], answers: &[AskAnswer]) -> Vec<ChoiceLog> {
    answers
        .iter()
        .filter_map(|answer| {
            let question = questions.get(answer.question)?;
            let values = answer
                .values
                .iter()
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>();
            if values.is_empty() {
                return None;
            }
            Some(ChoiceLog {
                title: question.header.clone(),
                body: format!("{}\n→ {}", question.question.trim(), values.join(", ")),
            })
        })
        .collect()
}
```

**Step 2: Write the entries in `answer_question`**

Replace the existing `let _ = self.changes.send(self.id.clone());` (before the `PendingQuestion` destructure) with a post-log send. After `let PendingQuestion { question, waiting } = pending;` insert:

```rust
if matches!(self.kind, OwnerKind::Story) {
    for choice in choice_logs(&question.questions, &answers) {
        if let Err(err) =
            crate::ride::logs::append_choice(&self.db, &self.id, &choice.title, &choice.body).await
        {
            let id = &self.id;
            eprintln!("warning: story {id} could not log a choice: {err}");
        }
    }
}
let _ = self.changes.send(self.id.clone());
```

**Step 3: Add a unit test**

In the existing `#[cfg(test)] mod tests` in `mod.rs`, add:

```rust
#[test]
fn choices_become_log_entries_but_skips_do_not() {
    use crate::ask::{AskAnswer, AskOption, AskQuestion};
    let questions = vec![AskQuestion {
        question: "Where to?".into(),
        header: "Where".into(),
        options: vec![
            AskOption { label: "North".into(), description: String::new() },
            AskOption { label: "South".into(), description: String::new() },
        ],
        multi_select: false,
        disable_custom_input: false,
    }];
    let logs = choice_logs(&questions, &[AskAnswer { question: 0, values: vec!["North".into()] }]);
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].title, "Where");
    assert!(logs[0].body.contains("North"));
    assert!(choice_logs(&questions, &[]).is_empty());
    assert!(choice_logs(&questions, &[AskAnswer { question: 0, values: vec![] }]).is_empty());
}
```

**Step 4: Compile**

```bash
cargo check --all-targets
```

**Commit checkpoint (only with the user's go-ahead):** `feat: log player choices automatically`

---

## Task 4: `logs`/`log` tools and the fixed prompt

**Files:**

- Create: `crates/ride-runtime/src/tools/built_in/logs.rs`
- Modify: `crates/ride-runtime/src/tools/built_in/mod.rs`
- Modify: `crates/ride-runtime/src/agent_runtime/settings.rs`

**Step 1: Write the tools**

`crates/ride-runtime/src/tools/built_in/logs.rs`:

```rust
//! Read and append the Story's logs: one story-level timeline, one per
//! character.

use crate::ride::logs::{LogFilter, LogKind, LogScope, LogSource};
use crate::tools::{Context, ToolEvent, TypedTool, json, once};
use futures::stream::BoxStream;
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogsInput {
    /// A character id to read that character's log; omit for the story log.
    #[serde(default)]
    character_id: Option<String>,
    #[serde(default)]
    kind: Option<LogKind>,
    /// Case-insensitive substring of the title or body.
    #[serde(default)]
    query: Option<String>,
    /// Cursor from a previous page's next_before.
    #[serde(default)]
    before: Option<String>,
    /// Default 20, at most 50.
    #[serde(default)]
    limit: Option<usize>,
}

pub(in crate::tools) struct Logs(pub Arc<Context>);

impl TypedTool for Logs {
    const NAME: &'static str = "logs";
    const DESCRIPTION: &'static str = "Read this Story's log. Without character_id it reads the \
        story log; with one it reads that character's log. Filter by kind or query, newest first, \
        and page older entries with before from next_before. Player choices are recorded \
        automatically; use this to review decisions, reveals, and state changes before writing.";
    type Input = LogsInput;

    fn execute(&self, input: LogsInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let scope = match input.character_id {
                Some(id) => LogScope::Character(id),
                None => LogScope::Story,
            };
            let page = self
                .0
                .ride()?
                .logs(&self.0.agent_id, LogFilter {
                    scope,
                    kind: input.kind,
                    query: input.query,
                    before: input.before,
                    limit: input.limit.unwrap_or(20).clamp(1, 50),
                })
                .await?;
            json(&page)
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogInput {
    kind: LogKind,
    /// Short title, at most 80 characters.
    title: String,
    /// The development and what later turns must remember about it.
    body: String,
    /// Empty records a story-level entry; otherwise one entry per character.
    #[serde(default)]
    character_ids: Vec<String>,
}

pub(in crate::tools) struct Log(pub Arc<Context>);

impl TypedTool for Log {
    const NAME: &'static str = "log";
    const DESCRIPTION: &'static str = "Append an important development to this Story's log. \
        Omit character_ids for a story-level event; pass character ids to record the same \
        development in their logs. Log choices and consequences, reveals, irreversible changes, \
        and state or relationship shifts. Do not log routine narration.";
    type Input = LogInput;

    fn execute(&self, input: LogInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            let ride = self.0.ride()?;
            let story = &self.0.agent_id;
            if input.title.chars().count() > 80 {
                return Err("a log title is at most 80 characters".into());
            }
            let entries = if input.character_ids.is_empty() {
                vec![ride
                    .append_story_log(
                        story,
                        input.kind,
                        &input.title,
                        &input.body,
                        LogSource::Narrator,
                    )
                    .await?]
            } else {
                ride.append_character_logs(
                    story,
                    &input.character_ids,
                    input.kind,
                    &input.title,
                    &input.body,
                    LogSource::Narrator,
                )
                .await?
            };
            json(&entries)
        })
    }
}
```

**Step 2: Register the tools**

In `crates/ride-runtime/src/tools/built_in/mod.rs`:

- Add `mod logs;` beside the other modules.
- Narrator `story_tools`: add `Box::new(logs::Logs(context.clone())),` and `Box::new(logs::Log(context)),` (keep `Memory` first; `Log` can take the final clone).
- Host `host_tools`: add `Box::new(logs::Logs(context.clone())),` before `AskUser`.

**Step 3: Add the fixed prompt sections**

In `crates/ride-runtime/src/agent_runtime/settings.rs`, add:

```rust
const STORY_LOGS: &str = r##"## Story Logs
This Story keeps a story log and a log for each character. Player choices are recorded automatically. Use `logs` to review them: omit `character_id` for the story log, pass one for a character's log; filter with `kind` or `query`, and page older entries with `next_before`.
After narrating a turn, use `log` to record important developments later turns must remember: choices and their consequences, reveals, irreversible changes, and shifts in a character's state or relationships. Log story-level events without `character_ids`; log a character's development with `character_ids`. Do not log routine narration or repeat what the script already says."##;

const HOST_LOGS: &str = r##"## Story Logs
This Story keeps a story log and a per-character log, recorded automatically for player choices and by the Narrator for important developments. Use `logs` to review what has actually happened before revising the script or the cast. The logs are read-only here; lasting direction belongs in the script."##;
```

Add them to the prompt builders:

```rust
let mut sections = vec![STORY_SYSTEM.to_string(), MEMORY.to_string(), STORY_LOGS.to_string()];
```

and

```rust
let mut sections = vec![HOST_SYSTEM.to_string(), MEMORY.to_string(), HOST_LOGS.to_string()];
```

**Step 4: Compile**

```bash
cargo check --all-targets
```

**Step 5: Smoke-test the tools by inspection**

Confirm `story_tools` exposes `memory, characters, agent, agents, ask_user, archive, logs, log`
and `host_tools` exposes `memory, profile, characters, cast, ask_user, logs`.

**Commit checkpoint (only with the user's go-ahead):** `feat: let threads read and write Story logs`

---

## Task 5: Daemon logs domain

**Files:**

- Create: `crates/ride-daemon/src/logs.rs`
- Modify: `crates/ride-daemon/src/lib.rs`
- Modify: `crates/ride-daemon/src/daemon.rs`
- Modify: `crates/ride-daemon/src/daemon_client.rs`

**Step 1: Write routes, shapes and client**

`crates/ride-daemon/src/logs.rs`:

```rust
//! A Story's logs, both ends: the GUI's combined timeline and its edits.

use crate::http::extract::BodyJson;
use crate::http::{ApiError, ServeError, Session};
use axum::extract::{Path, Query, State};
use axum::routing::{get, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use reqwest::Method;
use ride_runtime::{LogEntry, LogFilter, LogKind, LogScope, LogSource, Ride};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogInfo {
    pub id: String,
    pub scope: String,
    #[serde(default)]
    pub character_id: Option<String>,
    #[serde(default)]
    pub character_name: Option<String>,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub source: String,
    pub created_at: DateTime<Utc>,
}

impl From<LogEntry> for LogInfo {
    fn from(entry: LogEntry) -> Self {
        let scope = if entry.character_id.is_some() {
            "character"
        } else {
            "story"
        };
        Self {
            id: entry.id,
            scope: scope.into(),
            character_id: entry.character_id,
            character_name: entry.character_name,
            kind: entry.kind,
            title: entry.title,
            body: entry.body,
            source: entry.source,
            created_at: entry.created_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogPageInfo {
    pub entries: Vec<LogInfo>,
    pub next_before: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LogQuery {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    character: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    before: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateLog {
    pub scope: String,
    #[serde(default)]
    pub character_id: Option<String>,
    pub kind: LogKind,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateLog {
    #[serde(default)]
    pub kind: Option<LogKind>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
}

pub(crate) fn routes() -> Router<Arc<Ride>> {
    Router::new()
        .route("/api/stories/{story}/logs", get(page).post(create))
        .route(
            "/api/stories/{story}/logs/{log}",
            put(update).delete(delete_log),
        )
}

async fn page(
    State(workspace): State<Arc<Ride>>,
    Path(story_id): Path<String>,
    Query(query): Query<LogQuery>,
) -> Result<Json<LogPageInfo>, ServeError> {
    let scope = match query.scope.as_deref().unwrap_or("all") {
        "all" => LogScope::All,
        "story" => LogScope::Story,
        "character" => LogScope::Character(query.character.clone().ok_or_else(|| {
            ServeError::InvalidRequest("character is required for a character log".into())
        })?),
        other => {
            return Err(ServeError::InvalidRequest(format!(
                "unknown log scope `{other}`"
            )))
        }
    };
    let kind = match query.kind.as_deref() {
        Some(kind) => Some(LogKind::parse(kind).ok_or_else(|| {
            ServeError::InvalidRequest(format!("unknown log kind `{kind}`"))
        })?),
        None => None,
    };
    let logs = workspace
        .logs(&story_id, LogFilter {
            scope,
            kind,
            query: query.query,
            before: query.before,
            limit: query.limit.unwrap_or(20),
        })
        .await?;
    Ok(Json(LogPageInfo {
        entries: logs.entries.into_iter().map(LogInfo::from).collect(),
        next_before: logs.next_before,
    }))
}

async fn create(
    State(workspace): State<Arc<Ride>>,
    Path(story_id): Path<String>,
    BodyJson(body): BodyJson<CreateLog>,
) -> Result<Json<Vec<LogInfo>>, ServeError> {
    let entries = match body.scope.as_str() {
        "story" => vec![
            workspace
                .append_story_log(
                    &story_id,
                    body.kind,
                    &body.title,
                    &body.body,
                    LogSource::User,
                )
                .await?,
        ],
        "character" => {
            let character = body.character_id.ok_or_else(|| {
                ServeError::InvalidRequest("character_id is required for a character log".into())
            })?;
            workspace
                .append_character_logs(
                    &story_id,
                    &[character],
                    body.kind,
                    &body.title,
                    &body.body,
                    LogSource::User,
                )
                .await?
        }
        other => {
            return Err(ServeError::InvalidRequest(format!(
                "unknown log scope `{other}`"
            )))
        }
    };
    Ok(Json(entries.into_iter().map(LogInfo::from).collect()))
}

async fn update(
    State(workspace): State<Arc<Ride>>,
    Path((story_id, log_id)): Path<(String, String)>,
    BodyJson(body): BodyJson<UpdateLog>,
) -> Result<Json<LogInfo>, ServeError> {
    let entry = workspace
        .edit_log(
            &story_id,
            &log_id,
            body.kind,
            body.title.as_deref(),
            body.body.as_deref(),
        )
        .await?;
    Ok(Json(entry.into()))
}

async fn delete_log(
    State(workspace): State<Arc<Ride>>,
    Path((story_id, log_id)): Path<(String, String)>,
) -> Result<Json<String>, ServeError> {
    Ok(Json(workspace.delete_log(&story_id, &log_id).await?))
}

// ---- the dialing end ----

#[derive(Debug, Clone, Default)]
pub struct LogQueryRequest {
    pub scope: Option<String>,
    pub character: Option<String>,
    pub kind: Option<String>,
    pub query: Option<String>,
    pub before: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct StoryLogs {
    session: Arc<Session>,
}

impl StoryLogs {
    pub(crate) fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    pub async fn page(
        &self,
        story_id: &str,
        query: &LogQueryRequest,
    ) -> Result<LogPageInfo, ApiError> {
        let mut params = form_urlencoded::Serializer::new(String::new());
        if let Some(scope) = &query.scope {
            params.append_pair("scope", scope);
        }
        if let Some(character) = &query.character {
            params.append_pair("character", character);
        }
        if let Some(kind) = &query.kind {
            params.append_pair("kind", kind);
        }
        if let Some(text) = &query.query {
            params.append_pair("query", text);
        }
        if let Some(before) = &query.before {
            params.append_pair("before", before);
        }
        if let Some(limit) = query.limit {
            params.append_pair("limit", &limit.to_string());
        }
        let encoded = params.finish();
        self.session
            .get(&format!("/api/stories/{story_id}/logs?{encoded}"))
            .await
    }

    pub async fn create(&self, story_id: &str, body: &CreateLog) -> Result<Vec<LogInfo>, ApiError> {
        self.session
            .send(
                Method::POST,
                &format!("/api/stories/{story_id}/logs"),
                body,
            )
            .await
    }

    pub async fn update(
        &self,
        story_id: &str,
        log_id: &str,
        body: &UpdateLog,
    ) -> Result<LogInfo, ApiError> {
        self.session
            .send(
                Method::PUT,
                &format!("/api/stories/{story_id}/logs/{log_id}"),
                body,
            )
            .await
    }

    pub async fn delete(&self, story_id: &str, log_id: &str) -> Result<String, ApiError> {
        self.session
            .send(
                Method::DELETE,
                &format!("/api/stories/{story_id}/logs/{log_id}"),
                &(),
            )
            .await
    }
}
```

**Step 2: Wire it up**

- `crates/ride-daemon/src/lib.rs`: `pub mod logs;`.
- `crates/ride-daemon/src/daemon.rs`: import `logs` and `.merge(logs::routes())`.
- `crates/ride-daemon/src/daemon_client.rs`:
  - `use crate::logs::StoryLogs;`
  - Add `pub logs: StoryLogs,` to `DaemonClient` (after `stories`).
  - In `assemble`, extend the tuple: `let (agents, characters, stories, logs, prompts, commands, health) = (... StoryLogs::new(session.clone()), ...)` and include `logs` in `Self { ... }`.

**Step 3: Compile**

```bash
cargo check --all-targets
```

**Commit checkpoint (only with the user's go-ahead):** `feat: serve and dial Story log routes`

---

## Task 6: Flutter bridge and revision

**Files:**

- Modify: `crates/ride-flutter/rust/src/api.rs`
- Modify: `crates/ride-flutter/lib/app_state.dart`

**Step 1: Add bridge commands**

In `api.rs`, after the character commands, add:

```rust
"story_logs" => {
    let story = command["story"].as_str().unwrap_or_default();
    let query = ride_daemon::logs::LogQueryRequest {
        scope: command["scope"].as_str().map(str::to_string),
        character: command["character"].as_str().map(str::to_string),
        kind: command["kind"].as_str().map(str::to_string),
        query: command["query"].as_str().map(str::to_string),
        before: command["before"].as_str().map(str::to_string),
        limit: command["limit"].as_u64().map(|n| n as usize),
    };
    let page = inner
        .client
        .logs
        .page(story, &query)
        .await
        .map_err(|e| e.to_string())?;
    Ok(serde_json::to_string(&page).map_err(|e| e.to_string())?)
}
"create_story_log" => {
    let story = command["story"].as_str().unwrap_or_default();
    let body: ride_daemon::logs::CreateLog =
        serde_json::from_value(command["log"].clone()).map_err(|e| e.to_string())?;
    let entries = inner
        .client
        .logs
        .create(story, &body)
        .await
        .map_err(|e| e.to_string())?;
    Ok(json!({ "entries": entries }).to_string())
}
"update_story_log" => {
    let story = command["story"].as_str().unwrap_or_default();
    let id = command["id"].as_str().unwrap_or_default();
    let body: ride_daemon::logs::UpdateLog =
        serde_json::from_value(command["log"].clone()).map_err(|e| e.to_string())?;
    let entry = inner
        .client
        .logs
        .update(story, id, &body)
        .await
        .map_err(|e| e.to_string())?;
    Ok(json!({ "entry": entry }).to_string())
}
"delete_story_log" => {
    let story = command["story"].as_str().unwrap_or_default();
    let id = command["id"].as_str().unwrap_or_default();
    inner
        .client
        .logs
        .delete(story, id)
        .await
        .map_err(|e| e.to_string())?;
    Ok("{}".into())
}
```

**Step 2: Add the revision counter**

In `app_state.dart`:

- Add `int storyRevision = 0;` near `stories`.
- In `_event`, `case 'stories': stories = _list(event['data']); storyRevision++;`.
- Reset it in `switchTo` (`storyRevision = 0;`).

**Step 3: Check**

```bash
cargo check --all-targets
cd crates/ride-flutter && flutter analyze
```

**Commit checkpoint (only with the user's go-ahead):** `feat: bridge Story log queries and edits`

---

## Task 7: Profile page shell, script, cast and entry points

**Files:**

- Delete: `crates/ride-flutter/lib/forms/story_form_page.dart`
- Create: `crates/ride-flutter/lib/forms/story_profile_page.dart`
- Create: `crates/ride-flutter/lib/forms/story_logs_panel.dart` (completed in Task 8)
- Modify: `crates/ride-flutter/lib/ui/shell.dart`
- Modify: `crates/ride-flutter/lib/ui/sidebar_tiles.dart`
- Modify: `crates/ride-flutter/lib/chat/chat_view.dart`
- Modify: `crates/ride-flutter/lib/l10n/app_en.arb`
- Modify: `crates/ride-flutter/lib/l10n/app_zh.arb`

**Step 1: Move the existing form**

Copy `story_form_page.dart` to `story_profile_page.dart`, rename the class to
`StoryProfilePage` / `_StoryProfilePageState`, and keep the existing load/save,
model picker, cast list, `_leave` and `_cancel` logic. Update `shell.dart`:

```dart
if (ride.form == 'story') {
  return StoryProfilePage(
    key: ValueKey('story:${ride.formId ?? 'new'}'),
    ride: ride,
    storyId: ride.formId,
  );
}
```

Delete the old file.

**Step 2: Add the internal tabs**

Add to the state:

```dart
String _tab = 'script';
```

Define a small segmented control (same style as `_ThreadTabs` in `chat_view.dart`):

```dart
class _ProfileTabs extends StatelessWidget {
  const _ProfileTabs({required this.tab, required this.onChanged});

  final String tab;
  final ValueChanged<String> onChanged;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return Row(
      children: [
        for (final (value, label) in [
          ('script', l10n.scriptTab),
          ('cast', l10n.castTab),
          ('logs', l10n.logsTab),
        ])
          Padding(
            padding: const EdgeInsets.only(right: 2),
            child: SizedBox(
              height: 28,
              child: Button(
                onPressed: () => onChanged(value),
                style: ButtonStyle(
                  padding: const WidgetStatePropertyAll(
                    EdgeInsets.symmetric(horizontal: 10),
                  ),
                  backgroundColor: WidgetStatePropertyAll(
                    value == tab
                        ? FluentTheme.of(context).accentColor.defaultBrushFor(
                            FluentTheme.of(context).brightness,
                          ).withValues(alpha: 0.14)
                        : Colors.transparent,
                  ),
                  shape: const WidgetStatePropertyAll(
                    RoundedRectangleBorder(
                      borderRadius: BorderRadius.all(Radius.circular(7)),
                    ),
                  ),
                ),
                child: Text(label, style: const TextStyle(fontSize: 12.5)),
              ),
            ),
          ),
      ],
    );
  }
}
```

In the form body, after model and before fields, insert `_ProfileTabs`, then show
the selected section:

```dart
if (_tab == 'script')
  FormEntry(
    label: l10n.storyDescription,
    note: l10n.scriptBriefNote,
    child: TextBox(
      controller: _description,
      minLines: 16,
      maxLines: 30,
      style: const TextStyle(fontSize: 13),
      placeholder: l10n.storyDescriptionHint,
    ),
  )
else if (_tab == 'cast')
  FormEntry(
    label: l10n.cast,
    note: _editing ? l10n.castHint : null,
    child: _editing
        ? _castList()
        : Text(l10n.castAfterSave, style: TextStyle(fontSize: 13)),
  )
else
  _editing
      ? StoryLogsPanel(ride: ride, storyId: widget.storyId!)
      : Text(l10n.logsAfterSave, style: TextStyle(fontSize: 13)),
```

Remove the old always-visible script and cast `FormEntry`s; the script tab owns
the script field and the cast tab owns the cast list. Keep name/model above the
tabs.

**Step 3: Update entry points**

- Sidebar tile menu: `l10n.editStory` → `l10n.storyProfile` (add the key; keep the
  callback `ride.openStoryForm(id)`).
- Chat header, after `_ThreadTabs`:

```dart
if (story) ...[
  const SizedBox(width: 4),
  Tooltip(
    message: context.l10n.storyProfile,
    child: SizedBox(
      width: 30,
      height: 30,
      child: IconButton(
        icon: const Icon(FluentIcons.document, size: 14),
        onPressed: () => ride.openStoryForm(selected),
        style: flatIconButtonStyle,
      ),
    ),
  ),
],
```

**Step 4: Add l10n keys**

English (`app_en.arb`) and Chinese (`app_zh.arb`):

```json
"storyProfile": "Story profile",
"scriptTab": "Script",
"castTab": "Cast",
"logsTab": "Logs",
"scriptBriefNote": "This text is the brief the Storyline receives every turn.",
"logsAfterSave": "Create the Story first, then keep its log here.",
"logs": "Story log",
"storyLogScope": "Story",
"characterLogScope": "Character",
"searchLogs": "Search the log…",
"allKinds": "All kinds",
"logKindChoice": "Choice",
"logKindBeat": "Beat",
"logKindFact": "Fact",
"logKindState": "State",
"logKindNote": "Note",
"logSourceChoice": "Recorded automatically",
"logSourceNarrator": "Written by the Storyline",
"logSourceUser": "Written by you",
"addLog": "Add entry",
"editLog": "Edit entry",
"deleteLogTitle": "Delete this entry?",
"deleteLogBody": "The entry is removed from the Story's log.",
"noLogsYet": "No entries yet.",
"loadOlder": "Load older",
"logTitleHint": "Short title",
"logBodyHint": "What happened, and what later turns must remember",
"logCharacter": "Character",
"logScope": "Scope",
"logKind": "Kind",
"logTitle": "Title",
"logBody": "Body"
```

Chinese:

```json
"storyProfile": "故事档案",
"scriptTab": "剧本",
"castTab": "角色",
"logsTab": "日志",
"scriptBriefNote": "这段文字就是故事线每回合收到的设定简报。",
"logsAfterSave": "先创建故事，然后在这里记录日志。",
"logs": "故事日志",
"storyLogScope": "故事",
"characterLogScope": "角色",
"searchLogs": "搜索日志…",
"allKinds": "全部类型",
"logKindChoice": "选择",
"logKindBeat": "剧情",
"logKindFact": "事实",
"logKindState": "状态",
"logKindNote": "备注",
"logSourceChoice": "自动记录",
"logSourceNarrator": "故事线记录",
"logSourceUser": "你记录的",
"addLog": "添加记录",
"editLog": "编辑记录",
"deleteLogTitle": "删除这条记录？",
"deleteLogBody": "该记录会从故事日志中删除。",
"noLogsYet": "还没有记录。",
"loadOlder": "加载更早",
"logTitleHint": "简短标题",
"logBodyHint": "发生了什么，以及之后必须记住什么",
"logCharacter": "角色",
"logScope": "维度",
"logKind": "类型",
"logTitle": "标题",
"logBody": "正文"
```

Use the same ARB placeholder style as the existing files. Run:

```bash
cd crates/ride-flutter && flutter gen-l10n
dart format lib/forms/story_profile_page.dart lib/ui/shell.dart lib/ui/sidebar_tiles.dart lib/chat/chat_view.dart lib/l10n/generated
flutter analyze
```

Expected: only the 5 pre-existing infos.

**Commit checkpoint (only with the user's go-ahead):** `feat: make Story profile the full settings page`

---

## Task 8: Logs panel UI

**Files:**

- Create: `crates/ride-flutter/lib/forms/story_logs_panel.dart`

**Step 1: Build the panel**

A stateful widget with:

- `final _search = TextEditingController();`
- `final List<Map<String, dynamic>> _entries = [];`
- `String _scope = 'all'; String? _character; String? _kind; String? _next;`
- `bool _loading = false; String? _error; int _revision = 0; Timer? _refresh;`
- `initState`: `ride.addListener(_onRide); _revision = ride.storyRevision; _fetch();`
- `dispose`: remove listener, cancel timer, dispose controller.
- `_onRide`: when `ride.storyRevision != _revision`, debounce 300 ms and
  `_fetch(reset: true)`.
- `_fetch({bool older = false, bool reset = false})`: guard `_loading`; send
  `{'type': 'story_logs', 'story': widget.storyId, 'scope': _scope,
  'character': _character, 'kind': _kind, 'query': _search.text.trim(),
  'before': older ? _next : null, 'limit': 20}`; parse
  `entries`/`next_before`; reset or append; set `_next`.
- Filters: scope chips (全部 / 故事 / 角色下拉), kind dropdown, search TextBox with
  `onSubmitted` → `_fetch(reset: true)`.
- List: a `Column` of entry cards. Each card:
  - Row: kind badge, date (`created_at` local, `MM-DD HH:mm`), character name for
    character entries, spacer, edit icon, delete icon.
  - Title (fontSize 13.5, w600), body (13).
- Add button: opens `_LogDialog` with scope/character/kind/title/body. On save,
  call `create_story_log` or `update_story_log`, then `_fetch(reset: true)`.
- Delete: `ContentDialog` confirmation, then `delete_story_log` and
  `_fetch(reset: true)`.
- Empty/errors: show `noLogsYet` or `_error`; no snackbars.
- Localize kind/source labels with switch helpers; keep wire values raw in sends.

Use the existing `_castList` card spacing and `FormSection` look; do not add a
status bar or nested scroll view. The panel is a `Column` inside the page's
existing scroll.

**Step 2: Add a widget test**

Create `crates/ride-flutter/test/story_logs_panel_test.dart` with a fake
`Ride`? `Ride.send` is not virtual; testing the panel would need a bridge. Instead,
keep the panel's pure helpers (`_kindLabel`, `_sourceLabel`, `_pageFrom`) in a
small `story_logs_model.dart` and unit-test those. Add a test that labels map
`choice`/`beat`/`state` and that `scope=all` sends the right command map. If the
helpers stay private, expose them as top-level functions in the panel file for
tests.

**Step 3: Check**

```bash
cd crates/ride-flutter && dart format lib/forms/story_logs_panel.dart lib/forms/story_profile_page.dart
flutter analyze
flutter test
```

**Commit checkpoint (only with the user's go-ahead):** `feat: show and edit Story logs in the profile`

---

## Task 9: Fork copies logs up to the fork point

**Files:**

- Modify: `crates/ride-runtime/src/ride/stories.rs`

**Step 1: Extend `insert_story`**

Change the signature to accept the source log origin:

```rust
async fn insert_story(
    &self,
    name: &str,
    model: Option<&str>,
    description: Option<&str>,
    head: Option<Uuid>,
    host_head: Option<Uuid>,
    cards: &[characters::Model],
    copy_logs: Option<(&str, Option<DateTime<Utc>>)>,
) -> Result<stories::Model, RideError>
```

`create_story` passes `copy_logs: None`.

In the cast loop, collect the old→new id map:

```rust
let mut remap = std::collections::HashMap::new();
for card in cards {
    let new_id = Uuid::new_v4().to_string();
    remap.insert(card.id.clone(), new_id.clone());
    characters::ActiveModel {
        id: Set(new_id),
        ...
    }
    .insert(&tx)
    .await?;
}
```

After the loop, if `copy_logs` is `Some((source_id, cutoff))`, copy both tables
inside the same transaction:

```rust
if let Some((source_id, cutoff)) = copy_logs {
    let mut logs = story_logs::Entity::find()
        .filter(story_logs::Column::StoryId.eq(source_id));
    let mut character_logs_query = character_logs::Entity::find()
        .filter(character_logs::Column::StoryId.eq(source_id));
    if let Some(cutoff) = cutoff {
        logs = logs.filter(story_logs::Column::CreatedAt.lte(cutoff));
        character_logs_query =
            character_logs_query.filter(character_logs::Column::CreatedAt.lte(cutoff));
    }
    for row in logs.all(&tx).await? {
        story_logs::ActiveModel {
            id: Set(Uuid::now_v7().to_string()),
            story_id: Set(record.id.clone()),
            kind: Set(row.kind),
            title: Set(row.title),
            body: Set(row.body),
            source: Set(row.source),
            created_at: Set(row.created_at),
        }
        .insert(&tx)
        .await?;
    }
    for row in character_logs_query.all(&tx).await? {
        let Some(character_id) = remap.get(&row.character_id) else {
            continue;
        };
        character_logs::ActiveModel {
            id: Set(Uuid::now_v7().to_string()),
            story_id: Set(record.id.clone()),
            character_id: Set(character_id.clone()),
            kind: Set(row.kind),
            title: Set(row.title),
            body: Set(row.body),
            source: Set(row.source),
            created_at: Set(row.created_at),
        }
        .insert(&tx)
        .await?;
    }
}
```

The log entities store `created_at` as `DateTime<Utc>`, matching
`prompts.created_at`; compare with `lte(cutoff)` directly.

**Step 2: Pass the cutoff from `fork_story`**

After `let record = source.story_record().await?;`, fetch the head's
`created_at`:

```rust
let cutoff = match head {
    Some(id) => Some(
        prompts::Entity::find_by_id(id)
            .one(&self.db)
            .await?
            .ok_or(RideError::UnknownRecord {
                agent_id: record.id.clone(),
                id,
            })?
            .created_at,
    ),
    None => None,
};
```

Pass `Some((record.id.as_str(), cutoff))` to `insert_story`. Update all call
sites: `create_story` passes `None`; `fork_story` passes
`Some((record.id.as_str(), cutoff))`.

`crates/ride-runtime/src/ride/stories.rs` needs `character_logs` and
`story_logs` in its entity import and `DateTime` beside `Utc`.

**Step 3: Add a test**

In `stories.rs` tests:

```rust
#[tokio::test]
async fn a_fork_copies_the_log_up_to_its_point_and_remaps_characters() {
    use crate::ride::logs::{LogFilter, LogKind, LogScope, LogSource};

    let ride = Ride::bare().await;
    let story = ride.create_story("One", None, Some("Script")).await.unwrap();
    let card = ride.create_character(&story.id, "Alice", None, vec![]).await.unwrap();
    ride.append_story_log(&story.id, LogKind::Beat, "Before", "B", LogSource::Narrator)
        .await
        .unwrap();
    // Build an earlier head so the fork has a real point.
    let head = ride.story(&story.id).await.unwrap();
    let id = Uuid::now_v7();
    head.history()
        .append(
            id,
            None::<SenderInfo>,
            Prompt::Provider(ride_ai::Prompt::new(
                Role::User,
                vec![ContentBlock::Text { text: "Start".into() }],
            )),
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    ride.append_character_logs(
        &story.id,
        &[card.id.clone()],
        LogKind::State,
        "After",
        "B",
        LogSource::Narrator,
    )
    .await
    .unwrap();
    let fork = ride.fork_story(&story.id, Some(id), "Two").await.unwrap();
    let forked = ride.story_characters(&fork.id).await.unwrap();
    assert_eq!(forked.len(), 1);
    assert_ne!(forked[0].id, card.id);
    let all = ride.logs(&fork.id, LogFilter {
        scope: LogScope::All, kind: None, query: None, before: None, limit: 10,
    }).await.unwrap();
    assert!(all.entries.iter().any(|e| e.title == "Before"));
    assert!(!all.entries.iter().any(|e| e.title == "After"));
}
```

Fix imports (`Role`, `Prompt`, `SenderInfo`, log types) to match the file.
The exact timestamp comparison in SQLite stores text; SeaORM serializes to RFC3339
and compares lexicographically, which is monotonic for UTC timestamps.

**Step 4: Compile**

```bash
cargo fmt --all
cargo check --all-targets
```

**Commit checkpoint (only with the user's go-ahead):** `feat: carry logs through a Story fork`

---

## Task 10: Final verification

**Step 1: Rust**

```bash
cargo fmt --all -- --check
cargo check --all-targets
```

Expected: clean, only the existing `frb_expand` warnings.

**Step 2: Flutter**

```bash
cd crates/ride-flutter
flutter gen-l10n
flutter analyze
flutter test
```

Expected: only the 5 pre-existing infos; tests pass.

**Step 3: Migration scratch check**

Run the Task 1 SQL check again against the final schema. Optionally run the real
migration on a scratch database with the pinned `sea-orm-cli` as documented in
`crates/ride-migration/src/lib.rs`.

**Step 4: Manual UI check (the user)**

- Open a Story's profile from the sidebar and the chat header.
- Edit the script; verify the Storyline's next turn follows it.
- Add/edit/delete a log entry; verify it appears in the combined timeline.
- Answer an AskUser question; verify a `choice` entry appears automatically.
- Ask the Narrator to log a character development; verify a character log.
- Fork a Story and verify logs are copied up to the chosen point, with character
  names intact.

**Step 5: Report**

List routes, tables, tools, prompt changes, UI entry points and verification
results. Do not commit unless the user says.
